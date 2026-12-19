//! Shell-facing view of the local library and its asset-protocol access.
//!
//! Absolute paths stay inside this module. The interface receives metadata,
//! folder paths it manages and opaque `asset:` URLs; a sandboxed module
//! receives neither, because local files are not part of the `music` host
//! service.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use super::local::{
    asset_url, ImportSummary, LocalLibrary, LocalStreamProvider, LocalTrack, RelinkDifference,
    RelinkPlan, TrackMetadata,
};
use super::local_playlists::{
    playable_indices, LocalPlaylist, LocalPlaylists, PlaylistItem, PlaylistSnapshot,
};
use super::local_query::{self, LocalFacets, LocalQuery};
use super::local_roots::{LocalRoot, LocalRoots};
use super::local_scan::{self, ScanProgress, ScanReport};
use super::media::{MediaService, MediaState, MediaTrack};
use super::music::ServiceError;
use super::source::LOCAL_SOURCE;
use super::stream_cache::PreparedStream;
use super::track::TrackKey;

/// Player owner of a local session. It is not an installed module, so
/// uninstalling the music module does not stop a local recording.
pub const LOCAL_OWNER: &str = "local.music";

/// One row of the local library list. No file-system path is included.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalTrackView {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_ms: Option<i64>,
    pub cover_url: Option<String>,
    pub available: bool,
    pub added_at: i64,
    /// Tags as read from the file. An edit never replaces them.
    pub original: TrackMetadata,
    /// Sparse user edits. `None` means the row uses the original values.
    pub overrides: Option<TrackMetadata>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalQueryResult {
    pub tracks: Vec<LocalTrackView>,
    pub facets: LocalFacets,
    pub total: usize,
    pub available: usize,
    pub unavailable: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPlaylistItemView {
    pub index: usize,
    pub track_id: String,
    pub source: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_ms: Option<i64>,
    pub cover_url: Option<String>,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPlaylistView {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub items: Vec<LocalPlaylistItemView>,
    pub playable: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelinkPreview {
    pub track_id: String,
    pub file_name: String,
    pub requires_confirmation: bool,
    pub differences: Vec<RelinkDifference>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelinkResult {
    pub track: LocalTrackView,
    pub tracks: Vec<LocalTrackView>,
    pub playlists: Vec<LocalPlaylistView>,
}

/// Owns the Tauri asset scope for local files and resolves their stream links.
pub struct LocalStreams {
    app: AppHandle,
    library: Arc<LocalLibrary>,
}

impl LocalStreams {
    pub fn new(app: AppHandle, library: Arc<LocalLibrary>) -> Self {
        Self { app, library }
    }

    /// Restores access to the cover cache and every file that was in the
    /// library at the previous shutdown. Errors are per-file: one missing or
    /// locked file must not block the rest of the library.
    pub fn restore_permissions(&self) {
        let scope = self.app.asset_protocol_scope();
        let _ = scope.allow_directory(self.library.covers_dir(), false);
        for track in self.library.tracks() {
            let path = Path::new(&track.path);
            if path.is_file() {
                let _ = scope.allow_file(path);
            }
        }
    }

    fn allow_file(&self, path: &Path) -> Result<(), ServiceError> {
        self.app
            .asset_protocol_scope()
            .allow_file(path)
            .map_err(|err| {
                ServiceError::new(
                    "internal",
                    format!("cannot expose the local file to the player: {err}"),
                )
            })
    }

    fn cover_url(&self, track: &LocalTrack) -> Option<String> {
        let name = track.cover.as_deref()?;
        let path = self.library.cover_path(name)?;
        asset_url(&path).ok()
    }
}

impl LocalStreamProvider for LocalStreams {
    fn prepare_stream(&self, track_id: &str) -> Result<PreparedStream, ServiceError> {
        let (_track, path) = self.library.require_playable(track_id)?;
        self.allow_file(&path)?;
        Ok(PreparedStream {
            url: asset_url(&path)?,
            preview: false,
        })
    }
}

/// Lists, scans, imports, edits, relinks and plays local recordings.
pub struct LocalMusicService {
    streams: Arc<LocalStreams>,
    media: Arc<MediaService>,
    roots: Arc<LocalRoots>,
    playlists: Arc<LocalPlaylists>,
    app: AppHandle,
    scan_running: AtomicBool,
    scan_cancel: AtomicBool,
    pending_relink: Mutex<Option<RelinkPlan>>,
    last_scan_emit: AtomicU64,
}

impl LocalMusicService {
    pub fn new(
        streams: Arc<LocalStreams>,
        media: Arc<MediaService>,
        roots: Arc<LocalRoots>,
        playlists: Arc<LocalPlaylists>,
        app: AppHandle,
    ) -> Self {
        Self {
            streams,
            media,
            roots,
            playlists,
            app,
            scan_running: AtomicBool::new(false),
            scan_cancel: AtomicBool::new(false),
            pending_relink: Mutex::new(None),
            last_scan_emit: AtomicU64::new(0),
        }
    }

    pub fn list(&self) -> Vec<LocalTrackView> {
        self.streams.library.refresh_availability();
        self.list_without_refresh()
    }

    /// One live row of the local library, without refreshing every file.
    pub fn track_view(&self, id: &str) -> Option<LocalTrackView> {
        self.streams.library.get(id).map(|track| self.view(&track))
    }

    /// Copies the audio and applies the library's tag edits to the copy only.
    pub fn export_track(&self, id: &str) -> Result<bool, ServiceError> {
        use tauri_plugin_dialog::DialogExt;

        let (track, source) = self.streams.library.require_playable(id)?;
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| ServiceError::new("input", "invalid track file name"))?;
        let mut dialog = self.app.dialog().file().set_file_name(name);
        if let Ok(downloads) = self.app.path().download_dir() {
            dialog = dialog.set_directory(downloads);
        }
        let Some(destination) = dialog.blocking_save_file() else {
            return Ok(false);
        };
        let destination = destination
            .into_path()
            .map_err(|err| ServiceError::new("input", err.to_string()))?;
        if !destination
            .extension()
            .and_then(|ext| ext.to_str())
            .zip(source.extension().and_then(|ext| ext.to_str()))
            .is_some_and(|(left, right)| left.eq_ignore_ascii_case(right))
        {
            return Err(ServiceError::new(
                "input",
                "the export must keep the original audio extension",
            ));
        }
        let io_error = |err: std::io::Error| ServiceError::new("io", err.to_string());
        let mut input = std::fs::File::open(source).map_err(io_error)?;
        let mut output = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&destination)
            .map_err(io_error)?;
        let result = (|| {
            std::io::copy(&mut input, &mut output).map_err(io_error)?;
            if let Some(overrides) = track.overrides.as_ref().filter(|value| !value.is_empty()) {
                super::local_export::write_tags(&mut output, overrides)?;
            }
            output.sync_all().map_err(io_error)
        })();
        drop(output);
        if let Err(err) = result {
            let _ = std::fs::remove_file(destination);
            return Err(err);
        }
        Ok(true)
    }

    /// Converts a live local record into the shared player contract.
    pub fn media_track_by_id(&self, id: &str) -> Option<MediaTrack> {
        self.streams
            .library
            .get(id)
            .map(|track| self.media_track(&track))
    }

    fn list_without_refresh(&self) -> Vec<LocalTrackView> {
        self.streams
            .library
            .tracks()
            .into_iter()
            .map(|track| self.view(&track))
            .collect()
    }

    pub(super) fn matching_tracks(
        &self,
        matches: impl Fn(&str) -> bool,
        limit: usize,
    ) -> Vec<LocalTrackView> {
        self.streams
            .library
            .tracks()
            .iter()
            .filter(|track| {
                let artist = track
                    .overrides
                    .as_ref()
                    .and_then(|metadata| metadata.artist.as_deref());
                matches(artist.unwrap_or(&track.artist))
            })
            .take(limit)
            .map(|track| self.view(track))
            .collect()
    }

    pub fn query(&self, query: LocalQuery) -> LocalQueryResult {
        let all = self.streams.library.tracks();
        let available = all.iter().filter(|track| track.available).count();
        let total = all.len();
        let facets = local_query::facets(&all);
        let tracks = local_query::query_tracks(&all, &query)
            .iter()
            .map(|track| self.view(track))
            .collect();
        LocalQueryResult {
            tracks,
            facets,
            total,
            available,
            unavailable: total - available,
        }
    }

    /// Imports a selection and returns the report plus the current list. New
    /// records are available by construction, so no extra file check is run.
    pub fn import(&self, paths: Vec<PathBuf>) -> (ImportSummary, Vec<LocalTrackView>) {
        let summary = self.streams.library.import(&paths);
        (summary, self.list_without_refresh())
    }

    pub fn roots(&self) -> Vec<LocalRoot> {
        self.roots.list()
    }

    pub fn add_root(&self, path: &Path) -> Result<Vec<LocalRoot>, ServiceError> {
        self.roots.add(path)?;
        Ok(self.roots.list())
    }

    pub fn remove_root(&self, id: &str) -> Result<Vec<LocalRoot>, ServiceError> {
        self.roots.remove(id)?;
        Ok(self.roots.list())
    }

    /// Runs one scan. Only one scan can be active; a second request is refused
    /// instead of building a second walk over the same files.
    pub fn scan(
        &self,
        root_ids: Vec<String>,
    ) -> Result<(ScanReport, Vec<LocalTrackView>), ServiceError> {
        if self
            .scan_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(ServiceError::new("busy", "a local scan is already running"));
        }
        self.scan_cancel.store(false, Ordering::SeqCst);
        self.last_scan_emit.store(0, Ordering::SeqCst);

        let result = (|| {
            let roots = self.roots.select(&root_ids)?;
            if roots.is_empty() {
                return Err(ServiceError::new("input", "no music folders are tracked"));
            }
            let library = self.streams.library.clone();
            let cancel = &self.scan_cancel;
            let app = self.app.clone();
            let last_emit = &self.last_scan_emit;
            let emit = |progress: ScanProgress| {
                let now = now_ms().max(0) as u64;
                let previous = last_emit.load(Ordering::Relaxed);
                if progress.phase != "done" && now.saturating_sub(previous) < 120 {
                    return;
                }
                last_emit.store(now, Ordering::Relaxed);
                let _ = app.emit("hub://local-scan", &progress);
            };
            let report = local_scan::scan(&library, &roots, cancel, &emit)?;
            Ok((report, self.list_without_refresh()))
        })();

        self.scan_cancel.store(false, Ordering::SeqCst);
        self.scan_running.store(false, Ordering::SeqCst);
        result
    }

    pub fn cancel_scan(&self) -> bool {
        if !self.scan_running.load(Ordering::SeqCst) {
            return false;
        }
        self.scan_cancel.store(true, Ordering::SeqCst);
        true
    }

    pub fn scanning(&self) -> bool {
        self.scan_running.load(Ordering::SeqCst)
    }

    pub fn update_metadata(
        &self,
        id: &str,
        metadata: TrackMetadata,
    ) -> Result<LocalTrackView, ServiceError> {
        let track = self.streams.library.update_metadata(id, metadata)?;
        Ok(self.view(&track))
    }

    pub fn reset_metadata(&self, id: &str) -> Result<LocalTrackView, ServiceError> {
        let track = self.streams.library.reset_metadata(id)?;
        Ok(self.view(&track))
    }

    pub fn playlists(&self) -> Vec<LocalPlaylistView> {
        let playlists = self.playlists.list();
        let wanted: HashSet<&str> = playlists
            .iter()
            .flat_map(|playlist| playlist.items.iter())
            .filter(|item| item.key.source() == LOCAL_SOURCE)
            .map(|item| item.key.track_id())
            .collect();
        let tracks: HashMap<String, LocalTrack> = self
            .streams
            .library
            .tracks()
            .into_iter()
            .filter(|track| wanted.contains(track.id.as_str()))
            .map(|track| (track.id.clone(), track))
            .collect();
        playlists
            .into_iter()
            .map(|playlist| self.playlist_view(&playlist, &tracks))
            .collect()
    }

    pub fn create_playlist(&self, name: &str) -> Result<Vec<LocalPlaylistView>, ServiceError> {
        self.playlists.create(name)?;
        Ok(self.playlists())
    }

    pub fn rename_playlist(
        &self,
        id: &str,
        name: &str,
    ) -> Result<Vec<LocalPlaylistView>, ServiceError> {
        self.playlists.rename(id, name)?;
        Ok(self.playlists())
    }

    pub fn delete_playlist(&self, id: &str) -> Result<Vec<LocalPlaylistView>, ServiceError> {
        self.playlists.delete(id)?;
        Ok(self.playlists())
    }

    pub fn add_to_playlist(
        &self,
        playlist_id: &str,
        track_id: &str,
    ) -> Result<Vec<LocalPlaylistView>, ServiceError> {
        let track =
            self.streams.library.get(track_id).ok_or_else(|| {
                ServiceError::new("not_found", "local track is not in the library")
            })?;
        self.playlists.add_item(
            playlist_id,
            TrackKey::new(LOCAL_SOURCE, &track.id),
            snapshot(&track),
        )?;
        Ok(self.playlists())
    }

    pub fn remove_from_playlist(
        &self,
        playlist_id: &str,
        index: usize,
    ) -> Result<Vec<LocalPlaylistView>, ServiceError> {
        self.playlists.remove_item(playlist_id, index)?;
        Ok(self.playlists())
    }

    pub fn move_playlist_item(
        &self,
        playlist_id: &str,
        from: usize,
        to: usize,
    ) -> Result<Vec<LocalPlaylistView>, ServiceError> {
        self.playlists.move_item(playlist_id, from, to)?;
        Ok(self.playlists())
    }

    pub fn play_playlist(&self, id: &str) -> Result<MediaState, ServiceError> {
        let tracks = self.playlist_tracks(id)?;
        if tracks.is_empty() {
            return Err(ServiceError::new(
                "unavailable",
                "no recording of this playlist is available",
            ));
        }
        let queue: Vec<MediaTrack> = tracks.iter().map(|track| self.media_track(track)).collect();
        let first = self.media_track(&tracks[0]);
        Ok(self.media.play(LOCAL_OWNER, first, queue, 0, None, None))
    }

    pub fn enqueue_playlist(&self, id: &str) -> Result<MediaState, ServiceError> {
        let tracks = self.playlist_tracks(id)?;
        if tracks.is_empty() {
            return Err(ServiceError::new(
                "unavailable",
                "no recording of this playlist is available",
            ));
        }
        let items: Vec<MediaTrack> = tracks.iter().map(|track| self.media_track(track)).collect();
        if self.media.snapshot().track.is_none() {
            let first = items[0].clone();
            return Ok(self.media.play(LOCAL_OWNER, first, items, 0, None, None));
        }
        let mut state = self.media.snapshot();
        for item in items {
            state = self.media.append_to_queue(item);
        }
        Ok(state)
    }

    fn playlist_tracks(&self, id: &str) -> Result<Vec<LocalTrack>, ServiceError> {
        let playlist = self
            .playlists
            .get(id)
            .ok_or_else(|| ServiceError::new("not_found", "local playlist is not found"))?;
        let wanted: HashSet<&str> = playlist
            .items
            .iter()
            .filter(|item| item.key.source() == LOCAL_SOURCE)
            .map(|item| item.key.track_id())
            .collect();
        let library: HashMap<String, LocalTrack> = self
            .streams
            .library
            .tracks()
            .into_iter()
            .filter(|track| wanted.contains(track.id.as_str()))
            .map(|track| (track.id.clone(), track))
            .collect();
        let mut available = HashSet::new();
        for item in &playlist.items {
            if item.key.source() == LOCAL_SOURCE {
                if let Some(track) = library.get(item.key.track_id()) {
                    if track.available {
                        available.insert(item.key.clone());
                    }
                }
            }
        }
        let indices = playable_indices(&playlist.items, &available);
        Ok(indices
            .into_iter()
            .filter_map(|index| library.get(playlist.items[index].key.track_id()).cloned())
            .collect())
    }

    pub fn remove(&self, id: &str) -> Result<Vec<LocalTrackView>, ServiceError> {
        let removed =
            self.streams.library.remove(id)?.ok_or_else(|| {
                ServiceError::new("not_found", "local track is not in the library")
            })?;
        // A queue entry must not survive its library record as a dead item.
        // Removing the playing track stops the player; other entries disappear
        // without touching the current link or position.
        self.media
            .forget_track(&TrackKey::new(LOCAL_SOURCE, removed.id));
        Ok(self.list_without_refresh())
    }

    /// Starts the selected recording with every playable local file as the
    /// queue. The resolver checks the file again before a link is returned.
    pub fn play(&self, id: &str) -> Result<MediaState, ServiceError> {
        // Check the file before the shared player switches to it: an
        // unavailable recording must not stop the current session and then
        // fail in the resolver.
        let (track, _path) = self.streams.library.require_playable(id)?;
        let queue_tracks: Vec<LocalTrack> = self
            .streams
            .library
            .tracks()
            .into_iter()
            .filter(|item| item.available)
            .collect();
        let queue: Vec<MediaTrack> = queue_tracks
            .iter()
            .map(|item| self.media_track(item))
            .collect();
        let index = queue_tracks
            .iter()
            .position(|item| item.id == track.id)
            .unwrap_or(0);
        Ok(self.media.play(
            LOCAL_OWNER,
            self.media_track(&track),
            queue,
            index,
            None,
            None,
        ))
    }

    /// Appends the recording to the current session. With no session it starts
    /// one, so the button is never a dead end from a fresh window.
    pub fn enqueue(&self, id: &str) -> Result<MediaState, ServiceError> {
        let (track, path) = self.streams.library.require_playable(id)?;
        self.streams.allow_file(&path)?;
        let item = self.media_track(&track);
        if self.media.snapshot().track.is_some() {
            return Ok(self.media.append_to_queue(item));
        }
        Ok(self
            .media
            .play(LOCAL_OWNER, item.clone(), vec![item], 0, None, None))
    }

    pub fn prepare_relink(
        &self,
        track_id: &str,
        path: PathBuf,
    ) -> Result<RelinkPreview, ServiceError> {
        let plan = self.streams.library.plan_relink(track_id, &path)?;
        let preview = RelinkPreview {
            track_id: plan.track_id.clone(),
            file_name: plan
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_string()),
            requires_confirmation: plan.requires_confirmation,
            differences: plan.differences.clone(),
        };
        *self
            .pending_relink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(plan);
        Ok(preview)
    }

    pub fn confirm_relink(
        &self,
        track_id: &str,
        accepted: bool,
    ) -> Result<RelinkResult, ServiceError> {
        let plan = self
            .pending_relink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .cloned()
            .ok_or_else(|| ServiceError::new("not_found", "no replacement is prepared"))?;
        if plan.track_id != track_id {
            return Err(ServiceError::new(
                "not_found",
                "the prepared replacement belongs to another track",
            ));
        }
        if plan.requires_confirmation && !accepted {
            return Err(ServiceError::new(
                "confirmation",
                "the replacement differs from the current recording",
            ));
        }
        self.streams.allow_file(&plan.path)?;
        let track = self.streams.library.apply_relink(&plan)?;
        *self
            .pending_relink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        Ok(RelinkResult {
            track: self.view(&track),
            tracks: self.list_without_refresh(),
            playlists: self.playlists(),
        })
    }

    pub fn cancel_relink(&self) {
        *self
            .pending_relink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    fn playlist_view(
        &self,
        playlist: &LocalPlaylist,
        tracks: &HashMap<String, LocalTrack>,
    ) -> LocalPlaylistView {
        let items: Vec<LocalPlaylistItemView> = playlist
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| self.playlist_item_view(index, item, tracks))
            .collect();
        let playable = items.iter().filter(|item| item.available).count();
        LocalPlaylistView {
            id: playlist.id.clone(),
            name: playlist.name.clone(),
            created_at: playlist.created_at,
            updated_at: playlist.updated_at,
            items,
            playable,
        }
    }

    fn playlist_item_view(
        &self,
        index: usize,
        item: &PlaylistItem,
        tracks: &HashMap<String, LocalTrack>,
    ) -> LocalPlaylistItemView {
        if item.key.source() == LOCAL_SOURCE {
            if let Some(track) = tracks.get(item.key.track_id()) {
                let metadata = track.effective_metadata();
                return LocalPlaylistItemView {
                    index,
                    track_id: track.id.clone(),
                    source: LOCAL_SOURCE.to_string(),
                    title: metadata.title,
                    artist: metadata.artist,
                    album: metadata.album,
                    duration_ms: track.duration_ms,
                    cover_url: self.streams.cover_url(track),
                    available: track.available,
                };
            }
        }
        LocalPlaylistItemView {
            index,
            track_id: item.key.track_id().to_string(),
            source: item.key.source().to_string(),
            title: item.snapshot.title.clone(),
            artist: item.snapshot.artist.clone(),
            album: item.snapshot.album.clone(),
            duration_ms: item.snapshot.duration_ms,
            cover_url: None,
            available: false,
        }
    }

    fn media_track(&self, track: &LocalTrack) -> MediaTrack {
        let metadata = track.effective_metadata();
        MediaTrack {
            id: track.id.clone(),
            source: LOCAL_SOURCE.to_string(),
            title: metadata.title,
            artists: if metadata.artist.is_empty() {
                Vec::new()
            } else {
                vec![metadata.artist]
            },
            album: metadata.album,
            genres: metadata.genre.into_iter().collect(),
            cover_url: self.streams.cover_url(track),
            duration_ms: track.duration_ms,
            available: track.available,
            ..Default::default()
        }
    }

    fn view(&self, track: &LocalTrack) -> LocalTrackView {
        let metadata = track.effective_metadata();
        LocalTrackView {
            id: track.id.clone(),
            title: metadata.title,
            artist: metadata.artist,
            album: metadata.album,
            album_artist: metadata.album_artist,
            track_number: metadata.track_number,
            year: metadata.year,
            genre: metadata.genre,
            duration_ms: track.duration_ms,
            cover_url: self.streams.cover_url(track),
            available: track.available,
            added_at: track.added_at,
            original: track.original_metadata(),
            overrides: track.overrides.clone(),
        }
    }
}

fn snapshot(track: &LocalTrack) -> PlaylistSnapshot {
    let metadata = track.effective_metadata();
    PlaylistSnapshot {
        version: None,
        title: metadata.title,
        artist: metadata.artist,
        album: metadata.album,
        duration_ms: track.duration_ms,
        cover_url: None,
        album_id: None,
        artist_ids: Vec::new(),
        available: track.available,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}
