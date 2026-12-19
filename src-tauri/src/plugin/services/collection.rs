//! One music collection for every source.
//!
//! The shell owns the collection: the Yandex account contributes its liked
//! tracks, the local library contributes files, and EWO HUB playlists accept
//! entries from both. Every row is source-aware; an equal identifier from two
//! providers is never treated as the same recording.
//!
//! The service is deliberately a composition layer. It does not own files,
//! credentials or playback: it reads them through the existing local, music and
//! media services.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::hitmoz::HitMozTrack;
use super::liked_order::{now_ms, LikedOrder};
use super::likes::{LikeRecord, LikeStore, SavedRecording};
use super::local_music::{LocalMusicService, LocalTrackView};
use super::local_playlists::{LocalPlaylist, LocalPlaylists, PlaylistItem, PlaylistSnapshot};
use super::media::{MediaService, MediaState, MediaTrack};
use super::music::{MusicService, ServiceError};
use super::source::{SourceId, LOCAL_SOURCE, YANDEX_SOURCE};
use super::track::TrackKey;

#[cfg(debug_assertions)]
mod audit;

/// Player owner of a collection session. It is not an installed module, so the
/// queue keeps playing after the music module is closed.
pub const COLLECTION_OWNER: &str = "ewo.collection";
const YANDEX_LIKED_PAGE: usize = 100;
pub(super) const MAX_COLLECTION_QUEUE: usize = 2000;
const MAX_TEXT: usize = 512;

/// One row of the unified collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionTrack {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_recording: Option<SavedRecording>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recording_sources: Vec<TrackKey>,
    pub source: String,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    /// Identifiers of the artists in the same order as their names.
    #[serde(default)]
    pub artist_ids: Vec<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub album: Option<String>,
    /// Identifier of the album, used by the player to open the album page.
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default = "default_available")]
    pub available: bool,
    #[serde(default)]
    pub liked: bool,
    /// Yandex separates the version from the title; it is shown as extra
    /// information and is never used to merge remasters or live recordings.
    #[serde(default)]
    pub version: Option<String>,
}

fn default_available() -> bool {
    true
}

impl CollectionTrack {
    pub fn key(&self) -> TrackKey {
        TrackKey::new(self.source.clone(), self.id.clone())
    }

    fn validate(&self) -> Result<(), ServiceError> {
        SourceId::parse(&self.source)
            .map_err(|_| ServiceError::new("input", "invalid collection track source"))?;
        if self.id.is_empty()
            || self.id.len() > 128
            || self.id.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(ServiceError::new(
                "input",
                "invalid collection track identifier",
            ));
        }
        Ok(())
    }

    pub(super) fn clean(mut self) -> Self {
        self.title = clamp_text(&self.title, MAX_TEXT);
        if self.title.is_empty() {
            self.title = "Untitled".to_string();
        }
        self.artists = self
            .artists
            .into_iter()
            .map(|artist| clamp_text(&artist, MAX_TEXT))
            .filter(|artist| !artist.is_empty())
            .take(16)
            .collect();
        self.artist_ids = self
            .artist_ids
            .into_iter()
            .map(|id| clamp_text(&id, 128))
            .filter(|id| !id.is_empty())
            .take(16)
            .collect();
        self.genres = self
            .genres
            .into_iter()
            .map(|genre| clamp_text(&genre, 96))
            .filter(|genre| !genre.is_empty())
            .take(24)
            .collect();
        self.album = self
            .album
            .map(|value| clamp_text(&value, MAX_TEXT))
            .filter(|value| !value.is_empty());
        self.album_id = self
            .album_id
            .map(|value| clamp_text(&value, 128))
            .filter(|value| !value.is_empty());
        self.cover_url = self.cover_url.filter(|value| value.len() <= 2048);
        self.version = self
            .version
            .map(|value| clamp_text(&value, MAX_TEXT))
            .filter(|value| !value.is_empty());
        if self.duration_ms.is_some_and(|value| value <= 0) {
            self.duration_ms = None;
        }
        self
    }

    /// Builds a row of the HitMoz catalogue.
    ///
    /// The source stays in the row, so the player, the likes and the playlist
    /// store always know which provider the recording comes from. The row is
    /// a candidate: the file behind it is confirmed as a whole recording when
    /// the track is played, not here.
    pub fn from_hitmoz(track: HitMozTrack) -> Self {
        let artists = ewo_music_core::split_credits(&track.artist);
        Self {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: track.source,
            id: track.id,
            title: track.title,
            artists,
            artist_ids: Vec::new(),
            genres: Vec::new(),
            album: None,
            album_id: None,
            duration_ms: track.duration_ms,
            cover_url: track.cover_url,
            available: true,
            liked: false,
            version: None,
        }
    }

    pub(super) fn from_drivemusic(track: super::drivemusic::DriveMusicTrack) -> Self {
        Self::from_hitmoz(HitMozTrack {
            source: track.source,
            id: track.id,
            title: track.title,
            artist: track.artist,
            duration_ms: track.duration_ms,
            cover_url: None,
            page_url: track.page_url,
        })
    }

    fn snapshot(&self) -> PlaylistSnapshot {
        PlaylistSnapshot {
            title: self.title.clone(),
            version: self.version.clone(),
            artist: self.artists.join(", "),
            artist_ids: self.artist_ids.clone(),
            album: self.album.clone(),
            album_id: self.album_id.clone(),
            duration_ms: self.duration_ms,
            cover_url: self.cover_url.clone(),
            available: self.available,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionKey {
    pub source: String,
    pub track_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionYandex {
    pub connected: bool,
    pub login: Option<String>,
    pub warning: Option<String>,
    pub liked_total: u64,
    pub liked_loaded: usize,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionLikesPage {
    pub items: Vec<CollectionTrack>,
    pub next_cursor: Option<String>,
    pub total: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionPlaylistItem {
    #[serde(flatten)]
    pub track: CollectionTrack,
    pub index: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionPlaylist {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub total: usize,
    pub playable: usize,
    pub items: Vec<CollectionPlaylistItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionSnapshot {
    pub tracks: Vec<CollectionTrack>,
    pub liked: Vec<CollectionTrack>,
    pub local: Vec<CollectionTrack>,
    pub playlists: Vec<CollectionPlaylist>,
    pub liked_keys: Vec<CollectionKey>,
    pub local_total: usize,
    pub yandex: CollectionYandex,
}

/// Composes the local source, the Yandex account and EWO HUB playlists.
pub struct CollectionService {
    local: Arc<LocalMusicService>,
    playlists: Arc<LocalPlaylists>,
    likes: Arc<LikeStore>,
    /// The moment of every like of an account, so all sources share one order.
    order: Arc<LikedOrder>,
    music: Arc<MusicService>,
    media: Arc<MediaService>,
}

impl CollectionService {
    pub fn new(
        local: Arc<LocalMusicService>,
        playlists: Arc<LocalPlaylists>,
        likes: Arc<LikeStore>,
        order: Arc<LikedOrder>,
        music: Arc<MusicService>,
        media: Arc<MediaService>,
    ) -> Self {
        Self {
            local,
            playlists,
            likes,
            order,
            music,
            media,
        }
    }

    /// Reads the whole collection once, on an explicit request.
    pub fn snapshot(&self) -> Result<CollectionSnapshot, ServiceError> {
        let local_views = self.local.list();
        let local_tracks: Vec<CollectionTrack> = local_views
            .iter()
            .map(|view| self.local_track(view, self.is_local_liked(&view.id)))
            .collect();

        let (yandex, yandex_tracks, yandex_ids) = self.yandex_liked();
        if yandex.connected {
            // A failed request keeps the previous account cache instead of
            // clearing every like flag in the player.
            if let Some(ids) = &yandex_ids {
                self.media.remember_account_likes(ids.clone());
                self.media.remember_yandex_like_tracks(
                    yandex_tracks.iter().map(Self::queue_metadata).collect(),
                    true,
                );
                // The account knows which tracks it likes. The order of a
                // like it does not have anymore is worthless.
                if ids.len() as u64 == yandex.liked_total {
                    self.forget_absent_likes(ids)?;
                }
            }
        }

        let records = self.likes.list();
        let mut liked_keys: Vec<CollectionKey> = records
            .iter()
            .flat_map(|record| std::iter::once(&record.key).chain(&record.aliases))
            .map(|key| CollectionKey {
                source: key.source().to_string(),
                track_id: key.track_id().to_string(),
            })
            .collect();
        liked_keys.extend(yandex_ids.as_deref().unwrap_or_default().iter().map(|id| {
            CollectionKey {
                source: YANDEX_SOURCE.to_string(),
                track_id: id.clone(),
            }
        }));
        // One list for every source: the newest like comes first.
        let mut liked = merge_likes(
            &self.order,
            records
                .iter()
                .map(|record| {
                    (
                        self.liked_record_track(record, &local_views),
                        record.liked_at,
                    )
                })
                .collect(),
            &yandex_tracks,
        )?;
        for track in &mut liked {
            self.attach_saved_recording(track);
        }

        let mut tracks: Vec<CollectionTrack> = local_tracks.clone();
        for track in &yandex_tracks {
            if !tracks
                .iter()
                .any(|known| known.source == track.source && known.id == track.id)
            {
                tracks.push(track.clone());
            }
        }
        // A stored like from another source is a member of the collection even
        // when its provider cannot resolve the recording right now.
        for track in &liked {
            if !tracks
                .iter()
                .any(|known| known.source == track.source && known.id == track.id)
            {
                tracks.push(track.clone());
            }
        }
        let mut tracks = collapse_recordings(tracks);
        for track in &mut tracks {
            if track.liked {
                self.attach_saved_recording(track);
            }
        }
        tracks.sort_by(|left, right| {
            left.title
                .to_lowercase()
                .cmp(&right.title.to_lowercase())
                .then_with(|| left.artists.join(", ").cmp(&right.artists.join(", ")))
        });

        let key_set: HashSet<TrackKey> = liked_keys
            .iter()
            .map(|key| TrackKey::new(key.source.clone(), key.track_id.clone()))
            .collect();
        let local_total = local_views.len();
        let local_map: HashMap<String, LocalTrackView> = local_views
            .into_iter()
            .map(|view| (view.id.clone(), view))
            .collect();
        let playlists = self.playlist_views_from(&local_map, &key_set);

        Ok(CollectionSnapshot {
            tracks,
            liked,
            local: local_tracks,
            playlists,
            liked_keys,
            local_total,
            yandex,
        })
    }

    /// Loads the next page of Yandex likes using the snapshot cursor.
    pub fn liked_page(
        &self,
        cursor: &str,
        limit: usize,
    ) -> Result<CollectionLikesPage, ServiceError> {
        let page = self.music.handle(
            "likedPage",
            &json!({
                "cursor": cursor,
                "limit": limit.clamp(1, YANDEX_LIKED_PAGE),
            }),
        )?;
        let mut items: Vec<CollectionTrack> = page
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| yandex_track(item, true))
                    .collect()
            })
            .unwrap_or_default();
        for track in &mut items {
            self.attach_saved_recording(track);
        }
        Ok(CollectionLikesPage {
            items: self.order_page(items)?,
            next_cursor: page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string),
            total: page.get("total").and_then(Value::as_u64).unwrap_or(0),
        })
    }

    /// Remembers the moment of the rows of a page.
    ///
    /// A page continues the list of the account, so its rows are older than
    /// the rows the shell already knows. Unknown rows get a moment below the
    /// oldest known like and keep the order of the page.
    fn order_page(
        &self,
        items: Vec<CollectionTrack>,
    ) -> Result<Vec<CollectionTrack>, ServiceError> {
        let mut base = self.order.oldest().unwrap_or_else(now_ms) - 1;
        let mut ordered = Vec::with_capacity(items.len());
        for track in items {
            let key = track.key();
            if self.order.get(&key).is_none() {
                self.order.stamp(&key, base)?;
                base -= 1;
            }
            ordered.push(track);
        }
        Ok(ordered)
    }

    /// Forgets the order of the likes the account does not have anymore.
    fn forget_absent_likes(&self, liked_ids: &[String]) -> Result<(), ServiceError> {
        let known: HashSet<&str> = liked_ids.iter().map(String::as_str).collect();
        let absent: Vec<TrackKey> = self
            .order
            .keys()
            .into_iter()
            .filter(|key| key.source() == YANDEX_SOURCE && !known.contains(key.track_id()))
            .collect();
        for key in absent {
            self.order.remove(&key)?;
        }
        Ok(())
    }

    /// Toggles one like. Yandex stays account state; every other source is
    /// stored by the shell with a metadata snapshot.
    pub fn set_like(
        &self,
        mut track: CollectionTrack,
        liked: bool,
    ) -> Result<CollectionTrack, ServiceError> {
        track.validate()?;
        track = track.clean();
        let media_track = Self::queue_metadata(&track);
        let selection =
            (liked && track.available && Self::playable_source(&track.source)).then(|| {
                SavedRecording {
                    key: track.key(),
                    version: track.version.clone(),
                }
            });
        if let Some(key) = self
            .media
            .write_recording_like(&media_track, liked, selection)?
        {
            if liked {
                self.order.touch(&key)?;
            } else {
                self.order.remove(&key)?;
            }
        }
        self.media.set_liked_recording(&media_track, liked);
        self.media.publish_recording_like(&media_track, liked);
        track.liked = liked;
        self.attach_saved_recording(&mut track);
        Ok(track)
    }

    fn playable_source(source: &str) -> bool {
        matches!(
            source,
            "yandex" | "local" | "hitmoz" | "drivemusic" | "audius" | "fkcensor" | "liberty"
        )
    }

    fn attach_saved_recording(&self, track: &mut CollectionTrack) {
        track.saved_recording = self.likes.recording(
            &track.key(),
            &super::media::like_snapshot(&Self::queue_metadata(track)),
        );
    }

    pub fn set_recording(
        &self,
        mut track: CollectionTrack,
        choice: Option<TrackKey>,
    ) -> Result<CollectionTrack, ServiceError> {
        track.validate()?;
        track = track.clean();
        self.decorate_like(&mut track);
        if !track.liked {
            return Err(ServiceError::new(
                "input",
                "recording choices are only available for likes",
            ));
        }
        let key = track.key();
        let snapshot = super::media::like_snapshot(&Self::queue_metadata(&track));
        let saved = self.likes.recording(&key, &snapshot);
        let recording = if let Some(choice) = choice {
            if !Self::playable_source(choice.source()) {
                return Err(ServiceError::new(
                    "input",
                    "source does not belong to this recording",
                ));
            }
            if saved.as_ref().is_some_and(|item| item.key == choice) {
                saved
            } else if choice == key || track.recording_sources.contains(&choice) {
                Some(SavedRecording {
                    version: track.version.clone(),
                    key: choice,
                })
            } else {
                let discovered = self
                    .media
                    .automatic_recording(&Self::queue_metadata(&track))?;
                if discovered.key != choice {
                    return Err(ServiceError::new(
                        "unavailable",
                        "saved_recording_unavailable",
                    ));
                }
                Some(discovered)
            }
        } else {
            None
        };
        self.likes.set_recording(key, snapshot, recording.clone())?;
        track.saved_recording = recording;
        Ok(track)
    }

    pub fn automatic_recording(
        &self,
        track: CollectionTrack,
    ) -> Result<SavedRecording, ServiceError> {
        track.validate()?;
        self.media
            .automatic_recording(&Self::queue_metadata(&track.clean()))
    }

    /// Replaces the queue with a collection list and starts at `index`.
    pub fn play(
        &self,
        tracks: Vec<CollectionTrack>,
        index: usize,
    ) -> Result<MediaState, ServiceError> {
        let (queue, index) = self.prepare_queue(tracks, index)?;
        let first = queue.get(index).cloned().ok_or_else(|| {
            ServiceError::new("input", "the selected collection row is not available")
        })?;
        Ok(self
            .media
            .play(COLLECTION_OWNER, first, queue, index, None, None))
    }

    /// Appends a collection list to the current session or starts a new one.
    pub fn enqueue(&self, tracks: Vec<CollectionTrack>) -> Result<MediaState, ServiceError> {
        let queue = self.append_queue(tracks)?;
        if self.media.snapshot().track.is_none() {
            let first = queue[0].clone();
            return Ok(self
                .media
                .play(COLLECTION_OWNER, first, queue, 0, None, None));
        }
        let mut state = self.media.snapshot();
        for item in queue {
            state = self.media.append_to_queue(item);
        }
        Ok(state)
    }

    /// Validates and filters a list that is appended, not started at a row.
    fn append_queue(&self, tracks: Vec<CollectionTrack>) -> Result<Vec<MediaTrack>, ServiceError> {
        if tracks.is_empty() {
            return Err(ServiceError::new("input", "the collection list is empty"));
        }
        if tracks.len() > MAX_COLLECTION_QUEUE {
            return Err(ServiceError::new(
                "input",
                format!("a collection queue is limited to {MAX_COLLECTION_QUEUE} rows"),
            ));
        }
        let mut queue = Vec::with_capacity(tracks.len());
        for track in &tracks {
            track.validate()?;
            let media_track = self.collection_media_track(&track.clone().clean());
            if self.can_queue(&media_track.key(), media_track.available) {
                queue.push(media_track);
            }
        }
        if queue.is_empty() {
            return Err(ServiceError::new(
                "unavailable",
                "no row of this collection is available",
            ));
        }
        Ok(queue)
    }

    fn prepare_queue(
        &self,
        tracks: Vec<CollectionTrack>,
        index: usize,
    ) -> Result<(Vec<MediaTrack>, usize), ServiceError> {
        if tracks.is_empty() {
            return Err(ServiceError::new("input", "the collection list is empty"));
        }
        if index >= tracks.len() {
            return Err(ServiceError::new(
                "input",
                "the selected collection row is out of range",
            ));
        }
        if tracks.len() > MAX_COLLECTION_QUEUE {
            return Err(ServiceError::new(
                "input",
                format!("a collection queue is limited to {MAX_COLLECTION_QUEUE} rows"),
            ));
        }
        let mut queue = Vec::with_capacity(tracks.len());
        let mut selected = None;
        for (position, track) in tracks.iter().enumerate() {
            track.validate()?;
            let clean = track.clone().clean();
            let media_track = self.collection_media_track(&clean);
            if !self.can_queue(&media_track.key(), media_track.available) {
                continue;
            }
            if position == index {
                selected = Some(queue.len());
            }
            queue.push(media_track);
        }
        let selected = selected.ok_or_else(|| {
            ServiceError::new(
                "unavailable",
                "the selected collection row is not available",
            )
        })?;
        Ok((queue, selected))
    }

    fn can_queue(&self, key: &TrackKey, available: bool) -> bool {
        available
            || (key.source() != LOCAL_SOURCE
                && (self.music.music_edition() == ewo_music_core::TrackSearchEdition::Uncensored
                    || self.music.has_indexed_audio(key)))
    }

    pub(super) fn play_queue(&self, queue: Vec<MediaTrack>, index: usize) -> MediaState {
        self.media.play(
            COLLECTION_OWNER,
            queue[index].clone(),
            queue,
            index,
            None,
            None,
        )
    }

    pub(super) fn media_track_for(&self, track: &CollectionTrack) -> MediaTrack {
        if track.source == LOCAL_SOURCE {
            if let Some(local) = self.local.media_track_by_id(&track.id) {
                return local;
            }
        }
        Self::queue_metadata(track)
    }

    fn collection_media_track(&self, track: &CollectionTrack) -> MediaTrack {
        let mut row = self.media_track_for(track);
        row.saved_recording = self
            .likes
            .recording(&track.key(), &super::media::like_snapshot(&row));
        row
    }

    pub(super) fn decorate_like(&self, track: &mut CollectionTrack) {
        let mut metadata = Self::queue_metadata(track);
        self.media.apply_cached_like(&mut metadata);
        track.liked = metadata.liked;
    }

    /// Copy the catalogue view without hitting the local library for every queue row.
    pub(super) fn queue_metadata(track: &CollectionTrack) -> MediaTrack {
        MediaTrack {
            id: track.id.clone(),
            source: track.source.clone(),
            title: track.title.clone(),
            artists: track.artists.clone(),
            genres: track.genres.clone(),
            version: track.version.clone(),
            artist_ids: track.artist_ids.clone(),
            album: track.album.clone(),
            album_id: track.album_id.clone(),
            cover_url: track.cover_url.clone(),
            duration_ms: track.duration_ms,
            available: track.available,
            liked: track.liked,
            ..Default::default()
        }
    }

    pub(super) fn recent_audio(&self) -> impl Iterator<Item = CollectionTrack> {
        let media = self.media.clone();
        ["yandex.music", "ewo.collection"]
            .into_iter()
            .flat_map(move |owner| media.history_for(owner))
            .map(|entry| entry.track)
            .filter(|t| matches!(t.source.as_str(), "hitmoz" | "drivemusic" | "yandex"))
            .map(|t| CollectionTrack {
                recording_sources: Vec::new(),
                saved_recording: None,
                source: t.source,
                id: t.id,
                title: t.title,
                artists: t.artists,
                artist_ids: t.artist_ids,
                genres: t.genres,
                album: t.album,
                album_id: t.album_id,
                duration_ms: t.duration_ms,
                cover_url: t.cover_url,
                available: t.available,
                liked: t.liked,
                version: t.version,
            })
    }

    /// Bounded local-only snapshot. Search must not trigger account synchronization.
    pub fn search_library(&self) -> Vec<CollectionTrack> {
        let mut rows: Vec<_> = self
            .likes
            .list()
            .iter()
            .take(500)
            .map(|record| self.liked_record_track(record, &[]))
            .collect();
        rows.extend(
            self.playlists()
                .into_iter()
                .flat_map(|list| list.items)
                .take(500)
                .map(|item| item.track),
        );
        rows
    }

    pub fn playlists(&self) -> Vec<CollectionPlaylist> {
        self.playlist_views(&self.likes.keys())
    }

    pub fn create_playlist(&self, name: &str) -> Result<Vec<CollectionPlaylist>, ServiceError> {
        self.playlists.create(name)?;
        Ok(self.playlists())
    }

    pub fn rename_playlist(
        &self,
        id: &str,
        name: &str,
    ) -> Result<Vec<CollectionPlaylist>, ServiceError> {
        self.playlists.rename(id, name)?;
        Ok(self.playlists())
    }

    pub fn delete_playlist(&self, id: &str) -> Result<Vec<CollectionPlaylist>, ServiceError> {
        self.playlists.delete(id)?;
        Ok(self.playlists())
    }

    pub fn add_item(
        &self,
        playlist_id: &str,
        mut track: CollectionTrack,
    ) -> Result<Vec<CollectionPlaylist>, ServiceError> {
        track.validate()?;
        track = track.clean();
        if track.source == LOCAL_SOURCE {
            if let Some(view) = self.local.track_view(&track.id) {
                track = self.local_track(&view, self.is_local_liked(&view.id));
            }
        }
        self.playlists
            .add_item(playlist_id, track.key(), track.snapshot())?;
        Ok(self.playlists())
    }

    pub fn remove_item(
        &self,
        playlist_id: &str,
        index: usize,
    ) -> Result<Vec<CollectionPlaylist>, ServiceError> {
        self.playlists.remove_item(playlist_id, index)?;
        Ok(self.playlists())
    }

    pub fn move_item(
        &self,
        playlist_id: &str,
        from: usize,
        to: usize,
    ) -> Result<Vec<CollectionPlaylist>, ServiceError> {
        self.playlists.move_item(playlist_id, from, to)?;
        Ok(self.playlists())
    }

    pub fn play_playlist(&self, id: &str) -> Result<MediaState, ServiceError> {
        let tracks = self.playlist_tracks(id)?;
        let (queue, index) = self.prepare_media_queue(tracks)?;
        let first = queue[index].clone();
        Ok(self
            .media
            .play(COLLECTION_OWNER, first, queue, index, None, None))
    }

    pub fn enqueue_playlist(&self, id: &str) -> Result<MediaState, ServiceError> {
        let tracks = self.playlist_tracks(id)?;
        let (queue, _) = self.prepare_media_queue(tracks)?;
        if self.media.snapshot().track.is_none() {
            let first = queue[0].clone();
            return Ok(self
                .media
                .play(COLLECTION_OWNER, first, queue, 0, None, None));
        }
        let mut state = self.media.snapshot();
        for item in queue {
            state = self.media.append_to_queue(item);
        }
        Ok(state)
    }

    fn prepare_media_queue(
        &self,
        tracks: Vec<MediaTrack>,
    ) -> Result<(Vec<MediaTrack>, usize), ServiceError> {
        let queue: Vec<MediaTrack> = tracks.into_iter().take(MAX_COLLECTION_QUEUE).collect();
        if queue.is_empty() {
            return Err(ServiceError::new(
                "unavailable",
                "no entry of this playlist is available",
            ));
        }
        Ok((queue, 0))
    }

    fn playlist_tracks(&self, id: &str) -> Result<Vec<MediaTrack>, ServiceError> {
        let playlist = self
            .playlists
            .get(id)
            .ok_or_else(|| ServiceError::new("not_found", "playlist is not found"))?;
        let mut tracks = Vec::new();
        for item in &playlist.items {
            if item.key.source() == LOCAL_SOURCE {
                if let Some(track) = self.local.media_track_by_id(item.key.track_id()) {
                    if track.available {
                        tracks.push(track);
                    }
                    continue;
                }
            }
            if self.can_queue(
                &item.key,
                item.snapshot.available && item.key.source() != LOCAL_SOURCE,
            ) {
                tracks.push(MediaTrack {
                    id: item.key.track_id().to_string(),
                    source: item.key.source().to_string(),
                    title: item.snapshot.title.clone(),
                    version: item.snapshot.version.clone(),
                    artists: split_artists(&item.snapshot.artist),
                    artist_ids: item.snapshot.artist_ids.clone(),
                    album: item.snapshot.album.clone(),
                    album_id: item.snapshot.album_id.clone(),
                    cover_url: item.snapshot.cover_url.clone(),
                    duration_ms: item.snapshot.duration_ms,
                    available: item.snapshot.available,
                    ..Default::default()
                });
            }
        }
        Ok(tracks)
    }

    fn playlist_views(&self, liked: &HashSet<TrackKey>) -> Vec<CollectionPlaylist> {
        let local_views: HashMap<String, LocalTrackView> = self
            .local
            .list()
            .into_iter()
            .map(|view| (view.id.clone(), view))
            .collect();
        self.playlist_views_from(&local_views, liked)
    }

    fn playlist_views_from(
        &self,
        local_views: &HashMap<String, LocalTrackView>,
        liked: &HashSet<TrackKey>,
    ) -> Vec<CollectionPlaylist> {
        self.playlists
            .list()
            .into_iter()
            .map(|playlist| self.playlist_view(&playlist, local_views, liked))
            .collect()
    }

    fn playlist_view(
        &self,
        playlist: &LocalPlaylist,
        local_views: &HashMap<String, LocalTrackView>,
        liked: &HashSet<TrackKey>,
    ) -> CollectionPlaylist {
        let items: Vec<CollectionPlaylistItem> = playlist
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| CollectionPlaylistItem {
                index,
                track: self.playlist_item_track(item, local_views, liked),
            })
            .collect();
        let playable = items.iter().filter(|item| item.track.available).count();
        CollectionPlaylist {
            id: playlist.id.clone(),
            name: playlist.name.clone(),
            created_at: playlist.created_at,
            updated_at: playlist.updated_at,
            total: items.len(),
            playable,
            items,
        }
    }

    fn playlist_item_track(
        &self,
        item: &PlaylistItem,
        local_views: &HashMap<String, LocalTrackView>,
        liked: &HashSet<TrackKey>,
    ) -> CollectionTrack {
        let key = &item.key;
        if key.source() == LOCAL_SOURCE {
            if let Some(view) = local_views.get(key.track_id()) {
                return self.local_track(view, liked.contains(key));
            }
            // The library has no record of this file anymore: keep the
            // snapshot readable, but never claim the row can be played.
            return CollectionTrack {
                recording_sources: Vec::new(),
                saved_recording: None,
                source: LOCAL_SOURCE.to_string(),
                id: key.track_id().to_string(),
                title: item.snapshot.title.clone(),
                artists: split_artists(&item.snapshot.artist),
                artist_ids: Vec::new(),
                genres: Vec::new(),
                album: item.snapshot.album.clone(),
                album_id: None,
                duration_ms: item.snapshot.duration_ms,
                cover_url: item.snapshot.cover_url.clone(),
                available: false,
                liked: liked.contains(key),
                version: item.snapshot.version.clone(),
            };
        }
        CollectionTrack {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: key.source().to_string(),
            id: key.track_id().to_string(),
            title: item.snapshot.title.clone(),
            artists: split_artists(&item.snapshot.artist),
            artist_ids: item.snapshot.artist_ids.clone(),
            genres: Vec::new(),
            album: item.snapshot.album.clone(),
            album_id: item.snapshot.album_id.clone(),
            duration_ms: item.snapshot.duration_ms,
            cover_url: item.snapshot.cover_url.clone(),
            available: item.snapshot.available || self.music.has_indexed_audio(key),
            liked: liked.contains(key),
            version: item.snapshot.version.clone(),
        }
    }

    pub(super) fn local_track(&self, view: &LocalTrackView, liked: bool) -> CollectionTrack {
        CollectionTrack {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: LOCAL_SOURCE.to_string(),
            id: view.id.clone(),
            title: view.title.clone(),
            artists: if view.artist.is_empty() {
                Vec::new()
            } else {
                vec![view.artist.clone()]
            },
            artist_ids: Vec::new(),
            genres: view
                .genre
                .as_deref()
                .map(str::trim)
                .filter(|genre| !genre.is_empty())
                .map(|genre| vec![genre.to_string()])
                .unwrap_or_default(),
            album: view.album.clone(),
            album_id: None,
            duration_ms: view.duration_ms,
            cover_url: view.cover_url.clone(),
            available: view.available,
            liked,
            version: None,
        }
    }

    fn liked_record_track(
        &self,
        record: &LikeRecord,
        local_views: &[LocalTrackView],
    ) -> CollectionTrack {
        if record.key.source() == LOCAL_SOURCE {
            if let Some(view) = local_views
                .iter()
                .find(|view| view.id == record.key.track_id())
            {
                return self.local_track(view, true);
            }
        }
        CollectionTrack {
            recording_sources: record.aliases.clone(),
            saved_recording: None,
            source: record.key.source().to_string(),
            id: record.key.track_id().to_string(),
            title: record.snapshot.title.clone(),
            artists: record.snapshot.artists.clone(),
            artist_ids: Vec::new(),
            genres: record.snapshot.genres.clone(),
            album: record.snapshot.album.clone(),
            album_id: None,
            duration_ms: record.snapshot.duration_ms,
            cover_url: record.snapshot.cover_url.clone(),
            available: record.snapshot.available,
            liked: true,
            version: record.snapshot.version.clone(),
        }
    }

    fn is_local_liked(&self, id: &str) -> bool {
        self.likes.contains(&TrackKey::new(LOCAL_SOURCE, id))
    }

    fn yandex_liked(&self) -> (CollectionYandex, Vec<CollectionTrack>, Option<Vec<String>>) {
        let mut status = CollectionYandex {
            connected: false,
            login: None,
            warning: None,
            liked_total: 0,
            liked_loaded: 0,
            next_cursor: None,
        };
        let account = match self.music.handle("status", &json!({})) {
            Ok(data) => data,
            Err(err) => {
                status.warning = Some(err.message);
                return (status, Vec::new(), None);
            }
        };
        status.connected = account
            .get("connected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        status.login = account
            .get("login")
            .and_then(Value::as_str)
            .map(str::to_string);
        if !status.connected {
            return (status, Vec::new(), None);
        }

        let mut warning = None;
        let mut tracks = Vec::new();
        match self
            .music
            .handle("likedPage", &json!({ "limit": YANDEX_LIKED_PAGE }))
        {
            Ok(page) => {
                if let Some(items) = page.get("items").and_then(Value::as_array) {
                    tracks = items
                        .iter()
                        .filter_map(|item| yandex_track(item, true))
                        .collect();
                }
                status.liked_loaded = tracks.len();
                status.liked_total = page
                    .get("total")
                    .and_then(Value::as_u64)
                    .unwrap_or(tracks.len() as u64);
                status.next_cursor = page
                    .get("nextCursor")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            Err(err) => warning = Some(err.message),
        }

        let mut ids: Option<Vec<String>> = None;
        match self.music.handle("likedIds", &json!({})) {
            Ok(data) => {
                let list: Vec<String> = data
                    .get("ids")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if status.liked_total == 0 {
                    status.liked_total = list.len() as u64;
                }
                ids = Some(list);
            }
            Err(err) => {
                warning.get_or_insert(err.message);
            }
        }
        status.warning = warning;
        (status, tracks, ids)
    }
}

/// Merges the likes of every source into one order: the newest like first.
///
/// The shell owns the moment of its own likes. An account does not tell when
/// a track was liked, so the shell remembers the moment it learned about the
/// like and keeps the order of the account for the rows it has never seen: a
/// row above a known like is newer, a row below it is older.
fn merge_likes(
    order: &LikedOrder,
    rows: Vec<(CollectionTrack, i64)>,
    provider: &[CollectionTrack],
) -> Result<Vec<CollectionTrack>, ServiceError> {
    merge_likes_with_order(order, rows, provider, true)
}

fn merge_likes_with_order(
    order: &LikedOrder,
    mut rows: Vec<(CollectionTrack, i64)>,
    provider: &[CollectionTrack],
    persist: bool,
) -> Result<Vec<CollectionTrack>, ServiceError> {
    if provider.is_empty() {
        return Ok(sorted_likes(rows));
    }
    if order.is_empty() {
        // The first import of an account has no history. Its likes are older
        // than everything the shell knows, so they go to the end of the list
        // and keep the order of the account.
        let base = rows
            .iter()
            .map(|(_, liked_at)| *liked_at)
            .min()
            .map(|liked_at| liked_at - 1)
            .unwrap_or_else(now_ms);
        for (index, track) in provider.iter().enumerate() {
            let liked_at = base - index as i64;
            if persist {
                order.stamp(&track.key(), liked_at)?;
            }
            rows.push((track.clone(), liked_at));
        }
        return Ok(sorted_likes(rows));
    }
    let now = now_ms();
    let mut previous: Option<i64> = None;
    let mut offset: i64 = 0;
    for track in provider {
        match order.get(&track.key()) {
            Some(liked_at) => {
                rows.push((track.clone(), liked_at));
                previous = Some(liked_at);
                offset = 0;
            }
            None => {
                // A row above the newest known like is the newest like, a row
                // below a known one is older than it.
                let liked_at = match previous {
                    None => now - offset,
                    Some(above) => above - 1 - offset,
                };
                if persist {
                    order.stamp(&track.key(), liked_at)?;
                }
                rows.push((track.clone(), liked_at));
                offset += 1;
            }
        }
    }
    Ok(sorted_likes(rows))
}

/// Sorts the likes by the moment of the like, the newest one first.
fn sorted_likes(rows: Vec<(CollectionTrack, i64)>) -> Vec<CollectionTrack> {
    let mut rows = rows;
    rows.sort_by(|left, right| {
        right
            .1
            .cmp(&left.1)
            .then_with(|| left.0.title.cmp(&right.0.title))
    });
    collapse_recordings(rows.into_iter().map(|(track, _)| track))
}

fn collapse_recordings(rows: impl IntoIterator<Item = CollectionTrack>) -> Vec<CollectionTrack> {
    let mut groups = HashMap::<String, Vec<usize>>::new();
    let mut keys = HashMap::new();
    let mut tracks: Vec<CollectionTrack> = Vec::new();
    for mut track in rows {
        let bucket = groups
            .entry(super::artist::normalized(&track.title))
            .or_default();
        let snapshot = super::media::like_snapshot(&CollectionService::queue_metadata(&track));
        let key = track.key();
        let index = keys.get(&key).copied().or_else(|| {
            bucket.iter().copied().find(|&index| {
                snapshot.same_recording(&super::media::like_snapshot(
                    &CollectionService::queue_metadata(&tracks[index]),
                ))
            })
        });
        if let Some(index) = index {
            keys.insert(key, index);
            let current = &mut tracks[index];
            let priority = |item: &CollectionTrack| {
                (
                    item.available,
                    item.source != YANDEX_SOURCE
                        && !matches!(item.source.as_str(), "deezer" | "genius" | "musicbrainz"),
                )
            };
            if priority(&track) > priority(current) {
                std::mem::swap(current, &mut track);
            }
            let current_key = current.key();
            let other_key = track.key();
            for key in std::iter::once(other_key).chain(track.recording_sources) {
                if key != current_key && !current.recording_sources.contains(&key) {
                    current.recording_sources.push(key);
                }
            }
            let metadata = matches!(track.source.as_str(), "deezer" | "genius");
            if track.cover_url.is_some() && (metadata || current.cover_url.is_none()) {
                current.cover_url = track.cover_url;
            }
            if track.album.is_some() && (metadata || current.album.is_none()) {
                current.album = track.album;
            }
            current.liked |= track.liked;
        } else {
            keys.insert(key, tracks.len());
            bucket.push(tracks.len());
            tracks.push(track);
        }
    }
    tracks
}

pub(super) fn yandex_track(value: &Value, liked: bool) -> Option<CollectionTrack> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Untitled");
    let artists = value
        .get("artists")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(CollectionTrack {
        recording_sources: Vec::new(),
        saved_recording: None,
        source: YANDEX_SOURCE.to_string(),
        id: id.to_string(),
        title: title.to_string(),
        artists,
        artist_ids: value
            .get("artistIds")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        genres: value
            .get("genres")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        album: value
            .get("albumTitle")
            .and_then(Value::as_str)
            .map(str::to_string),
        album_id: value
            .get("albumId")
            .and_then(Value::as_str)
            .map(str::to_string),
        duration_ms: value.get("durationMs").and_then(Value::as_i64),
        cover_url: value
            .get("coverUrl")
            .and_then(Value::as_str)
            .map(str::to_string),
        available: value
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        liked,
        version: value
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

pub(super) fn split_artists(value: &str) -> Vec<String> {
    ewo_music_core::split_credits(value)
}

fn clamp_text(value: &str, max: usize) -> String {
    value.trim().chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_collection_row_keeps_the_source_in_its_key() {
        let yandex = CollectionTrack {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: YANDEX_SOURCE.to_string(),
            id: "42".to_string(),
            title: "Track".to_string(),
            artists: vec!["Artist".to_string()],
            artist_ids: Vec::new(),
            genres: Vec::new(),
            album: None,
            album_id: None,
            duration_ms: None,
            cover_url: None,
            available: true,
            liked: false,
            version: None,
        };
        let local = CollectionTrack {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: LOCAL_SOURCE.to_string(),
            ..yandex.clone()
        };
        assert_ne!(yandex.key(), local.key());
        assert_eq!(yandex.key().source(), YANDEX_SOURCE);
        assert_eq!(local.key().source(), LOCAL_SOURCE);
    }

    #[test]
    fn unknown_sources_are_rejected_before_any_io() {
        let track = CollectionTrack {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: "Bad Source".to_string(),
            id: "42".to_string(),
            title: "Track".to_string(),
            artists: Vec::new(),
            artist_ids: Vec::new(),
            genres: Vec::new(),
            album: None,
            album_id: None,
            duration_ms: None,
            cover_url: None,
            available: true,
            liked: false,
            version: None,
        };
        assert_eq!(track.validate().expect_err("bad source").code, "input");
    }

    #[test]
    fn a_snapshot_keeps_the_visible_metadata_of_an_entry() {
        let track = CollectionTrack {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: LOCAL_SOURCE.to_string(),
            id: "x".to_string(),
            title: "  Title  ".to_string(),
            artists: vec!["Artist".to_string()],
            artist_ids: Vec::new(),
            genres: Vec::new(),
            album: Some("Album".to_string()),
            album_id: None,
            duration_ms: Some(1000),
            cover_url: None,
            available: false,
            liked: true,
            version: None,
        };
        let clean = track.clean();
        assert_eq!(clean.title, "Title");
        let snapshot = clean.snapshot();
        assert_eq!(snapshot.title, "Title");
        assert_eq!(snapshot.artist, "Artist");
        assert!(!snapshot.available);
    }

    #[test]
    fn a_yandex_row_reads_the_serialized_track_contract() {
        let value = json!({
            "id": "7",
            "title": "Song",
            "artists": ["One", "Two"],
            "albumTitle": "Album",
            "coverUrl": "https://example.test/cover.jpg",
            "durationMs": 123000,
            "available": false
        });
        let track = yandex_track(&value, true).expect("track");
        assert_eq!(track.key(), TrackKey::new(YANDEX_SOURCE, "7"));
        assert_eq!(track.artists, vec!["One", "Two"]);
        assert!(!track.available);
        assert!(track.liked);
    }

    #[test]
    fn an_artist_snapshot_is_split_without_reordering() {
        assert_eq!(
            split_artists("One, Two ,  "),
            vec!["One".to_string(), "Two".to_string()]
        );
    }

    fn track_row(source: &str, id: &str, title: &str) -> CollectionTrack {
        CollectionTrack {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: source.to_string(),
            id: id.to_string(),
            title: title.to_string(),
            artists: Vec::new(),
            artist_ids: Vec::new(),
            genres: Vec::new(),
            album: None,
            album_id: None,
            duration_ms: None,
            cover_url: None,
            available: true,
            liked: true,
            version: None,
        }
    }

    #[test]
    fn account_and_local_like_share_one_collection_row_with_both_keys() {
        let mut local = track_row("hitmoz", "local-like", "лиза, настя");
        local.artists = vec!["CUPSIZE".into()];
        local.duration_ms = Some(120_000);
        local.cover_url = Some("https://example.test/cover".into());
        let mut account = track_row(YANDEX_SOURCE, "42", "Лиза, Настя");
        account.artists = local.artists.clone();
        account.duration_ms = Some(121_000);
        account.cover_url = None;
        let rows = collapse_recordings([local.clone(), account.clone()]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key(), local.key());
        assert_eq!(rows[0].recording_sources, vec![account.key()]);
        assert_eq!(rows[0].cover_url, local.cover_url);
    }

    #[test]
    fn the_likes_of_every_source_share_one_order() {
        let order = LikedOrder::memory();
        let local = track_row(LOCAL_SOURCE, "1", "Local");
        let provider = track_row(YANDEX_SOURCE, "2", "Provider");
        // The first import of an account has no history: its like is older
        // than the like the shell knows.
        let merged = merge_likes(&order, vec![(local, 1_000)], &[provider]).expect("merge");
        assert_eq!(merged[0].id, "1");
        assert_eq!(merged[1].id, "2");
    }

    #[test]
    fn a_new_like_of_the_account_comes_above_the_older_likes() {
        let order = LikedOrder::memory();
        // The shell already knows one like of the account.
        order
            .stamp(&TrackKey::new(YANDEX_SOURCE, "old"), 500)
            .expect("stamp");
        let local = track_row(LOCAL_SOURCE, "1", "Local");
        let provider = track_row(YANDEX_SOURCE, "2", "Provider");
        let merged = merge_likes(&order, vec![(local, 1_000)], &[provider]).expect("merge");
        assert_eq!(merged[0].id, "2");
        assert_eq!(merged[1].id, "1");
    }

    #[test]
    fn a_row_of_the_account_keeps_the_place_below_a_known_like() {
        let order = LikedOrder::memory();
        order
            .stamp(&TrackKey::new(YANDEX_SOURCE, "known"), 2_000)
            .expect("stamp");
        let known = track_row(YANDEX_SOURCE, "known", "Known");
        let older = track_row(YANDEX_SOURCE, "older", "Older");
        let merged = merge_likes(&order, vec![], &[known, older]).expect("merge");
        assert_eq!(merged[0].id, "known");
        assert_eq!(merged[1].id, "older");
    }
}
