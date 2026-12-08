//! Shell-facing view of the local library and its asset-protocol access.
//!
//! Absolute paths stay inside this module. The interface receives metadata and
//! opaque `asset:` URLs; a sandboxed module receives neither, because local
//! files are not part of the `music` host service.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager};

use super::local::{asset_url, ImportSummary, LocalLibrary, LocalStreamProvider, LocalTrack};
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

/// Lists, imports, removes and plays local recordings.
pub struct LocalMusicService {
    streams: Arc<LocalStreams>,
    media: Arc<MediaService>,
}

impl LocalMusicService {
    pub fn new(streams: Arc<LocalStreams>, media: Arc<MediaService>) -> Self {
        Self { streams, media }
    }

    pub fn list(&self) -> Vec<LocalTrackView> {
        self.streams.library.refresh_availability();
        self.streams
            .library
            .tracks()
            .into_iter()
            .map(|track| self.view(&track))
            .collect()
    }

    /// Imports a selection and returns the report plus the refreshed list.
    pub fn import(&self, paths: Vec<PathBuf>) -> (ImportSummary, Vec<LocalTrackView>) {
        let summary = self.streams.library.import(&paths);
        for track in self.streams.library.tracks() {
            if track.available {
                let _ = self.streams.allow_file(Path::new(&track.path));
            }
        }
        (summary, self.list())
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
        Ok(self.list())
    }

    /// Starts the selected recording with every playable local file as the
    /// queue. The resolver checks the file again before a link is returned.
    pub fn play(&self, id: &str) -> Result<MediaState, ServiceError> {
        // Check the file before the shared player switches to it: an
        // unavailable recording must not stop the current session and then
        // fail in the resolver.
        let (track, _path) = self.streams.library.require_playable(id)?;
        let queue: Vec<MediaTrack> = self
            .streams
            .library
            .tracks()
            .iter()
            .filter(|item| item.available)
            .map(|item| self.media_track(item))
            .collect();
        let index = queue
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

    fn media_track(&self, track: &LocalTrack) -> MediaTrack {
        MediaTrack {
            id: track.id.clone(),
            source: LOCAL_SOURCE.to_string(),
            title: track.title.clone(),
            artists: if track.artist.is_empty() {
                Vec::new()
            } else {
                vec![track.artist.clone()]
            },
            album: track.album.clone(),
            cover_url: self.streams.cover_url(track),
            duration_ms: track.duration_ms,
            available: track.available,
            ..Default::default()
        }
    }

    fn view(&self, track: &LocalTrack) -> LocalTrackView {
        LocalTrackView {
            id: track.id.clone(),
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            album_artist: track.album_artist.clone(),
            track_number: track.track_number,
            year: track.year,
            genre: track.genre.clone(),
            duration_ms: track.duration_ms,
            cover_url: self.streams.cover_url(track),
            available: track.available,
        }
    }
}
