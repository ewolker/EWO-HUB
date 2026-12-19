//! Shared media session of the host.
//!
//! There is exactly one audio engine in the application. A module may start a
//! session, but the track, queue and stream URL live here so switching from
//! the music module to any other page never interrupts playback.
//!
//! A session may belong to a radio station ("Моя волна"). In that case the
//! queue is endless: the next batch is fetched while the last known track is
//! playing, appended to the queue and becomes both the upcoming list and the
//! listening history of the wave. Tracks from earlier batches stay in the
//! queue, so the listener can jump back without stepping through each track.
//! Rotor feedback (started, skipped, finished, liked) is reported from here as
//! well, so the module never sees the station protocol details.
//!
//! Queue navigation resolves the next stream URL through the host music
//! service. Modules never receive the URL themselves, so a module that only
//! has `audio:play` cannot read another provider's stream links.

mod continuation;
mod navigation;
use continuation::AUTO;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::core::events::{EventBus, HubEvent};
use crate::plugin::services::cursor::{self, PageStore};
use crate::plugin::services::likes::{LikeSnapshot, LikeStore};
use crate::plugin::services::mix::{MixService, MIX_EMPTY, MIX_STATION, TRACK_WAVE_EMPTY};
use crate::plugin::services::music::{MusicService, ServiceError};
use crate::plugin::services::source::{
    DRIVEMUSIC_SOURCE, HITMOZ_SOURCE, LOCAL_SOURCE, YANDEX_SOURCE,
};
use crate::plugin::services::stream_cache::{PreparedStream, StreamResolver};
use crate::plugin::services::track::TrackKey;

/// Source used by tracks that were created before the field existed.
pub fn default_source() -> String {
    YANDEX_SOURCE.to_string()
}

fn default_available() -> bool {
    true
}

/// Metadata stored with a local like, so the row survives a missing file.
pub(super) fn like_snapshot(track: &MediaTrack) -> LikeSnapshot {
    LikeSnapshot {
        title: track.title.clone(),
        version: track.version.clone(),
        artists: track.artists.clone(),
        genres: track.genres.clone(),
        album: track.album.clone(),
        duration_ms: track.duration_ms,
        cover_url: track.cover_url.clone(),
        // The track was playing, so the row of the like stays playable.
        available: track.available,
    }
}

/// Reads a stored source without turning an unknown provider into Yandex.
///
/// Only an absent, `null` or blank value is treated as legacy Yandex data. Any
/// non-empty identifier is preserved exactly; the registry decides later
/// whether it is known.
fn deserialize_track_source<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(value
        .filter(|source| !source.trim().is_empty())
        .unwrap_or_else(default_source))
}

/// Track metadata copied from a module into the shared player.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaTrack {
    #[serde(skip)]
    pub artist_row: Option<Arc<super::artist::ArtistRecording>>,
    #[serde(skip)]
    pub(crate) saved_recording: Option<super::likes::SavedRecording>,
    #[serde(default)]
    pub id: String,
    /// Where the track came from. Old queues and history files without the
    /// field are read as `"yandex"`; any other value is kept as is and checked
    /// against the source registry when the track is played.
    #[serde(
        default = "default_source",
        deserialize_with = "deserialize_track_source"
    )]
    pub source: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    /// Identifiers of the artists, used by the player to open an artist page.
    #[serde(default)]
    pub artist_ids: Vec<String>,
    #[serde(default)]
    pub album: Option<String>,
    /// Identifier of the album, used by the player to open the album page.
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    /// False when the provider knows that the track cannot be streamed (for
    /// example, a region-restricted Yandex track). Old data is playable.
    #[serde(default = "default_available")]
    pub available: bool,
    /// Mirrors the account state of the like button.
    #[serde(default)]
    pub liked: bool,
    /// Radio batch that produced the track. Host-only: neither the module nor
    /// the interface receives the protocol marker.
    #[serde(default, skip_serializing)]
    pub batch_id: Option<String>,
}

impl Default for MediaTrack {
    fn default() -> Self {
        Self {
            artist_row: None,
            saved_recording: None,
            id: String::new(),
            source: default_source(),
            title: String::new(),
            artists: Vec::new(),
            genres: Vec::new(),
            version: None,
            isrc: None,
            artist_ids: Vec::new(),
            album: None,
            album_id: None,
            cover_url: None,
            duration_ms: None,
            available: true,
            liked: false,
            batch_id: None,
        }
    }
}

impl MediaTrack {
    pub fn can_seed_mix(&self) -> bool {
        (matches!(
            self.source.as_str(),
            YANDEX_SOURCE | HITMOZ_SOURCE | DRIVEMUSIC_SOURCE
        ) || (super::replacements::Feed::for_source(&self.source).is_some()
            && !self.artists.is_empty()))
            && !self.id.trim().is_empty()
            && !self.title.trim().is_empty()
    }

    /// Stable identity used by the queue, history, likes and stream cache.
    pub fn key(&self) -> TrackKey {
        TrackKey::new(self.source.clone(), self.id.clone())
    }

    pub fn same_key(&self, key: &TrackKey) -> bool {
        self.source == key.source() && self.id == key.track_id()
    }

    pub fn is_yandex(&self) -> bool {
        self.source == YANDEX_SOURCE
    }

    /// Copies the fields that can change while the recording identity stays.
    ///
    /// The stream link, the queue position, the like flag and the batch marker
    /// belong to the session, not to the metadata, so they are left alone.
    fn update_visible_from(&mut self, other: &Self) -> bool {
        let mut changed = false;
        if self.title != other.title {
            self.title = other.title.clone();
            changed = true;
        }
        if self.artists != other.artists {
            self.artists = other.artists.clone();
            changed = true;
        }
        if self.album != other.album {
            self.album = other.album.clone();
            changed = true;
        }
        if self.cover_url != other.cover_url {
            self.cover_url = other.cover_url.clone();
            changed = true;
        }
        if self.duration_ms != other.duration_ms {
            self.duration_ms = other.duration_ms;
            changed = true;
        }
        if self.available != other.available {
            self.available = other.available;
            changed = true;
        }
        changed
    }
}

/// One track start kept by the shared player for the listening history.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// Unix epoch milliseconds.
    pub played_at: i64,
    pub track: MediaTrack,
    #[serde(default)]
    pub station: Option<String>,
    #[serde(default)]
    pub owner: String,
}

/// Complete state of the shared player.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaState {
    #[serde(skip)]
    pub(crate) auto_mix: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix_start: Option<usize>,
    /// The displayed catalogue row can have a different identity from its audio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_origin: Option<TrackKey>,
    /// Stable across link refreshes, different for every new play (even a repeat).
    #[serde(default)]
    pub playback_id: u64,
    #[serde(skip)]
    pub(crate) navigation: navigation::Navigation,
    #[serde(skip)]
    pub(crate) undo: Option<Arc<ClearedQueue>>,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub track: Option<MediaTrack>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub queue: Vec<MediaTrack>,
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub playing: bool,
    /// True when Yandex returned a 30 second preview instead of the full track.
    #[serde(default)]
    pub preview: bool,
    /// Catalogue supplying audio when it differs from the queue entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_source: Option<String>,
    /// Pin the actual stream and mode until the next play, including across reloads.
    #[serde(skip)]
    pub(crate) playback_key: Option<TrackKey>,
    #[serde(skip)]
    pub(crate) playback_original: bool,
    /// Edition mode found a matching full recording without an explicit label.
    #[serde(default)]
    pub playback_edition_unverified: bool,
    /// Last failure of a player command, cleared by the next successful one.
    #[serde(default)]
    pub error: Option<String>,
    /// Radio station of the session, for example `user:onyourwave`.
    #[serde(default)]
    pub station: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_seed: Option<MediaTrack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_artist: Option<ewo_music_core::FavoriteArtist>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disliked_tracks: Vec<TrackKey>,
    /// Shuffle mode is never enabled for radio sessions in the interface, but
    /// the flag itself is part of the shared player state.
    #[serde(default)]
    pub shuffle: bool,
    /// `off`, `all` or `one`. An empty value is treated as `off` by old states.
    #[serde(default)]
    pub repeat: String,
    /// Batch marker of the current radio batch. Never leaves the host.
    #[serde(default, skip_serializing)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub revision: u64,
    /// Last rejected track of the EWO MIX session.
    ///
    /// The row stays in the queue: a dislike moves to the next track and can be
    /// undone by the listener, which then returns to the rejected recording.
    #[serde(default)]
    pub last_dislike: Option<MediaTrack>,
    /// Bumped whenever the playable link of the current track changes.
    ///
    /// The interface reloads the audio element on this value rather than on
    /// the URL text: a refreshed signed link may occasionally be identical,
    /// and an element that already failed must still be reloaded.
    #[serde(default)]
    pub stream_revision: u64,
}

#[derive(Debug)]
pub(crate) struct ClearedQueue {
    mix_start: Option<usize>,
    queue: Vec<MediaTrack>,
    index: usize,
    revision: u64,
}

/// Why the player moved to another track. Rotor feedback differs between a
/// deliberate skip and a track that simply ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepReason {
    User,
    Finished,
    /// The refreshed stream still cannot be decoded. Do not report a skip.
    Unavailable,
    /// Moving because of an explicit "dislike": no extra skip feedback.
    Silent,
}

/// Background request for the next radio batch.
///
/// The batch is fetched while the last known track is still playing and is
/// appended to the queue as soon as it arrives. The marker makes a late answer
/// harmless: a new session, a different queue tail or a newer request discards
/// it instead of polluting the player.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PrefetchJob {
    session: u64,
    station: String,
    last_key: TrackKey,
}

/// Background preparation of the next queue item's playable link.
///
/// The job never edits the queue or playback state. Its session and key only
/// let a late answer decide whether it still describes the actual next track;
/// the resolved link itself lives in the shared stream cache.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StreamPrefetchJob {
    original: bool,
    index: usize,
    session: u64,
    key: TrackKey,
}

/// Stores the active media session and publishes every change on the core bus.
pub struct MediaService {
    state: Mutex<MediaState>,
    history: Mutex<Vec<HistoryEntry>>,
    history_path: PathBuf,
    events: EventBus,
    revision: AtomicU64,
    music: Arc<MusicService>,
    /// Stream resolution seam: production uses the music service, tests can
    /// inject a slow or failing resolver without touching the network.
    streams: Arc<dyn StreamResolver>,
    /// Account likes copied into the player. Kept briefly so a radio batch
    /// that the host requests on its own still shows the right like state.
    liked_cache: Mutex<Option<(Instant, Vec<String>)>>,
    liked_yandex_tracks: Mutex<Vec<MediaTrack>>,
    like_write: Mutex<()>,
    /// Local likes of sources without an account of their own.
    likes: Arc<LikeStore>,
    /// EWO MIX engine, attached during bootstrap. Tests that never touch the
    /// mix leave it absent.
    mix: Mutex<Option<Arc<MixService>>>,
    /// Bumped by every explicit play and stop. A prefetch of an older session
    /// must not append its tracks to the queue that replaced it.
    session: AtomicU64,
    /// The one background batch request that may be in flight.
    prefetch: Mutex<Option<PrefetchJob>>,
    prefetch_finished: Condvar,
    /// The one background stream-link request that may be in flight.
    stream_prefetch: Mutex<Option<StreamPrefetchJob>>,
    prepared: Mutex<Option<PreparedRow>>,
    /// Short-lived ordered snapshots for the paginated history view.
    history_pages: PageStore<HistoryEntry>,
}

struct PreparedRow {
    job: StreamPrefetchJob,
    track: MediaTrack,
    key: TrackKey,
    original: bool,
    unverified: bool,
}

#[derive(Debug)]
struct PlaybackStream {
    key: TrackKey,
    stream: PreparedStream,
    original: bool,
    unverified: bool,
}

impl MediaState {
    fn apply_stream(&mut self, resolved: PlaybackStream) {
        self.url = Some(resolved.stream.url);
        self.preview = resolved.stream.preview;
        self.playback_source = self
            .track
            .as_ref()
            .filter(|track| track.source != resolved.key.source())
            .map(|_| resolved.key.source().to_owned());
        self.playback_key = Some(resolved.key);
        self.playback_original = resolved.original;
        self.playback_edition_unverified = resolved.unverified;
    }
}

impl MediaService {
    fn original_mode(&self) -> bool {
        self.music.music_edition() == ewo_music_core::TrackSearchEdition::Uncensored
    }

    fn resolve_playback(
        &self,
        track: &MediaTrack,
        force: bool,
    ) -> Result<PlaybackStream, ServiceError> {
        if track.source == LOCAL_SOURCE {
            return self.resolve_standard(track, force);
        }
        if self.original_mode() {
            return self
                .resolve_original(track, force)
                .or_else(|| self.resolve_full_source_fallback(track, force))
                .ok_or_else(Self::original_unavailable);
        }
        if !track.available {
            return self
                .music
                .indexed_stream(&track.key(), None, force)
                .map(|stream| Self::edition_playback(stream, false))
                .ok_or_else(|| ServiceError::new("unavailable", "artist_audio_unavailable"));
        }
        if super::replacements::Feed::for_source(&track.source).is_some()
            && !super::replacements::is_synthetic(&track.id)
            && self.music.has_yandex_session()
        {
            let key = TrackKey::new(YANDEX_SOURCE, &track.id);
            if let Ok(stream) = self.streams.resolve_stream(&key, force) {
                if !stream.preview {
                    return Ok(PlaybackStream {
                        key,
                        stream,
                        original: false,
                        unverified: false,
                    });
                }
            }
        }
        let standard = self.resolve_standard(track, force);
        if standard.as_ref().is_ok_and(|stream| !stream.stream.preview) {
            return standard;
        }
        if let Some(stream) = self.music.indexed_stream(&track.key(), None, force) {
            return Ok(Self::edition_playback(stream, false));
        }
        if track.is_yandex() {
            if let Some(stream) = self.music.standard_external_stream(track) {
                return Ok(Self::edition_playback(stream, false));
            }
        }
        standard
    }

    fn resolve_original(&self, track: &MediaTrack, force: bool) -> Option<PlaybackStream> {
        let resolved = self.music.original_stream(track, force).ok()?;
        Some(Self::edition_playback(resolved, true))
    }

    fn resolve_full_source_fallback(
        &self,
        track: &MediaTrack,
        force: bool,
    ) -> Option<PlaybackStream> {
        if let Ok(stream) = self.resolve_standard(track, force) {
            if !stream.stream.preview {
                return Some(stream);
            }
        }
        if super::replacements::Feed::for_source(&track.source).is_some()
            && !super::replacements::is_synthetic(&track.id)
            && self.music.has_yandex_session()
        {
            let key = TrackKey::new(YANDEX_SOURCE, &track.id);
            let stream = self.streams.resolve_stream(&key, force).ok()?;
            if !stream.preview {
                return Some(PlaybackStream {
                    key,
                    stream,
                    original: false,
                    unverified: false,
                });
            }
        }
        None
    }

    fn edition_playback(resolved: super::edition::EditionStream, original: bool) -> PlaybackStream {
        PlaybackStream {
            stream: resolved.stream,
            original,
            key: resolved.key,
            unverified: original && !resolved.marked,
        }
    }

    fn original_unavailable() -> ServiceError {
        let code = super::edition::ORIGINAL_UNAVAILABLE;
        ServiceError::new(code, code)
    }

    fn resolve_standard(
        &self,
        track: &MediaTrack,
        force: bool,
    ) -> Result<PlaybackStream, ServiceError> {
        let key = track.key();
        let stream = self.streams.resolve_stream(&key, force)?;
        Ok(PlaybackStream {
            key,
            stream,
            original: false,
            unverified: false,
        })
    }
    fn resolve_row(
        &self,
        row: &MediaTrack,
        session: u64,
    ) -> Result<(MediaTrack, PlaybackStream), ServiceError> {
        if let Some(recording) = &row.saved_recording {
            let stream = self
                .streams
                .resolve_stream(&recording.key, false)
                .map_err(|_| ServiceError::new("unavailable", "saved_recording_unavailable"))?;
            if stream.preview {
                return Err(ServiceError::new(
                    "unavailable",
                    "saved_recording_unavailable",
                ));
            }
            let mut track = row.clone();
            self.apply_cached_like(&mut track);
            return Ok((
                track,
                PlaybackStream {
                    key: recording.key.clone(),
                    stream,
                    original: false,
                    unverified: false,
                },
            ));
        }
        // If the preference changed during a catalogue request, discard that answer.
        loop {
            let original = self.original_mode();
            let result = (|| {
                if let Some(track) = row.artist_row.as_ref().and_then(|r| r.preferred(original)) {
                    if let Ok(stream) = self.streams.resolve_stream(&track.key(), false) {
                        if !stream.preview {
                            let unverified = original
                                && !ewo_music_core::TrackSearchEdition::Uncensored
                                    .accepts(&track.title, track.version.as_deref());
                            let key = track.key();
                            return Ok((
                                row.clone(),
                                PlaybackStream {
                                    key,
                                    stream,
                                    original,
                                    unverified,
                                },
                            ));
                        }
                    }
                }
                let mut track = if let Some(recording) = &row.artist_row {
                    let result = recording.resolve(|| {
                        self.session.load(Ordering::Relaxed) != session
                            || original != self.original_mode()
                    });
                    let mut track = match result {
                        Ok(track) => track,
                        Err(error)
                            if original && matches!(error.code, "unavailable" | "timeout") =>
                        {
                            if let Ok(stream) = self.music.external_original_stream(row, false) {
                                return Ok((row.clone(), Self::edition_playback(stream, true)));
                            }
                            if let Some(stream) = self.resolve_full_source_fallback(row, false) {
                                return Ok((row.clone(), stream));
                            }
                            return Err(Self::original_unavailable());
                        }
                        Err(error) => return Err(error),
                    };
                    track.artist_row = Some(recording.clone());
                    track
                } else {
                    row.clone()
                };
                self.apply_cached_like(&mut track);
                if row.artist_row.is_none() {
                    return Ok((track, self.resolve_playback(row, false)?));
                }
                let mut stream = self.resolve_standard(&track, false)?;
                let marked = ewo_music_core::TrackSearchEdition::Uncensored
                    .accepts(&track.title, track.version.as_deref());
                let replacement = super::replacements::Feed::for_source(&track.source).is_some();
                stream.original = original
                    && !stream.stream.preview
                    && !matches!(track.source.as_str(), LOCAL_SOURCE | YANDEX_SOURCE)
                    && !ewo_music_core::is_edited_recording(&track.title, track.version.as_deref());
                stream.unverified = stream.original && (!marked || replacement);
                if track.key() != row.key() {
                    track = row.clone();
                    self.apply_cached_like(&mut track);
                }
                Ok((track, stream))
            })();
            if original == self.original_mode() {
                return result;
            }
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn inspect_collection_audio(
        &self,
        row: &MediaTrack,
    ) -> Result<(TrackKey, PreparedStream, bool), ServiceError> {
        let session = self.session.load(Ordering::Relaxed);
        match self.resolve_row(row, session) {
            Ok((_, audio)) => Ok((audio.key, audio.stream, audio.unverified)),
            Err(error) => {
                let key = row
                    .saved_recording
                    .as_ref()
                    .map(|saved| saved.key.clone())
                    .unwrap_or_else(|| row.key());
                if let Ok(stream) = self.streams.resolve_stream(&key, false) {
                    if stream.preview {
                        return Ok((key, stream, false));
                    }
                }
                Err(error)
            }
        }
    }

    pub(super) fn automatic_recording(
        &self,
        row: &MediaTrack,
    ) -> Result<super::likes::SavedRecording, ServiceError> {
        let playback = self.resolve_playback(row, false)?;
        if playback.stream.preview {
            return Err(ServiceError::new("unavailable", "artist_audio_unavailable"));
        }
        let version = if playback.key == row.key() {
            row.version.clone()
        } else if playback.original && !playback.unverified {
            Some("uncensored".to_owned())
        } else {
            None
        };
        Ok(super::likes::SavedRecording {
            key: playback.key,
            version,
        })
    }

    fn resolve_candidate(
        &self,
        row: &MediaTrack,
        index: usize,
        session: u64,
    ) -> Result<(MediaTrack, PlaybackStream), ServiceError> {
        let job = StreamPrefetchJob {
            original: self.original_mode(),
            index,
            session,
            key: row.key(),
        };
        let prepared = self
            .prepared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut item) = prepared.filter(|item| item.job == job) {
            // Only the identity is retained. The stream cache owns URL expiry and revocation.
            if let Ok(stream) = self.streams.resolve_stream(&item.key, false) {
                if self.original_mode() == job.original {
                    self.apply_cached_like(&mut item.track);
                    return Ok((
                        item.track,
                        PlaybackStream {
                            stream,
                            key: item.key,
                            original: item.original,
                            unverified: item.unverified,
                        },
                    ));
                }
            }
        }
        self.resolve_row(row, session)
    }

    pub fn new(events: EventBus, music: Arc<MusicService>, history_path: PathBuf) -> Self {
        Self::with_likes(events, music, Arc::new(LikeStore::memory()), history_path)
    }

    /// Builds a player that shares the persistent like store of the shell.
    pub fn with_likes(
        events: EventBus,
        music: Arc<MusicService>,
        likes: Arc<LikeStore>,
        history_path: PathBuf,
    ) -> Self {
        let streams: Arc<dyn StreamResolver> = music.clone();
        Self::with_streams(events, music, likes, streams, history_path)
    }

    fn with_streams(
        events: EventBus,
        music: Arc<MusicService>,
        likes: Arc<LikeStore>,
        streams: Arc<dyn StreamResolver>,
        history_path: PathBuf,
    ) -> Self {
        let history = std::fs::read(&history_path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Vec<HistoryEntry>>(&raw).ok())
            .unwrap_or_default();
        Self {
            state: Mutex::new(MediaState::default()),
            history: Mutex::new(history),
            history_path,
            events,
            revision: AtomicU64::new(0),
            music,
            streams,
            liked_cache: Mutex::new(None),
            liked_yandex_tracks: Mutex::new(Vec::new()),
            like_write: Mutex::new(()),
            likes,
            mix: Mutex::new(None),
            session: AtomicU64::new(0),
            prefetch: Mutex::new(None),
            prefetch_finished: Condvar::new(),
            stream_prefetch: Mutex::new(None),
            prepared: Mutex::new(None),
            history_pages: PageStore::new(),
        }
    }

    /// Attaches the EWO MIX engine after construction. Replacing it is safe:
    /// the queue and the history live in the player, not in the engine.
    pub fn attach_mix(&self, mix: Arc<MixService>) {
        *self
            .mix
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(mix);
    }

    fn mix(&self) -> Option<Arc<MixService>> {
        self.mix
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Account likes, refreshed at most once a minute.
    ///
    /// A failure is not fatal: the flags that the module already provided are
    /// kept, so a short network outage never clears the like button.
    fn liked_ids(&self) -> Vec<String> {
        let cache = self
            .liked_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, ids)) = cache.as_ref() {
            if at.elapsed() < Duration::from_secs(60) {
                return ids.clone();
            }
        }
        // A failed refresh falls back to the last known set instead of
        // clearing every like flag in the player.
        let stale = cache.as_ref().map(|(_, ids)| ids.clone());
        drop(cache);
        let Ok(ids) = self.music.liked_ids() else {
            return stale.unwrap_or_default();
        };
        let mut cache = self
            .liked_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *cache = Some((Instant::now(), ids.clone()));
        ids
    }

    /// Applies the like state without a network request.
    ///
    /// Yandex flags come from the short-lived account cache, every other source
    /// from the persistent local like store. The cache belongs to the account
    /// and must never leak onto a same-id track of another source.
    pub(super) fn apply_cached_like(&self, track: &mut MediaTrack) {
        let snapshot = like_snapshot(track);
        let local = self.likes.contains_recording(&track.key(), &snapshot);
        if track.is_yandex() {
            let cache = self
                .liked_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((_, ids)) = cache.as_ref() {
                track.liked = local || ids.iter().any(|id| id == &track.id);
            } else {
                track.liked |= local;
            }
        } else {
            track.liked = local || self.yandex_like_equivalent(&snapshot).is_some();
        }
    }

    fn yandex_like_equivalent(&self, snapshot: &LikeSnapshot) -> Option<TrackKey> {
        self.liked_yandex_tracks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|track| snapshot.same_recording(&like_snapshot(track)))
            .map(MediaTrack::key)
    }

    pub(super) fn remember_yandex_like_tracks(&self, tracks: Vec<MediaTrack>, replace: bool) {
        let mut known = self
            .liked_yandex_tracks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if replace {
            known.clear();
        }
        for track in tracks {
            if !known.iter().any(|item| item.id == track.id) {
                known.push(track);
            }
        }
    }

    pub(super) fn write_recording_like(
        &self,
        track: &MediaTrack,
        liked: bool,
        recording: Option<super::likes::SavedRecording>,
    ) -> Result<Option<TrackKey>, ServiceError> {
        let _guard = self.like_write.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = like_snapshot(track);
        let key = track.key();
        let account_key = if track.is_yandex() {
            Some(key.clone())
        } else if !self.music.has_yandex_session() {
            None
        } else {
            self.yandex_like_equivalent(&snapshot)
                .or_else(|| {
                    track
                        .artist_row
                        .as_ref()
                        .and_then(|row| row.yandex_like_key(&snapshot))
                })
                .or_else(|| self.search_yandex_like_key(track, &snapshot))
        };
        if let Some(account_key) = &account_key {
            self.music.set_like_for(account_key, liked)?;
            self.remember_like(account_key, liked);
            let mut known = self
                .liked_yandex_tracks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            known.retain(|item| {
                !item.same_key(account_key) && !snapshot.same_recording(&like_snapshot(item))
            });
            if liked {
                let mut account_track = track.clone();
                account_track.id = account_key.track_id().to_owned();
                account_track.source = account_key.source().to_owned();
                known.push(account_track);
            }
            self.likes.set(key.clone(), snapshot.clone(), false)?;
        } else {
            self.likes.set(key.clone(), snapshot.clone(), liked)?;
        }
        let anchor = account_key.clone().unwrap_or(key);
        if !liked || (recording.is_some() && self.likes.recording(&anchor, &snapshot).is_none()) {
            self.likes.set_recording(anchor, snapshot, recording)?;
        }
        Ok(account_key)
    }

    fn search_yandex_like_key(
        &self,
        track: &MediaTrack,
        snapshot: &LikeSnapshot,
    ) -> Option<TrackKey> {
        if snapshot.duration_ms.is_none() || snapshot.artists.is_empty() {
            return None;
        }
        let status = self.music.handle("status", &json!({})).ok()?;
        if status.get("connected").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let query = format!("{} {}", track.artists.join(" "), track.title);
        let result = self
            .music
            .handle("search", &json!({"query":query,"type":"track"}))
            .ok()?;
        result
            .get("tracks")?
            .as_array()?
            .iter()
            .filter_map(|value| super::collection::yandex_track(value, false))
            .find(|candidate| {
                snapshot.same_recording(&like_snapshot(
                    &super::collection::CollectionService::queue_metadata(candidate),
                ))
            })
            .map(|candidate| candidate.key())
    }

    /// Same as [`Self::apply_cached_like`] for a whole module-provided list.
    fn apply_cached_likes(&self, track: &mut MediaTrack, queue: &mut [MediaTrack]) {
        self.apply_cached_like(track);
        for item in queue.iter_mut() {
            self.apply_cached_like(item);
        }
    }

    /// Seeds the account cache with a set the shell already fetched, so the
    /// player bar is correct before the module makes its own like request.
    pub fn remember_account_likes(&self, ids: Vec<String>) {
        let mut cache = self
            .liked_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *cache = Some((Instant::now(), ids));
    }

    /// Keeps the local like cache in step with a change made by the player.
    /// Likes are account state of Yandex; another source can reuse the same
    /// identifier without inheriting the flag.
    fn remember_like(&self, key: &TrackKey, liked: bool) {
        if !key.is_source(YANDEX_SOURCE) {
            return;
        }
        let mut cache = self
            .liked_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, ids)) = cache.as_mut() {
            ids.retain(|id| id != key.track_id());
            if liked {
                ids.push(key.track_id().to_string());
            }
        }
    }

    /// A poisoned lock means another thread panicked while holding it. The
    /// player must keep working, so the session data is recovered as is.
    fn lock(&self) -> MutexGuard<'_, MediaState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Returns a copy of the current session.
    pub fn snapshot(&self) -> MediaState {
        self.lock().clone()
    }

    /// Starts a new transport epoch. The queue now describes a different
    /// listening session, so a batch requested for the previous one is stale.
    fn begin_session(&self) -> u64 {
        let mut state = self.lock();
        state.navigation.cancel();
        state.undo = None;
        let session = self.session.fetch_add(1, Ordering::Relaxed) + 1;
        drop(state);
        let mut job = self
            .prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *job = None;
        self.prefetch_finished.notify_all();
        session
    }

    /// Claims the right to fetch the next batch in the background.
    fn arm_prefetch(self: &Arc<Self>, station: &str, last_key: TrackKey) {
        let session = self.session.load(Ordering::Relaxed);
        let job = PrefetchJob {
            session,
            station: station.to_string(),
            last_key,
        };
        let mut current = self
            .prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if current.as_ref() == Some(&job) {
            return;
        }
        *current = Some(job.clone());
        self.prefetch_finished.notify_all();
        drop(current);
        let media = Arc::clone(self);
        std::thread::spawn(move || media.prefetch_next_batch(job));
    }

    /// Module that owns the current session, if any.
    pub fn owner(&self) -> Option<String> {
        let state = self.lock();
        if state.track.is_some() && !state.owner.is_empty() {
            Some(state.owner.clone())
        } else {
            None
        }
    }

    /// Listening history of one module, newest first.
    ///
    /// The host answers through a fixed 256 KiB buffer, so the list is capped:
    /// older entries stay on disk and are not lost.
    pub fn history_for(&self, module_id: &str) -> Vec<HistoryEntry> {
        self.history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|entry| entry.owner == module_id)
            .take(200)
            .cloned()
            .collect()
    }

    /// One page of the listening history of a module, newest first.
    ///
    /// The first request snapshots the owner's entries so a track that starts
    /// while the user scrolls cannot shift the next page. The snapshot holds
    /// at most 300 entries, the same bound as the persisted history.
    pub fn history_page(&self, module_id: &str, args: &Value) -> Result<Value, ServiceError> {
        let limit = cursor::limit_from_args(args, cursor::DEFAULT_PAGE_LIMIT)
            .map_err(|message| ServiceError::new("input", message))?;
        let cursor = cursor::cursor_from_args(args)
            .map_err(|message| ServiceError::new("input", message))?;
        let page = match cursor {
            Some(cursor) => self
                .history_pages
                .next(module_id, "history", cursor, limit)
                .map_err(|error| ServiceError::new("input", error.message()))?,
            None => {
                let entries: Vec<HistoryEntry> = {
                    let history = self
                        .history
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    history
                        .iter()
                        .filter(|entry| entry.owner == module_id)
                        .take(300)
                        .cloned()
                        .collect()
                };
                self.history_pages
                    .first(module_id, "history", entries, limit)
            }
        };
        Ok(json!({
            "items": page.items,
            "nextCursor": page.next_cursor,
            "total": page.total,
        }))
    }

    /// Appends a started track to the history and persists it.
    fn record_history(&self, track: &MediaTrack, station: Option<&str>, owner: &str) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or_default();
        let mut history = self
            .history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // A paused track that is resumed is not a new play. Two starts of the
        // same recording within a few seconds are one event; the same provider
        // identifier from another source is a different recording.
        if let Some(last) = history.first() {
            if last.owner == owner
                && last.track.key() == track.key()
                && now - last.played_at < 4_000
            {
                return;
            }
        }
        history.insert(
            0,
            HistoryEntry {
                played_at: now,
                track: track.clone(),
                station: station.map(str::to_string),
                owner: owner.to_string(),
            },
        );
        history.truncate(300);
        let data = serde_json::to_vec_pretty(&*history).ok();
        drop(history);
        if let Some(data) = data {
            if let Some(parent) = self.history_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let tmp = self.history_path.with_extension("tmp");
            if std::fs::write(&tmp, data).is_ok() {
                let _ = std::fs::rename(&tmp, &self.history_path);
            }
        }
    }

    /// Toggles the like flag of the current track.
    ///
    /// Yandex likes are account state and are sent to the account. Every other
    /// source is stored by the shell, so a local file keeps its like after a
    /// restart and never pretends to be a Yandex sync.
    pub fn toggle_like(&self) -> MediaState {
        let start = self.snapshot();
        let Some(track) = start.track.clone() else {
            return start;
        };
        self.set_like_state(&track, !track.liked)
    }

    /// Sets the like of one explicit queue row.
    ///
    /// The source-aware rows of EWO MIX use this instead of the current-track
    /// toggle: a row of another source can no longer inherit a Yandex like of
    /// the same identifier.
    pub fn set_liked_key(&self, key: &TrackKey, liked: bool) -> MediaState {
        let start = self.snapshot();
        let track = start
            .track
            .as_ref()
            .filter(|track| track.same_key(key))
            .or_else(|| start.queue.iter().find(|track| track.same_key(key)))
            .cloned();
        let Some(track) = track else {
            return start;
        };
        self.set_like_state(&track, liked)
    }

    fn set_like_state(&self, track: &MediaTrack, liked: bool) -> MediaState {
        let key = track.key();
        let recording = if liked {
            let state = self.lock();
            state
                .track
                .as_ref()
                .filter(|current| current.same_key(&key))
                .filter(|_| state.url.is_some() && !state.preview)
                .and_then(|_| state.playback_key.clone())
                .map(|played_key| super::likes::SavedRecording {
                    version: if played_key == key {
                        track.version.clone()
                    } else if state.playback_original && !state.playback_edition_unverified {
                        Some("uncensored".into())
                    } else {
                        None
                    },
                    key: played_key,
                })
        } else {
            None
        };
        let outcome = self.write_recording_like(track, liked, recording);
        if let Err(err) = outcome {
            let mut state = self.lock();
            state.error = Some(err.message);
            state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
            let snapshot = state.clone();
            drop(state);
            self.publish(snapshot.clone());
            return snapshot;
        }
        let snapshot = like_snapshot(track);
        if let Some(mix) = self.mix() {
            mix.note_like();
        }
        let mut state = self.lock();
        state.error = None;
        if let Some(current) = state.track.as_mut() {
            if current.same_key(&key) || snapshot.same_recording(&like_snapshot(current)) {
                current.liked = liked;
            }
        }
        for item in state.queue.iter_mut() {
            if item.same_key(&key) || snapshot.same_recording(&like_snapshot(item)) {
                item.liked = liked;
            }
        }
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        self.publish_recording_like(track, liked);
        snapshot
    }

    pub(super) fn publish_recording_like(&self, track: &MediaTrack, liked: bool) {
        let saved = self.likes.recording(&track.key(), &like_snapshot(track));
        self.events.publish(HubEvent::new("collection", "recording-like", json!({
            "source": track.source, "id": track.id, "title": track.title, "artists": track.artists,
            "version": track.version, "durationMs": track.duration_ms, "liked": liked,
            "album": track.album, "albumId": track.album_id, "artistIds": track.artist_ids,
            "genres": track.genres, "coverUrl": track.cover_url, "available": track.available,
            "savedRecording": saved,
        })));
    }

    /// Updates the like flag without touching the account. The module calls
    /// this after it changed a like itself, so the player bar stays in sync.
    pub fn set_liked(&self, key: &TrackKey, liked: bool) -> MediaState {
        self.patch_liked(key, None, liked)
    }

    pub(super) fn set_liked_recording(&self, track: &MediaTrack, liked: bool) -> MediaState {
        self.patch_liked(&track.key(), Some(&like_snapshot(track)), liked)
    }

    fn patch_liked(
        &self,
        key: &TrackKey,
        recording: Option<&LikeSnapshot>,
        liked: bool,
    ) -> MediaState {
        if let Some(mix) = self.mix() {
            mix.note_like();
        }
        self.remember_like(key, liked);
        let mut state = self.lock();
        let mut changed = false;
        if let Some(current) = state.track.as_mut() {
            if (current.same_key(key)
                || recording
                    .is_some_and(|snapshot| snapshot.same_recording(&like_snapshot(current))))
                && current.liked != liked
            {
                current.liked = liked;
                changed = true;
            }
        }
        for item in state.queue.iter_mut() {
            if (item.same_key(key)
                || recording.is_some_and(|snapshot| snapshot.same_recording(&like_snapshot(item))))
                && item.liked != liked
            {
                item.liked = liked;
                changed = true;
            }
        }
        if !changed {
            return state.clone();
        }
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    /// Applies edited local metadata to the current track and its queue rows.
    ///
    /// Only the visible fields of the same `TrackKey` change. The stream link,
    /// the queue position, the like flag and the history identity stay intact,
    /// so saving a title never restarts playback.
    pub fn update_track_metadata(&self, updated: &MediaTrack) -> Option<MediaState> {
        if updated.source != LOCAL_SOURCE {
            return None;
        }
        let key = updated.key();
        let mut state = self.lock();
        let mut changed = false;
        if let Some(current) = state.track.as_mut() {
            if current.same_key(&key) {
                changed |= current.update_visible_from(updated);
            }
        }
        for item in state.queue.iter_mut() {
            if item.same_key(&key) {
                changed |= item.update_visible_from(updated);
            }
        }
        if !changed {
            return None;
        }
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        Some(snapshot)
    }

    /// Starts a new session or replaces the current track.
    ///
    /// The stream URL is resolved here, on the host side, so a module with
    /// `audio:play` can start a track but never reads or replays the link.
    pub fn play(
        self: &Arc<Self>,
        owner: &str,
        track: MediaTrack,
        queue: Vec<MediaTrack>,
        index: usize,
        station: Option<String>,
        batch_id: Option<String>,
    ) -> MediaState {
        self.play_session(
            self.begin_session(),
            owner,
            track,
            queue,
            index,
            station,
            batch_id,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn play_session(
        self: &Arc<Self>,
        session: u64,
        owner: &str,
        mut track: MediaTrack,
        mut queue: Vec<MediaTrack>,
        index: usize,
        station: Option<String>,
        batch_id: Option<String>,
        wave_seed: Option<MediaTrack>,
        wave_artist: Option<ewo_music_core::FavoriteArtist>,
    ) -> MediaState {
        if let Some(batch) = batch_id.clone() {
            track.batch_id = Some(batch.clone());
            for item in &mut queue {
                item.batch_id = Some(batch.clone());
            }
        }
        self.apply_cached_likes(&mut track, &mut queue);
        let resolved = self.resolve_row(&track, session);

        let mut state = self.lock();
        // A second play may have started while this one was resolving. The
        // older answer must never overwrite the newer session.
        if self.session.load(Ordering::Relaxed) != session {
            return state.clone();
        }
        match resolved {
            Ok((track, resolved)) => {
                if let Some(item) = queue.get_mut(index) {
                    *item = track.clone();
                }
                if queue.is_empty() {
                    queue.push(track.clone());
                }
                state.navigation.reset();
                state.undo = None;
                let previous = state.track.clone();
                let previous_station = state.station.clone();
                let previous_batch = previous
                    .as_ref()
                    .and_then(|item| item.batch_id.clone())
                    .or_else(|| state.batch_id.clone());
                state.owner = owner.to_string();
                state.artist_origin = track.artist_row.as_ref().map(|row| row.origin());
                state.track = Some(track.clone());
                state.apply_stream(resolved);
                state.queue = queue;
                state.mix_start = None;
                state.index = index.min(state.queue.len() - 1);
                state.playing = true;
                state.error = None;
                state.station = station;
                state.wave_seed = wave_seed;
                state.wave_artist = wave_artist;
                state.disliked_tracks.clear();
                state.batch_id = batch_id;
                state.last_dislike = None;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                state.stream_revision = state.stream_revision.wrapping_add(1);
                state.playback_id = state.revision;
                let snapshot = state.clone();
                drop(state);
                if snapshot.station.as_deref() == Some(MIX_STATION) {
                    if let Some(mix) = self.mix() {
                        mix.note_shown(&snapshot.queue);
                    }
                }
                self.record_history(
                    snapshot.track.as_ref().unwrap_or(&track),
                    snapshot.station.as_deref(),
                    &snapshot.owner,
                );

                // A track that was cut off by starting another one is a skip
                // for the station; the new start is reported right away.
                if let (Some(station), Some(previous)) =
                    (previous_station.as_deref(), previous.as_ref())
                {
                    if previous.key() != track.key() {
                        self.report(
                            station,
                            "skip",
                            Some(&previous.id),
                            previous_batch.as_deref(),
                            None,
                        );
                    }
                }
                if let Some(station) = snapshot.station.as_deref() {
                    self.report(
                        station,
                        "trackStarted",
                        Some(&track.id),
                        snapshot.batch_id.as_deref(),
                        None,
                    );
                }
                self.publish(snapshot.clone());
                self.maybe_prefetch(&snapshot);
                self.maybe_prefetch_stream();
                snapshot
            }
            Err(err) => {
                // The previous session is kept, but it must not keep playing
                // as if the new track had started.
                state.playing = false;
                state.error = Some(err.message);
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                let snapshot = state.clone();
                drop(state);
                self.publish(snapshot.clone());
                snapshot
            }
        }
    }

    /// Updates the play/pause flag of an existing session.
    pub fn set_playing(self: &Arc<Self>, playing: bool) -> MediaState {
        let mut state = self.lock();
        if playing
            && state.station.as_deref() == Some(MIX_STATION)
            && state
                .track
                .as_ref()
                .is_some_and(|track| self.mix().is_some_and(|mix| mix.is_disliked(track)))
        {
            return state.clone();
        }
        if state.track.is_some() {
            state.navigation.cancel();
            state.playing = playing;
            if playing {
                state.error = None;
            }
            state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        }
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        if playing {
            if snapshot.ready_for_mix() {
                self.maybe_prefetch(&snapshot);
            }
            self.maybe_prefetch_stream();
        }
        snapshot
    }

    /// Resolves a fresh link for the current track without touching the queue.
    ///
    /// The command is used by the interface when the audio element reports a
    /// network error or an expired link. The optional source belongs to the
    /// same identity check: an omitted source is accepted only for the track
    /// that is actually current, and a supplied source must match it. A slow
    /// refresh of an old track can never replace the link of a track that
    /// started meanwhile.
    pub fn refresh_current_stream(
        &self,
        source: Option<&str>,
        track_id: &str,
    ) -> Result<MediaState, ServiceError> {
        let session = self.session.load(Ordering::Relaxed);
        let (track, started, revision, stream_key, original, unverified, old_url) = {
            let state = self.lock();
            let current = state
                .track
                .as_ref()
                .ok_or_else(|| ServiceError::new("stale", "the player has no current track"))?;
            if current.id != track_id {
                return Err(ServiceError::new(
                    "stale",
                    "the requested track is no longer current",
                ));
            }
            if source.is_some_and(|source| source != current.source) {
                return Err(ServiceError::new(
                    "stale",
                    "the requested track belongs to another source",
                ));
            }
            (
                current.clone(),
                state.playback_id,
                state.stream_revision,
                state.playback_key.clone().unwrap_or_else(|| current.key()),
                state.playback_original,
                state.playback_edition_unverified,
                state.url.clone(),
            )
        };

        let key = track.key();
        let locked = track.saved_recording.is_some();
        let fresh = self
            .streams
            .resolve_stream(&stream_key, true)
            .and_then(|stream| {
                if locked && stream.preview {
                    Err(ServiceError::new(
                        "unavailable",
                        "saved_recording_unavailable",
                    ))
                } else {
                    Ok(stream)
                }
            });
        let changed = locked
            || fresh
                .as_ref()
                .is_ok_and(|stream| Some(&stream.url) != old_url.as_ref());
        // A provider can return the exact same broken URL. Prefer an equivalent
        // full recording from a different catalogue before giving up on this row.
        let replacement_origin = track
            .artist_row
            .as_ref()
            .and_then(|row| row.replacement_origin())
            .unwrap_or_else(|| {
                if super::replacements::Feed::for_source(stream_key.source()).is_some() {
                    stream_key.clone()
                } else {
                    key.clone()
                }
            });
        let replacement = (!changed && stream_key.source() != LOCAL_SOURCE)
            .then(|| {
                self.music
                    .indexed_stream(&replacement_origin, Some(&stream_key), false)
            })
            .flatten()
            .map(|stream| Self::edition_playback(stream, original));
        let alternate = track
            .artist_row
            .as_ref()
            .filter(|_| !changed && stream_key.source() != LOCAL_SOURCE)
            .and_then(|row| {
                row.alternatives(&track, stream_key.source(), original)
                    .take(3)
                    .find_map(|(key, unverified)| {
                        let stream = self.streams.resolve_stream(&key, false).ok()?;
                        (!stream.preview).then_some(PlaybackStream {
                            key,
                            stream,
                            original,
                            unverified,
                        })
                    })
            });
        let resolved = match replacement.or(alternate).or_else(|| {
            if !changed && original {
                if let Some(recovered) = self
                    .music
                    .external_original_stream(&track, true)
                    .ok()
                    .filter(|resolved| Some(&resolved.stream.url) != old_url.as_ref())
                    .map(|resolved| Self::edition_playback(resolved, true))
                {
                    return Some(recovered);
                }
            }
            if !changed && stream_key != key {
                if original {
                    self.resolve_full_source_fallback(&track, true)
                } else {
                    self.resolve_standard(&track, true).ok()
                }
            } else {
                None
            }
        }) {
            Some(alternate) => alternate,
            None => PlaybackStream {
                key: stream_key,
                stream: fresh?,
                original,
                unverified,
            },
        };

        let mut state = self.lock();
        if self.session.load(Ordering::Relaxed) != session {
            return Err(ServiceError::new(
                "stale",
                "the listening session changed while the link was resolved",
            ));
        }
        let Some(current) = state.track.as_ref() else {
            return Err(ServiceError::new(
                "stale",
                "the player has no current track",
            ));
        };
        if !current.same_key(&key)
            || state.playback_id != started
            || state.stream_revision != revision
        {
            return Err(ServiceError::new(
                "stale",
                "the requested track is no longer current",
            ));
        }
        state.apply_stream(resolved);
        state.error = None;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        state.stream_revision = state.stream_revision.wrapping_add(1);
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        Ok(snapshot)
    }

    /// Clears the session and stops the player in the interface.
    pub fn stop(&self) -> MediaState {
        // Invalidate every in-flight play before the state is cleared. If the
        // session were bumped after the reset, a slow `play` that began just
        // before the stop could pass its session check in the window between
        // the reset and the bump, and resurrect the stopped track.
        let _ = self.begin_session();
        let mut state = self.lock();
        let owner = state.owner.clone();
        *state = MediaState {
            auto_mix: state.auto_mix,
            revision: self.revision.fetch_add(1, Ordering::Relaxed) + 1,
            navigation: navigation::Navigation {
                request: state.navigation.request,
                ..Default::default()
            },
            ..Default::default()
        };
        let snapshot = state.clone();
        drop(state);
        self.publish_to(&owner, &snapshot);
        snapshot
    }

    /// Stops the player only if the given module owns the current session.
    pub fn stop_owned_by(&self, module_id: &str) {
        if self.owner().as_deref() == Some(module_id) {
            self.stop();
        }
    }

    /// Starts a fresh EWO MIX session.
    ///
    /// The first batch is assembled on the caller thread: the button already
    /// shows a busy state, and returning a half-empty player would be worse
    /// than a few seconds of honest waiting. Later batches are prefetched by
    /// the player while the current one is still playing.
    pub fn start_mix(self: &Arc<Self>, owner: &str) -> MediaState {
        self.start_mix_session(owner, None, None)
    }

    pub fn start_track_wave(self: &Arc<Self>, seed: MediaTrack) -> MediaState {
        self.start_mix_session("yandex.music", Some(seed), None)
    }

    pub fn start_artist_wave(
        self: &Arc<Self>,
        artist: ewo_music_core::FavoriteArtist,
    ) -> MediaState {
        self.start_mix_session("yandex.music", None, Some(artist))
    }

    fn start_mix_session(
        self: &Arc<Self>,
        owner: &str,
        seed: Option<MediaTrack>,
        artist: Option<ewo_music_core::FavoriteArtist>,
    ) -> MediaState {
        let session = self.begin_session();
        let Some(mix) = self.mix() else {
            return self.report_mix_start_error(session, "EWO MIX is not available".into());
        };
        let mut tracks = match mix.next_batch(10, &[], seed.as_ref(), artist.as_ref()) {
            Ok(tracks) => tracks,
            Err(error) if seed.is_some() || artist.is_some() => {
                return self.rejected_wave(session, error.code);
            }
            Err(error) => return self.report_mix_start_error(session, error.code.to_string()),
        };
        {
            let first_playable = tracks.iter().position(|track| {
                if self.session.load(Ordering::Relaxed) != session {
                    return false;
                }
                self.resolve_playback(track, false)
                    .is_ok_and(|resolved| !resolved.stream.preview)
            });
            let Some(index) = first_playable else {
                return self.rejected_wave(
                    session,
                    if seed.is_some() || artist.is_some() {
                        TRACK_WAVE_EMPTY
                    } else {
                        MIX_EMPTY
                    },
                );
            };
            tracks.drain(..index);
        }
        let Some(first) = tracks.first().cloned() else {
            return self.report_mix_start_error(session, MIX_EMPTY.into());
        };
        self.play_session(
            session,
            owner,
            first,
            tracks,
            0,
            Some(MIX_STATION.into()),
            None,
            seed,
            artist,
        )
    }

    fn rejected_wave(&self, session: u64, code: &str) -> MediaState {
        let mut result = self.snapshot();
        if self.session.load(Ordering::Relaxed) == session {
            result.error = Some(code.to_owned());
        }
        result
    }

    fn report_mix_start_error(&self, session: u64, message: String) -> MediaState {
        let mut state = self.lock();
        if self.session.load(Ordering::Relaxed) != session {
            return state.clone();
        }
        state.error = Some(message);
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    /// Assembles one EWO MIX batch without touching playback.
    fn fetch_mix_batch(&self, state: &MediaState) -> Result<Vec<MediaTrack>, String> {
        let mix = self
            .mix()
            .ok_or_else(|| "EWO MIX is not available".to_string())?;
        let exclude: Vec<TrackKey> = state.queue.iter().map(MediaTrack::key).collect();
        mix.next_batch(
            10,
            &exclude,
            state.wave_seed.as_ref(),
            state.wave_artist.as_ref(),
        )
        .map_err(|error| match error.code {
            TRACK_WAVE_EMPTY | MIX_EMPTY => error.code.to_string(),
            _ => error.message,
        })
    }

    /// Undoes the last EWO MIX dislike and returns to the rejected track.
    pub fn undo_dislike(self: &Arc<Self>) -> MediaState {
        self.undo_dislike_key(None)
    }

    pub fn undo_dislike_key(self: &Arc<Self>, key: Option<&TrackKey>) -> MediaState {
        let mut state = self.lock();
        let track = match key {
            Some(key) => state
                .queue
                .iter()
                .find(|track| track.same_key(key) && state.disliked_tracks.contains(key))
                .cloned(),
            None => state.last_dislike.clone(),
        };
        let Some(track) = track else {
            return state.clone();
        };
        state.disliked_tracks.retain(|key| !track.same_key(key));
        if state
            .last_dislike
            .as_ref()
            .is_some_and(|last| last.same_key(&track.key()))
        {
            state.last_dislike = None;
        }
        let index = state
            .queue
            .iter()
            .position(|item| item.same_key(&track.key()));
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        if let Some(mix) = self.mix() {
            mix.undo_dislike(&track);
        }
        match index {
            Some(index) => self.jump(index),
            None => {
                self.publish(snapshot.clone());
                snapshot
            }
        }
    }

    pub fn dislike_key(
        self: &Arc<Self>,
        key: &TrackKey,
        played_seconds: Option<i64>,
    ) -> MediaState {
        let mut state = self.lock();
        if state.station.as_deref() != Some(MIX_STATION) || state.disliked_tracks.contains(key) {
            return state.clone();
        }
        let Some(track) = state
            .queue
            .iter()
            .find(|track| track.same_key(key))
            .cloned()
        else {
            return state.clone();
        };
        if let Some(mix) = self.mix() {
            mix.dislike(&track);
        }
        let current = state.track.as_ref().is_some_and(|item| item.same_key(key));
        state.last_dislike = Some(track);
        state.disliked_tracks.push(key.clone());
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        if current {
            self.publish(snapshot);
            return self.step(1, StepReason::Silent, played_seconds);
        }
        self.publish(snapshot.clone());
        snapshot
    }

    /// Learns from intentional listening across the player. Negative feedback
    /// from a quick skip is only meaningful during recommendations.
    fn note_signal(
        &self,
        station: Option<&str>,
        track: &MediaTrack,
        reason: StepReason,
        played_seconds: Option<i64>,
    ) {
        let Some(mix) = self.mix() else {
            return;
        };
        match reason {
            StepReason::Finished | StepReason::User
                if played_seconds.is_some_and(|seconds| {
                    track.duration_ms.is_some_and(|duration| {
                        duration > 0 && seconds.saturating_mul(2000) >= duration
                    })
                }) =>
            {
                mix.note_signal(
                    track,
                    if reason == StepReason::Finished {
                        "finished"
                    } else {
                        "partial"
                    },
                )
            }
            StepReason::User
                if station == Some(MIX_STATION)
                    && played_seconds.is_some_and(|seconds| (1..20).contains(&seconds)) =>
            {
                mix.note_signal(track, "skip")
            }
            _ => {}
        }
    }

    /// Reports a like or dislike for the current track.
    ///
    /// A dislike also moves to the next track, which is how the Yandex clients
    /// behave. The track itself is not removed from the account library here;
    /// the module decides whether it also wants to change the liked list.
    pub fn feedback(self: &Arc<Self>, kind: &str, played_seconds: Option<i64>) -> MediaState {
        let snapshot = self.snapshot();
        let (Some(station), Some(track)) = (snapshot.station.as_deref(), snapshot.track.as_ref())
        else {
            return snapshot;
        };
        if !matches!(kind, "like" | "dislike") {
            return snapshot;
        }
        // EWO MIX has no Rotor session behind it. A dislike only changes the
        // host profile; the queue keeps the row so the listener can undo it.
        if station == MIX_STATION {
            if kind == "dislike" {
                return self.dislike_key(&track.key(), played_seconds);
            }
            // The like itself is toggled by the player or the module.
            return snapshot;
        }
        let batch_id = track.batch_id.as_deref().or(snapshot.batch_id.as_deref());
        if kind == "dislike" {
            // The dedicated dislike event is not accepted by every rotor
            // version; a skip still teaches the station that the track was
            // rejected, so it is the fallback.
            self.report_dislike(station, &track.id, batch_id);
            return self.step(1, StepReason::Silent, played_seconds);
        }
        self.report(station, kind, Some(&track.id), batch_id, played_seconds);
        snapshot
    }

    /// Moves through the queue and resolves the stream URL of the next track.
    ///
    /// The wave queue keeps every batch of the session, so crossing a batch
    /// border is a normal step. The next batch is usually already at the end of
    /// the queue; when the prefetch did not finish, it is fetched here and
    /// appended without dropping the tracks that are already known.
    pub fn step(
        self: &Arc<Self>,
        delta: i32,
        reason: StepReason,
        played_seconds: Option<i64>,
    ) -> MediaState {
        self.step_for(delta, reason, played_seconds, None)
    }

    /// Check the element's identity while claiming navigation, before any I/O.
    pub fn step_for(
        self: &Arc<Self>,
        delta: i32,
        reason: StepReason,
        played_seconds: Option<i64>,
        playback_id: Option<u64>,
    ) -> MediaState {
        let (start, candidates) = {
            let mut state = self.lock();
            if state.queue.is_empty()
                || state.track.is_none()
                || playback_id.is_some_and(|id| id != state.playback_id)
                || (matches!(reason, StepReason::Finished | StepReason::Unavailable)
                    && (!state.playing || state.navigation.pending.is_some()))
            {
                return state.clone();
            }
            let candidates = state.candidates(delta, reason);
            if candidates.is_empty() && delta < 0 {
                return state.clone();
            }
            state.navigation.cancel();
            state.navigation.pending = candidates.first().copied().or(Some(state.index));
            (state.clone(), candidates)
        };
        if delta > 0 && start.error.is_none() && !start.preview && start.playing {
            if let Some(track) = start.track.as_ref() {
                self.note_signal(start.station.as_deref(), track, reason, played_seconds);
            }
        }
        self.navigate(&start, candidates, delta, reason, played_seconds, true)
    }

    /// Appends the next wave batch and starts the track after the queue tail.
    fn step_past_wave(
        self: &Arc<Self>,
        start: &MediaState,
        station: &str,
        reason: StepReason,
        played_seconds: Option<i64>,
    ) -> MediaState {
        let last_key = start
            .queue
            .last()
            .map(MediaTrack::key)
            .or_else(|| start.track.as_ref().map(MediaTrack::key));
        let Some(last_key) = last_key else {
            return start.clone();
        };
        let session = self.session.load(Ordering::Relaxed);
        let next = (start.queue.len() - start.index) as i32;
        let fetched = if station == MIX_STATION || station == AUTO {
            // A jump may have skipped every remaining unavailable row. Start the
            // same bounded background prepare and never retry synchronously.
            if station == AUTO && self.snapshot().queue.len() == start.queue.len() {
                self.arm_prefetch(AUTO, last_key.clone());
            }
            let running = self
                .prefetch
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            drop(
                self.prefetch_finished
                    .wait_timeout_while(
                        running,
                        Duration::from_secs(if station == AUTO { 16 } else { 8 }),
                        |job| {
                            job.as_ref().is_some_and(|job| {
                                job.session == session
                                    && job.station == station
                                    && job.last_key == last_key
                            })
                        },
                    )
                    .unwrap_or_else(|error| error.into_inner()),
            );
            let current = self.snapshot();
            if self.session.load(Ordering::Relaxed) != session
                || current.index != start.index
                || current.track.as_ref().map(MediaTrack::key)
                    != start.track.as_ref().map(MediaTrack::key)
            {
                return current;
            }
            if current.queue.len() > start.queue.len() {
                return self.continue_wave(start, &current, next, reason, played_seconds);
            }
            if current.navigation.request != start.navigation.request {
                return current;
            }
            if station == AUTO {
                Err(MIX_EMPTY.to_owned())
            } else {
                self.fetch_mix_batch(&current)
            }
        } else {
            self.fetch_wave_batch(station, last_key.track_id())
        };
        let tracks = match fetched {
            Ok(tracks) => tracks,
            Err(message) => {
                // A background batch may have arrived while this request was
                // running; in that case playback continues without an error.
                let current = self.snapshot();
                if self.session.load(Ordering::Relaxed) != session || current.index != start.index {
                    return current;
                }
                if current.queue.len() > start.queue.len() {
                    return self.continue_wave(start, &current, next, reason, played_seconds);
                }
                return self.fail(start, message);
            }
        };
        let extended = self
            .append_wave_batch(session, station, &last_key, tracks)
            .unwrap_or_else(|| self.snapshot());
        if self.session.load(Ordering::Relaxed) != session
            || extended.index != start.index
            || extended.queue.len() <= start.queue.len()
        {
            return extended;
        }
        self.continue_wave(start, &extended, next, reason, played_seconds)
    }

    /// Fetches one rotor batch and stamps it with its marker and account likes.
    fn fetch_wave_batch(&self, station: &str, last_id: &str) -> Result<Vec<MediaTrack>, String> {
        let data = self
            .music
            .handle("wave", &json!({ "station": station, "queue": last_id }))
            .map_err(|error| error.message)?;
        let mut tracks: Vec<MediaTrack> = data
            .get("tracks")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        if tracks.is_empty() {
            return Err("the wave returned no tracks".to_string());
        }
        let batch_id = data
            .get("batchId")
            .and_then(Value::as_str)
            .map(str::to_string);
        // The batch comes straight from the radio service, which does not know
        // the account likes. Copy them so the player bar shows the right state.
        let liked = self.liked_ids();
        for track in &mut tracks {
            track.batch_id = batch_id.clone();
            if track.is_yandex() && !liked.is_empty() {
                track.liked = liked.iter().any(|id| id == &track.id);
            }
        }
        Ok(tracks)
    }

    /// Appends a fetched batch when the queue is still the one the station
    /// answered for. Returns `None` when the session, station or tail changed
    /// while the request was in flight.
    fn append_wave_batch(
        self: &Arc<Self>,
        session: u64,
        station: &str,
        last_key: &TrackKey,
        tracks: Vec<MediaTrack>,
    ) -> Option<MediaState> {
        let mut state = self.lock();
        if self.session.load(Ordering::Relaxed) != session
            || (if station == AUTO {
                !state.ready_for_mix()
            } else {
                state.station.as_deref() != Some(station)
            })
            || state.queue.last().map(MediaTrack::key).as_ref() != Some(last_key)
        {
            return None;
        }
        let previous_len = state.queue.len();
        if station == AUTO {
            state.mix_start = Some(previous_len);
        }
        state.queue.extend(tracks);
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        if station == MIX_STATION || station == AUTO {
            if let Some(mix) = self.mix() {
                mix.note_shown(&snapshot.queue[previous_len..]);
            }
        }
        self.publish(snapshot.clone());
        // The new batch may have produced a playable next track while the
        // current one is still playing.
        self.maybe_prefetch_stream();
        Some(snapshot)
    }

    /// Starts the background request when the known queue is running low.
    ///
    /// Yandex asks for the next batch at its very end. EWO MIX asks three
    /// tracks earlier: a batch has to search the external catalogues and
    /// confirm their links, which must not happen after the music stopped.
    fn maybe_prefetch(self: &Arc<Self>, state: &MediaState) {
        if state.ready_for_mix() && self.mix().is_some() {
            if let Some(last) = state.queue.last() {
                self.arm_prefetch(AUTO, last.key());
            }
            return;
        }
        let Some(station) = state.station.as_deref() else {
            return;
        };
        if station == MIX_STATION {
            if state.queue.len().saturating_sub(state.index + 1) > 3 {
                return;
            }
        } else if state.index + 1 != state.queue.len() {
            return;
        }
        let Some(last_key) = state.queue.last().map(MediaTrack::key) else {
            return;
        };
        self.arm_prefetch(station, last_key);
    }

    /// Fetches the next batch and appends it without touching playback.
    fn prefetch_next_batch(self: Arc<Self>, job: PrefetchJob) {
        let fetched = if job.station == AUTO {
            let state = self.snapshot();
            if self.session.load(Ordering::Relaxed) != job.session
                || !state.ready_for_mix()
                || state
                    .queue
                    .last()
                    .is_none_or(|t| !t.same_key(&job.last_key))
            {
                self.release_prefetch(&job);
                return;
            }
            self.auto_batch(&state, job.session)
        } else if job.station == MIX_STATION {
            let state = self.snapshot();
            if self.session.load(Ordering::Relaxed) != job.session
                || state.station.as_deref() != Some(MIX_STATION)
                || state
                    .queue
                    .last()
                    .is_none_or(|track| !track.same_key(&job.last_key))
            {
                self.release_prefetch(&job);
                return;
            }
            self.fetch_mix_batch(&state)
        } else {
            self.fetch_wave_batch(&job.station, job.last_key.track_id())
        };
        let tracks = match fetched {
            Ok(tracks) => tracks,
            Err(_) => {
                // A background failure is not fatal: the synchronous path
                // retries when the listener actually crosses the border.
                self.release_prefetch(&job);
                return;
            }
        };
        self.append_wave_batch(job.session, &job.station, &job.last_key, tracks);
        self.release_prefetch(&job);
    }

    /// Clears the in-flight slot only when it still belongs to `job`.
    fn release_prefetch(&self, job: &PrefetchJob) {
        let mut current = self
            .prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if current.as_ref() == Some(job) {
            *current = None;
            self.prefetch_finished.notify_all();
        }
    }

    /// Prepares the link of the next queue item in the background.
    ///
    /// The single slot makes the method idempotent: while one request is
    /// running, changing the queue only updates what the worker considers
    /// when it finishes. The worker never holds the media state lock during
    /// the network request; it only fills the shared stream cache. A failed
    /// preparation is not retried for the same candidate, so an offline
    /// machine does not spin on the next track.
    pub(crate) fn maybe_prefetch_stream(self: &Arc<Self>) {
        let (job, track) = {
            let state = self.lock();
            let Some(key) = next_stream_candidate(&state) else {
                return;
            };
            let index = state.index + 1;
            (
                StreamPrefetchJob {
                    session: self.session.load(Ordering::Relaxed),
                    key,
                    index,
                    original: self.original_mode(),
                },
                state.queue[index].clone(),
            )
        };
        {
            let mut slot = self
                .stream_prefetch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.is_some() {
                return;
            }
            *slot = Some(job.clone());
        }

        let media = self.clone();
        let worker_job = job.clone();
        let spawned = std::thread::Builder::new()
            .name("media-stream-prefetch".to_string())
            .spawn(move || {
                if let Ok((track, playback)) = media.resolve_row(&track, worker_job.session) {
                    if (worker_job.original || track.artist_row.is_some())
                        && worker_job.original == media.original_mode()
                    {
                        *media.prepared.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(PreparedRow {
                                job: worker_job.clone(),
                                track,
                                key: playback.key,
                                original: playback.original,
                                unverified: playback.unverified,
                            });
                    }
                }
                media.finish_stream_prefetch(worker_job);
            });
        if spawned.is_err() {
            let mut slot = self
                .stream_prefetch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.as_ref() == Some(&job) {
                *slot = None;
            }
        }
    }

    /// Releases the slot and re-evaluates the candidate that is current now.
    ///
    /// A worker that started for an older queue keeps its result in the cache
    /// but never touches playback state. If the queue changed while it was
    /// running, the actual next track is prepared here instead.
    fn finish_stream_prefetch(self: &Arc<Self>, job: StreamPrefetchJob) {
        {
            let mut slot = self
                .stream_prefetch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.as_ref() == Some(&job) {
                *slot = None;
            }
        }
        // Read the state after the slot is free: a play that ran while this
        // worker was finishing must get its own preparation.
        let still_current = {
            let state = self.lock();
            next_stream_candidate(&state).is_some_and(|key| {
                key == job.key
                    && state.index + 1 == job.index
                    && self.original_mode() == job.original
                    && self.session.load(Ordering::Relaxed) == job.session
            })
        };
        if !still_current {
            self.maybe_prefetch_stream();
        }
    }

    fn continue_wave(
        self: &Arc<Self>,
        start: &MediaState,
        current: &MediaState,
        offset: i32,
        reason: StepReason,
        played_seconds: Option<i64>,
    ) -> MediaState {
        if current.navigation.request != start.navigation.request {
            return current.clone();
        }
        let first = start.index + offset as usize;
        self.navigate(
            current,
            (first..current.queue.len()).collect(),
            1,
            reason,
            played_seconds,
            false,
        )
    }

    /// Scan at most one pass. Direct jumps address exactly one occurrence.
    #[allow(clippy::too_many_arguments)]
    fn navigate(
        self: &Arc<Self>,
        start: &MediaState,
        candidates: Vec<usize>,
        delta: i32,
        reason: StepReason,
        played_seconds: Option<i64>,
        extend: bool,
    ) -> MediaState {
        let session = self.session.load(Ordering::Relaxed);
        let mix = (start.station.as_deref() == Some(MIX_STATION))
            .then(|| self.mix())
            .flatten();
        let mut failure = None;
        let mut offline = std::collections::HashSet::new();
        for next in candidates {
            let Some(row) = start.queue.get(next) else {
                continue;
            };
            if offline.contains(row.source.as_str()) {
                continue;
            }
            if start.disliked_tracks.contains(&row.key())
                || mix.as_ref().is_some_and(|m| m.is_disliked(row))
            {
                continue;
            }
            {
                let mut state = self.lock();
                if state.navigation.request != start.navigation.request {
                    return state.clone();
                }
                state.navigation.pending = Some(next);
            }
            let (track, resolved) = match self.resolve_candidate(row, next, session) {
                Ok(pair)
                    if (mix.is_none() && start.mix_start.is_none_or(|i| next < i))
                        || !pair.1.stream.preview =>
                {
                    pair
                }
                Ok(_) => {
                    failure = Some(MIX_EMPTY.to_owned());
                    continue;
                }
                Err(error) => {
                    failure = Some(error.message);
                    // Bound retries per provider without hiding other sources in this pass.
                    if matches!(error.code, "network" | "timeout" | "rate_limit") {
                        offline.insert(row.source.as_str());
                    }
                    continue;
                }
            };
            let mut state = self.lock();
            if state.navigation.request != start.navigation.request
                || self.session.load(Ordering::Relaxed) != session
                || state
                    .queue
                    .get(next)
                    .is_none_or(|item| !item.same_key(&row.key()))
            {
                return state.clone();
            }
            if state.disliked_tracks.contains(&track.key()) {
                continue;
            }
            let entering_mix =
                state.station.is_none() && state.mix_start.is_some_and(|i| next >= i);
            if entering_mix {
                state.wave_seed = state.track.clone().filter(MediaTrack::can_seed_mix);
            } else if state.station.as_deref() == Some(MIX_STATION)
                && state.mix_start.is_some_and(|i| next < i)
            {
                state.station = None;
                state.wave_seed = None;
            }
            state.commit_position(next, delta < 0);
            if entering_mix {
                state.station = Some(MIX_STATION.into());
            }
            state.artist_origin = track.artist_row.as_ref().map(|row| row.origin());
            state.queue[next] = track.clone();
            state.batch_id = track.batch_id.clone().or_else(|| state.batch_id.clone());
            state.track = Some(track.clone());
            state.apply_stream(resolved);
            state.playing = true;
            state.error = None;
            state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
            state.playback_id = state.revision;
            state.stream_revision = state.stream_revision.wrapping_add(1);
            // Keep enough history for back navigation without growing every event forever.
            if state.station.is_some() && state.index > 200 {
                let remove = state.index - 200;
                state.queue.drain(..remove);
                state.navigation.history.retain_mut(|i| {
                    if *i < remove {
                        false
                    } else {
                        *i -= remove;
                        true
                    }
                });
                state.mix_start = state.mix_start.map(|i| i.saturating_sub(remove));
                state.index -= remove;
                let keys: std::collections::HashSet<_> =
                    state.queue.iter().map(MediaTrack::key).collect();
                state.disliked_tracks.retain(|key| keys.contains(key));
            }
            let snapshot = state.clone();
            drop(state);
            self.record_history(&track, snapshot.station.as_deref(), &snapshot.owner);
            if let Some(station) = snapshot.station.as_deref() {
                if let (Some(kind), Some(previous)) = (reason_kind(reason), start.track.as_ref()) {
                    self.report(
                        station,
                        kind,
                        Some(&previous.id),
                        previous.batch_id.as_deref().or(start.batch_id.as_deref()),
                        played_seconds,
                    );
                }
                self.report(
                    station,
                    "trackStarted",
                    Some(&track.id),
                    snapshot.batch_id.as_deref(),
                    None,
                );
            }
            self.publish(snapshot.clone());
            self.maybe_prefetch(&snapshot);
            self.maybe_prefetch_stream();
            return snapshot;
        }
        if self.lock().navigation.request != start.navigation.request {
            return self.snapshot();
        }
        if extend && delta > 0 && reason != StepReason::Unavailable {
            if start.ready_for_mix() && self.mix().is_some() {
                return self.step_past_wave(start, AUTO, reason, played_seconds);
            }
            if let Some(station) = start.station.as_deref() {
                return self.step_past_wave(start, station, reason, played_seconds);
            }
        }
        let mut state = self.lock();
        if state.navigation.request != start.navigation.request {
            return state.clone();
        }
        state.navigation.pending = None;
        if delta < 0 && failure.is_none() {
            return state.clone();
        }
        state.playing = false;
        state.error = failure;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    pub fn jump(self: &Arc<Self>, index: usize) -> MediaState {
        let start = {
            let mut state = self.lock();
            if index >= state.queue.len()
                || state.disliked_tracks.contains(&state.queue[index].key())
            {
                return state.clone();
            }
            state.navigation.cancel();
            state.navigation.pending = Some(index);
            state.clone()
        };
        self.navigate(&start, vec![index], 0, StepReason::User, None, false)
    }

    /// Drops every queue entry of `key` after its record was removed from a
    /// source library. The current link and position are kept when another
    /// track plays. If the removed recording is playing, the session stops:
    /// silently switching to a neighbour would be surprising after a delete.
    pub fn forget_track(self: &Arc<Self>, key: &TrackKey) -> MediaState {
        let mut state = self.lock();
        if state
            .track
            .as_ref()
            .is_some_and(|track| track.same_key(key))
        {
            drop(state);
            return self.stop();
        }
        let before = state.queue.len();
        let removed_before = state
            .queue
            .iter()
            .take(state.index)
            .filter(|item| item.same_key(key))
            .count();
        if let Some(start) = state.mix_start {
            state.mix_start = Some(
                state
                    .queue
                    .iter()
                    .take(start)
                    .filter(|t| !t.same_key(key))
                    .count(),
            );
        }
        state.queue.retain(|track| !track.same_key(key));
        if state.queue.len() == before {
            return state.clone();
        }
        state.index = state.index.saturating_sub(removed_before);
        state.navigation.reset();
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        self.maybe_prefetch_stream();
        snapshot
    }

    /// Appends a track to the existing queue without interrupting playback.
    ///
    /// The shell uses it for "add to queue". When there is no session the
    /// caller starts one instead; the player does not invent an owner here.
    pub fn append_to_queue(self: &Arc<Self>, track: MediaTrack) -> MediaState {
        let mut state = self.lock();
        if state.track.is_none() {
            return state.clone();
        }
        state.insert_manual(track);
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        self.maybe_prefetch_stream();
        snapshot
    }

    /// Only the exact clear operation can restore its host-side snapshot.
    pub fn restore_queue(self: &Arc<Self>, revision: u64) -> MediaState {
        let mut state = self.lock();
        if state.revision != revision
            || state
                .undo
                .as_ref()
                .is_none_or(|undo| undo.revision != revision)
        {
            return state.clone();
        }
        if let Some(undo) = state.undo.take() {
            state.mix_start = undo.mix_start;
            state.queue = undo.queue.clone();
            state.index = undo.index;
        }
        state.navigation.reset();
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        self.maybe_prefetch_stream();
        snapshot
    }

    /// Removes one queue item. Removing the playing track starts its neighbour.
    pub fn remove_at(self: &Arc<Self>, index: usize) -> MediaState {
        let mut state = self.lock();
        if index >= state.queue.len() {
            return state.clone();
        }
        let current_removed = index == state.index;
        state.queue.remove(index);
        state.mix_start = state
            .mix_start
            .map(|i| i - usize::from(index < i))
            .filter(|&i| i < state.queue.len());
        state.navigation.reset();
        let new_index = (state.index - usize::from(index < state.index))
            .min(state.queue.len().saturating_sub(1));
        state.index = new_index;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        if !current_removed {
            self.maybe_prefetch_stream();
            return snapshot;
        }
        if snapshot.queue.is_empty() {
            self.stop()
        } else {
            self.jump(new_index)
        }
    }

    /// Moves a queue item without interrupting playback.
    pub fn move_track(self: &Arc<Self>, from: usize, to: usize) -> MediaState {
        let mut state = self.lock();
        if from >= state.queue.len() || to >= state.queue.len() || from == to {
            return state.clone();
        }
        let item = state.queue.remove(from);
        state.queue.insert(to, item);
        if let Some(i) = state.mix_start {
            state.mix_start = Some(i.max(to + 1).min(state.queue.len()));
        }
        state.index = match state.index {
            i if i == from => to,
            i if from < i && i <= to => i - 1,
            i if to <= i && i < from => i + 1,
            i => i,
        };
        state.navigation.reset();
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        self.maybe_prefetch_stream();
        snapshot
    }

    /// Keep a single undo snapshot, including private row and radio metadata.
    pub fn clear_queue(&self) -> MediaState {
        let mut state = self.lock();
        let Some(track) = state.track.clone() else {
            return state.clone();
        };
        state.navigation.reset();
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let queue = std::mem::replace(&mut state.queue, vec![track]);
        state.undo = Some(Arc::new(ClearedQueue {
            mix_start: state.mix_start.take(),
            queue,
            index: state.index,
            revision: state.revision,
        }));
        state.index = 0;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    pub fn set_shuffle(self: &Arc<Self>, enabled: bool) -> MediaState {
        let mut state = self.lock();
        state.drop_continuation();
        state.navigation.reset();
        state.shuffle = enabled;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        self.maybe_prefetch_stream();
        snapshot
    }

    pub fn cycle_repeat(self: &Arc<Self>) -> MediaState {
        let mut state = self.lock();
        let next = match state.repeat.as_str() {
            "all" => "one",
            "one" => "off",
            _ => "all",
        };
        state.repeat = next.to_string();
        state.drop_continuation();
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        self.maybe_prefetch_stream();
        snapshot
    }

    fn fail(&self, start: &MediaState, message: String) -> MediaState {
        let mut state = self.lock();
        if state.navigation.request != start.navigation.request {
            return state.clone();
        }
        state.navigation.pending = None;
        state.error = Some(message);
        state.playing = false;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    /// Sends rotor feedback in the background: a slow station endpoint must not
    /// delay playback or a transport command.
    fn report(
        &self,
        station: &str,
        kind: &str,
        track_id: Option<&str>,
        batch_id: Option<&str>,
        played_seconds: Option<i64>,
    ) {
        if station == MIX_STATION {
            return;
        }
        let music = self.music.clone();
        let station = station.to_string();
        let kind = kind.to_string();
        let track_id = track_id.map(str::to_string);
        let batch_id = batch_id.map(str::to_string);
        std::thread::spawn(move || {
            let _ = music.wave_feedback(
                &station,
                &kind,
                track_id.as_deref(),
                batch_id.as_deref(),
                played_seconds,
            );
        });
    }

    /// Reports a dislike, falling back to a skip when the station rejects the
    /// dislike event.
    fn report_dislike(&self, station: &str, track_id: &str, batch_id: Option<&str>) {
        let music = self.music.clone();
        let station = station.to_string();
        let track_id = track_id.to_string();
        let batch_id = batch_id.map(str::to_string);
        std::thread::spawn(move || {
            let disliked = music.wave_feedback(
                &station,
                "dislike",
                Some(&track_id),
                batch_id.as_deref(),
                None,
            );
            if disliked.is_err() {
                let _ = music.wave_feedback(
                    &station,
                    "skip",
                    Some(&track_id),
                    batch_id.as_deref(),
                    None,
                );
            }
        });
    }

    fn publish(&self, state: MediaState) {
        self.publish_to(&state.owner, &state);
    }

    fn publish_to(&self, owner: &str, state: &MediaState) {
        let event = if owner.is_empty() {
            HubEvent::new("media", "state", json!(state))
        } else {
            HubEvent::module("media", owner, "state", json!(state))
        };
        self.events.publish(event);
    }
}

fn reason_kind(reason: StepReason) -> Option<&'static str> {
    match reason {
        StepReason::User => Some("skip"),
        StepReason::Finished => Some("trackFinished"),
        StepReason::Silent | StepReason::Unavailable => None,
    }
}

/// Returns the identity of the track that will follow the current one, unless
/// the next choice cannot be known in advance.
fn next_stream_candidate(state: &MediaState) -> Option<TrackKey> {
    if !state.playing || state.repeat == "one" {
        return None;
    }
    // Shuffle picks a random position, so index + 1 is not the actual next
    // track. Radio sessions ignore the shuffle flag and always advance in
    // queue order.
    if state.shuffle && state.station.is_none() && state.mix_start.is_none() {
        return None;
    }
    let current = state.track.as_ref()?;
    let current_key = current.key();
    let at_index = state.queue.get(state.index)?;
    if !at_index.same_key(&current_key) {
        return None;
    }
    let next = state.queue.get(state.index + 1)?;
    if next.same_key(&current_key) {
        return None;
    }
    Some(next.key())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::services::stream_cache::{PreparedStream, StreamCache};
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::sync::mpsc;
    use std::sync::Condvar;
    use std::thread;

    fn service(name: &str) -> Arc<MediaService> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-media-{name}-{stamp}"));
        let music = Arc::new(
            MusicService::new(dir.join("secrets").join("yandex-music.bin")).expect("music"),
        );
        Arc::new(MediaService::new(
            EventBus::new(),
            music,
            dir.join("media-history.json"),
        ))
    }

    /// Deterministic resolver used by the refresh tests.
    type FakeAnswers = HashMap<(String, String), VecDeque<Result<PreparedStream, ServiceError>>>;

    struct FakeResolver {
        calls: Mutex<Vec<(String, String, bool)>>,
        answers: Mutex<FakeAnswers>,
    }

    impl FakeResolver {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answers: Mutex::new(HashMap::new()),
            }
        }

        fn answer(&self, track_id: &str, result: Result<PreparedStream, ServiceError>) {
            self.answer_for("yandex", track_id, result);
        }

        fn answer_for(
            &self,
            source: &str,
            track_id: &str,
            result: Result<PreparedStream, ServiceError>,
        ) {
            self.answers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry((source.to_string(), track_id.to_string()))
                .or_default()
                .push_back(result);
        }
    }

    impl StreamResolver for FakeResolver {
        fn resolve_stream(
            &self,
            key: &TrackKey,
            force: bool,
        ) -> Result<PreparedStream, ServiceError> {
            let source = key.source();
            let track_id = key.track_id();
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((source.to_string(), track_id.to_string(), force));
            if let Some(answer) = self
                .answers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get_mut(&(source.to_string(), track_id.to_string()))
                .and_then(VecDeque::pop_front)
            {
                return answer;
            }
            Ok(PreparedStream {
                url: format!("https://cdn.test/{source}/{track_id}"),
                preview: false,
            })
        }
    }

    fn service_with_resolver(name: &str, resolver: Arc<dyn StreamResolver>) -> Arc<MediaService> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-media-{name}-{stamp}"));
        let music = Arc::new(
            MusicService::new(dir.join("secrets").join("yandex-music.bin")).expect("music"),
        );
        Arc::new(MediaService::with_streams(
            EventBus::new(),
            music,
            Arc::new(LikeStore::memory()),
            resolver,
            dir.join("media-history.json"),
        ))
    }

    fn track(id: &str) -> MediaTrack {
        MediaTrack {
            id: id.to_string(),
            title: id.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn prepared_mix_crosses_boundary_on_ended_or_next_and_preserves_back() {
        for reason in [StepReason::Finished, StepReason::User] {
            let media = service_with_resolver("auto-mix", Arc::new(FakeResolver::new()));
            media.set_auto_mix(true);
            let song = track("single");
            let current = media.play(
                "ewo.collection",
                song.clone(),
                vec![song.clone()],
                0,
                None,
                None,
            );
            let session = media.session.load(Ordering::Relaxed);
            let batch = (1..=6).map(|id| track(&id.to_string())).collect();
            let prepared = media
                .append_wave_batch(session, AUTO, &song.key(), batch)
                .expect("prepared");
            assert_eq!(prepared.playback_id, current.playback_id);
            assert_eq!(prepared.mix_start, Some(1));
            let next = media.step_for(1, reason, None, Some(current.playback_id));
            assert_eq!(next.station.as_deref(), Some(MIX_STATION));
            assert_eq!(next.index, 1);
            assert!(next.playing);
            let back = media.step(-1, StepReason::User, None);
            assert_eq!(back.index, 0);
            assert!(back.station.is_none());
            assert_eq!(back.track.expect("played").id, "single");
            media.stop();
            assert!(media
                .append_wave_batch(session, AUTO, &song.key(), vec![track("stale")])
                .is_none());
        }
    }

    #[test]
    fn original_mode_keeps_the_full_source_when_replacements_fail() {
        let dir = std::env::temp_dir().join(format!(
            "ewo-edition-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        let config = Arc::new(crate::core::config::ConfigStore::load(&dir).expect("config"));
        let music =
            Arc::new(MusicService::with_config(dir.join("token"), config.clone()).expect("music"));
        let resolver = Arc::new(FakeResolver::new());
        let media = Arc::new(MediaService::with_streams(
            EventBus::new(),
            music,
            Arc::new(LikeStore::memory()),
            resolver.clone(),
            dir.join("history.json"),
        ));
        let mut track = track("22"); // No artist credit, so no confident external match.
        track.version = Some("Clean".into());
        assert!(media.resolve_playback(&track, false).is_ok());
        config
            .set_music_edition(ewo_music_core::TrackSearchEdition::Uncensored)
            .expect("enable mode");
        let (_, playback) = media
            .resolve_row(&track, 0)
            .expect("full original source is the fallback");
        assert_eq!(playback.key, track.key());
        assert!(!playback.original);
        assert!(!playback.stream.preview);
        assert_eq!(resolver.calls.lock().expect("calls").len(), 2);
        let reopened = crate::core::config::ConfigStore::load(&dir).expect("reopen");
        assert_eq!(
            reopened.music_edition(),
            ewo_music_core::TrackSearchEdition::Uncensored
        );
    }

    #[test]
    fn mix_dislike_keeps_the_row_and_undo_returns_to_the_same_source() {
        let media = service_with_resolver("mix-dislike", Arc::new(FakeResolver::new()));
        let root = media.history_path.parent().expect("test directory");
        std::fs::create_dir_all(root).expect("create test directory");
        media.attach_mix(Arc::new(
            MixService::open(root.to_path_buf(), media.music.clone(), media.likes.clone())
                .expect("mix"),
        ));
        let mut first = track("shared");
        first.source = "hitmoz".into();
        let second = track("shared");
        let queue = vec![
            first.clone(),
            second.clone(),
            track("3"),
            track("4"),
            track("5"),
            track("6"),
        ];
        media.play(
            "yandex.music",
            first.clone(),
            queue,
            0,
            Some(MIX_STATION.into()),
            None,
        );

        let rejected = media.feedback("dislike", Some(12));
        assert_eq!(
            rejected.track.as_ref().map(MediaTrack::key),
            Some(second.key())
        );
        assert_eq!(
            rejected.last_dislike.as_ref().map(MediaTrack::key),
            Some(first.key())
        );
        assert_eq!(rejected.queue[0].key(), first.key());
        let upcoming = media.dislike_key(&rejected.queue[2].key(), None);
        assert_eq!(upcoming.index, rejected.index);
        assert_eq!(upcoming.queue.len(), rejected.queue.len());
        assert_eq!(media.jump(2).index, rejected.index);
        assert_eq!(
            media.jump(0).track.as_ref().map(MediaTrack::key),
            Some(second.key())
        );

        let restored = media.undo_dislike_key(Some(&first.key()));
        assert_eq!(
            restored.track.as_ref().map(MediaTrack::key),
            Some(first.key())
        );
        assert_eq!(
            restored.last_dislike.as_ref().map(MediaTrack::key),
            Some(rejected.queue[2].key())
        );
        assert_eq!(restored.queue.len(), rejected.queue.len());
    }

    #[test]
    fn adding_to_the_queue_keeps_the_current_track_and_its_link() {
        let resolver = Arc::new(FakeResolver::new());
        let media = service_with_resolver("append-queue", resolver);
        let first = track("first");
        let before = media.play("test.owner", first.clone(), vec![first], 0, None, None);

        let after = media.append_to_queue(track("second"));
        assert_eq!(
            after.track.as_ref().map(|item| item.id.as_str()),
            Some("first")
        );
        assert_eq!(after.index, before.index);
        assert_eq!(after.url, before.url);
        assert_eq!(after.queue.len(), 2);
        assert_eq!(after.queue[1].id, "second");

        let empty = service_with_resolver("append-empty", Arc::new(FakeResolver::new()));
        let unchanged = empty.append_to_queue(track("ignored"));
        assert!(unchanged.track.is_none());
        assert!(unchanged.queue.is_empty());
    }

    #[test]
    fn forgetting_a_local_queue_entry_keeps_the_other_source_and_the_link() {
        let media = service("forget-local-queue");
        let mut local = track("shared");
        local.source = "local".to_string();
        current_track(&media, &["first", "shared", "shared"]);
        {
            let mut state = media.lock();
            state.queue[1] = local.clone();
        }

        let after = media.forget_track(&local.key());

        assert_eq!(after.queue.len(), 2);
        assert_eq!(after.queue[1].source, "yandex");
        assert_eq!(after.queue[1].id, "shared");
        assert_eq!(
            after.track.as_ref().map(|item| item.id.as_str()),
            Some("first")
        );
        assert_eq!(after.index, 0);
        assert_eq!(after.url.as_deref(), Some("https://cdn.test/original"));
        assert!(after.playing);
    }

    #[test]
    fn forgetting_the_playing_local_track_stops_the_session() {
        let media = service("forget-local-current");
        let mut local = track("local-one");
        local.source = "local".to_string();
        current_track(&media, &["local-one", "other"]);
        {
            let mut state = media.lock();
            state.track = Some(local.clone());
            state.queue[0] = local.clone();
            state.index = 0;
        }

        let after = media.forget_track(&local.key());

        assert!(after.track.is_none());
        assert!(after.queue.is_empty());
        assert!(!after.playing);
        assert!(after.url.is_none());
    }

    fn current_track(media: &MediaService, ids: &[&str]) {
        let mut state = media.lock();
        state.track = Some(track(ids[0]));
        state.queue = ids.iter().map(|id| track(id)).collect();
        state.index = 0;
        state.url = Some("https://cdn.test/original".to_string());
        state.playing = true;
        state.revision = 1;
        state.stream_revision = 1;
        media.revision.store(1, Ordering::Relaxed);
    }

    fn wave_state(media: &MediaService, ids: &[&str]) {
        let mut state = media.lock();
        state.station = Some("user:onyourwave".to_string());
        state.queue = ids.iter().map(|id| track(id)).collect();
        state.index = 0;
        state.track = state.queue.first().cloned();
        state.batch_id = Some("batch-1".to_string());
    }

    #[test]
    fn old_tracks_without_a_source_are_read_as_yandex() {
        let old = json!({
            "id": "1",
            "title": "Hysteria",
            "artists": ["Muse"],
            "artistIds": ["10"],
        });
        let track: MediaTrack = serde_json::from_value(old).expect("old track");
        assert_eq!(track.source, "yandex");

        let restored = serde_json::to_value(&track).expect("serialize");
        assert_eq!(
            restored.get("source").and_then(Value::as_str),
            Some("yandex")
        );
    }

    #[test]
    fn a_source_survives_a_round_trip() {
        let new = json!({
            "id": "2",
            "source": "local",
            "title": "Demo",
            "artists": [],
            "artistIds": [],
        });
        let track: MediaTrack = serde_json::from_value(new).expect("new track");
        assert_eq!(track.source, "local");
        let restored = serde_json::to_value(&track).expect("serialize");
        assert_eq!(
            restored.get("source").and_then(Value::as_str),
            Some("local")
        );

        let default = MediaTrack::default();
        assert_eq!(default.source, "yandex");
    }

    #[test]
    fn old_history_entries_without_a_source_are_read() {
        let old = json!([{
            "playedAt": 1_700_000_000_000_i64,
            "track": {
                "id": "1",
                "title": "Hysteria",
                "artists": ["Muse"],
                "artistIds": ["10"]
            },
            "owner": "yandex.music"
        }]);
        let entries: Vec<HistoryEntry> = serde_json::from_value(old).expect("old history");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].track.source, "yandex");
    }

    #[test]
    fn history_keeps_the_same_identifier_from_two_sources() {
        let media = service("history-sources");
        let mut local = track("42");
        local.source = "local".to_string();

        media.record_history(&track("42"), None, "module");
        // The Yandex history entry must not swallow a local track that happens
        // to use the same identifier.
        media.record_history(&local, None, "module");

        let page = media
            .history_page("module", &json!({ "limit": 10 }))
            .expect("history page");
        assert_eq!(page.get("total").and_then(Value::as_u64), Some(2));
        let sources: Vec<&str> = page
            .get("items")
            .and_then(Value::as_array)
            .expect("items")
            .iter()
            .filter_map(|entry| entry.pointer("/track/source").and_then(Value::as_str))
            .collect();
        assert_eq!(sources, ["local", "yandex"]);
    }

    #[test]
    fn a_like_of_one_source_does_not_mark_the_same_id_in_another_source() {
        let media = service("likes-sources");
        let mut local = track("42");
        local.source = "local".to_string();
        {
            let mut state = media.lock();
            state.track = Some(track("42"));
            state.queue = vec![track("42"), local];
            state.index = 0;
        }

        let state = media.set_liked(&TrackKey::new("local", "42"), true);
        assert!(!state.track.as_ref().expect("current").liked);
        assert!(!state.queue[0].liked);
        assert!(state.queue[1].liked);
    }

    #[test]
    fn a_locally_liked_track_stays_liked_after_a_new_play() {
        let media = service_with_resolver("likes-seed", Arc::new(FakeResolver::new()));
        let mut local = track("42");
        local.source = "local".to_string();

        let first = media.play("module", local.clone(), vec![local.clone()], 0, None, None);
        assert!(!first.track.as_ref().expect("current").liked);
        let liked = media.toggle_like();
        assert!(liked.track.as_ref().expect("current").liked);
        assert_eq!(liked.playback_id, first.playback_id);
        assert_eq!(liked.stream_revision, first.stream_revision);
        assert_eq!(liked.url, first.url);
        assert_eq!(liked.playback_key, first.playback_key);

        // A new explicit play must read the like store again, so the player
        // never loses a local like between sessions.
        let second = media.play("module", local.clone(), vec![local], 0, None, None);
        assert!(second.track.as_ref().expect("current").liked);
    }

    #[test]
    fn pinned_collection_stream_has_priority_and_does_not_fall_back() {
        let resolver = Arc::new(FakeResolver::new());
        let media = service_with_resolver("pinned-source", resolver.clone());
        let mut row = track("other");
        row.source = "hitmoz".into();
        let pinned = TrackKey::new(YANDEX_SOURCE, "42");
        row.saved_recording = Some(super::super::likes::SavedRecording {
            key: pinned.clone(),
            version: None,
        });
        let (_, selected) = media.resolve_row(&row, 0).expect("pinned stream");
        assert_eq!(selected.key, pinned);
        resolver.answer(
            "42",
            Ok(PreparedStream {
                url: "https://cdn.test/preview".into(),
                preview: true,
            }),
        );
        let error = media
            .resolve_row(&row, 0)
            .expect_err("preview cannot replace the saved stream");
        assert_eq!(error.message, "saved_recording_unavailable");
        assert_eq!(resolver.calls.lock().expect("calls").len(), 2);
    }

    #[test]
    fn editing_local_metadata_updates_the_player_without_re_resolving_the_stream() {
        let media = service_with_resolver("metadata-sync", Arc::new(FakeResolver::new()));
        let mut local = track("42");
        local.source = "local".to_string();
        local.title = "Old title".to_string();
        local.artists = vec!["Old artist".to_string()];
        let played = media.play(
            "module",
            local.clone(),
            vec![track("7"), local.clone()],
            1,
            None,
            None,
        );
        let url = played.url.clone();

        let mut updated = local;
        updated.title = "New title".to_string();
        updated.artists = vec!["New artist".to_string()];
        updated.album = Some("Album".to_string());
        updated.cover_url = Some("asset://cover".to_string());

        let state = media
            .update_track_metadata(&updated)
            .expect("the open session is published");
        let current = state.track.as_ref().expect("current track");
        assert_eq!(current.title, "New title");
        assert_eq!(current.artists, ["New artist"]);
        assert_eq!(current.album.as_deref(), Some("Album"));
        assert_eq!(state.queue[1].title, "New title");
        assert_eq!(state.queue[0].title, "7");
        assert_eq!(state.url, url);

        // A Yandex track with the same identifier must not inherit the edit.
        let mut yandex = track("42");
        yandex.title = "Yandex title".to_string();
        assert!(media.update_track_metadata(&yandex).is_none());
    }

    #[test]
    fn restore_keeps_tracks_of_more_than_one_source() {
        let media = service("restore-sources");
        let mut local = track("42");
        local.source = "local".to_string();
        {
            let mut state = media.lock();
            state.track = Some(local.clone());
            state.queue = vec![track("42"), local];
            state.index = 1;
        }
        let cleared = media.clear_queue();
        let restored = media.restore_queue(cleared.revision);
        assert_eq!(restored.queue.len(), 2);
        assert_eq!(restored.queue[0].source, "yandex");
        assert_eq!(restored.queue[1].source, "local");
        assert_eq!(restored.index, 1);
        assert_eq!(
            restored.track.as_ref().map(|item| item.source.as_str()),
            Some("local")
        );
    }

    #[test]
    fn moving_a_queue_item_keeps_the_source_aware_current_index() {
        let resolver = Arc::new(FakeResolver::new());
        let media = service_with_resolver("queue-sources", resolver);
        let mut local = track("42");
        local.source = "local".to_string();
        let queue = vec![track("42"), local.clone(), track("7")];

        let played = media.play("module", local, queue, 1, None, None);
        assert_eq!(
            played.track.as_ref().map(|item| item.source.as_str()),
            Some("local")
        );

        // Moving the tail item to the front must keep the current local track
        // at index 2, not jump to the Yandex track with the same identifier.
        let moved = media.move_track(2, 0);
        assert_eq!(moved.index, 2);
        assert_eq!(
            moved.track.as_ref().map(|item| item.source.as_str()),
            Some("local")
        );
        assert_eq!(moved.queue[1].source, "yandex");
        assert_eq!(moved.queue[2].source, "local");
    }

    #[test]
    fn manual_steps_move_through_external_tracks_even_when_repeating_one() {
        let media = service_with_resolver("external-album-steps", Arc::new(FakeResolver::new()));
        let mut first = track("1");
        first.source = HITMOZ_SOURCE.to_owned();
        let mut second = track("2");
        second.source = DRIVEMUSIC_SOURCE.to_owned();
        media.play(
            "ewo.collection",
            first.clone(),
            vec![first, second],
            0,
            None,
            None,
        );
        media.cycle_repeat();
        media.cycle_repeat();
        assert_eq!(media.snapshot().repeat, "one");
        assert_eq!(media.step(1, StepReason::Finished, None).index, 0);
        assert_eq!(media.step(1, StepReason::User, None).index, 1);
        assert_eq!(media.step(-1, StepReason::User, None).index, 0);
    }

    #[test]
    fn finishing_an_album_with_repeat_off_does_not_start_it_again() {
        let media = service_with_resolver("album-finish", Arc::new(FakeResolver::new()));
        let last = track("last");
        media.play(
            "ewo.collection",
            last.clone(),
            vec![track("first"), last],
            1,
            None,
            None,
        );
        let state = media.step(1, StepReason::Finished, None);
        assert!(!state.playing);
        assert_eq!(state.track.as_ref().map(|t| t.id.as_str()), Some("last"));
        assert_eq!(state.queue.len(), 2);
        assert_eq!(state.index, 1);
        assert!(state.url.is_some());
    }

    #[test]
    fn autoplays_ten_transitions_then_keeps_the_last_position() {
        let media = service_with_resolver("autoplay", Arc::new(FakeResolver::new()));
        let rows: Vec<_> = (0..11).map(|i| track(&i.to_string())).collect();
        media.play("test", rows[0].clone(), rows, 0, None, None);
        for index in 1..11 {
            let state = media.step(1, StepReason::Finished, Some(120));
            assert_eq!(state.index, index);
            assert!(state.playing);
        }
        let end = media.step(1, StepReason::Finished, Some(120));
        assert_eq!(end.index, 10);
        assert!(!end.playing);
        assert_eq!(end.queue.len(), 11);
        media.cycle_repeat();
        media.set_playing(true);
        assert_eq!(media.step(1, StepReason::Finished, None).index, 0);
    }

    #[test]
    fn unavailable_rows_are_skipped_in_each_direction() {
        let media = service_with_resolver("skip", Arc::new(FakeResolver::new()));
        let mut rows: Vec<_> = (0..7).map(|i| track(&i.to_string())).collect();
        for row in &mut rows[1..6] {
            row.available = false;
        }
        media.play("test", rows[0].clone(), rows, 0, None, None);
        assert_eq!(media.step(1, StepReason::Finished, None).index, 6);
        assert_eq!(media.step(-1, StepReason::User, None).index, 0);
        let cleared = media.clear_queue();
        media.play("test", track("0"), vec![track("0")], 0, None, None);
        assert_eq!(media.restore_queue(cleared.revision).queue.len(), 1);
        let end = media.step(1, StepReason::Finished, None);
        assert!(!end.playing && end.track.is_some() && end.url.is_some());
    }

    #[test]
    fn a_failed_catalogue_does_not_hide_the_next_source() {
        let resolver = Arc::new(FakeResolver::new());
        resolver.answer("offline", Err(ServiceError::new("network", "offline")));
        let media = service_with_resolver("outage", resolver);
        let mut fallback = track("other");
        fallback.source = HITMOZ_SOURCE.into();
        let rows = vec![
            track("start"),
            track("offline"),
            track("same-service"),
            fallback,
        ];
        // With repeat-one, manual next still scans and prefetch cannot consume the fake failure.
        media.cycle_repeat();
        media.cycle_repeat();
        media.play("test", rows[0].clone(), rows, 0, None, None);
        let next = media.step(1, StepReason::User, None);
        assert_eq!(next.index, 3);
        assert!(next.playing);
    }

    #[test]
    fn stale_element_events_and_broken_audio_cannot_loop_or_skip_a_new_play() {
        let media = service_with_resolver("stale-element", Arc::new(FakeResolver::new()));
        let rows = vec![track("same"), track("same"), track("last")];
        let first = media.play("test", rows[0].clone(), rows, 0, None, None);
        let second = media.step(1, StepReason::User, None);
        for reason in [StepReason::Finished, StepReason::Unavailable] {
            let stale = media.step_for(1, reason, None, Some(first.playback_id));
            assert_eq!(stale.playback_id, second.playback_id);
        }
        media.cycle_repeat();
        media.cycle_repeat();
        let last = media.step_for(1, StepReason::Unavailable, None, Some(second.playback_id));
        assert_eq!(last.index, 2);
        let end = media.step_for(1, StepReason::Unavailable, None, Some(last.playback_id));
        assert!(!end.playing);
        assert_eq!(end.index, 2);
        assert_eq!(end.queue.len(), 3);
    }

    #[test]
    fn duplicate_occurrences_and_shuffle_have_distinct_positions() {
        let media = service_with_resolver("duplicates", Arc::new(FakeResolver::new()));
        let first = media.play(
            "test",
            track("a"),
            vec![track("a"), track("a"), track("b"), track("c")],
            1,
            None,
            None,
        );
        let moved = media.move_track(3, 0);
        assert_eq!(moved.index, 2);
        let removed = media.remove_at(0);
        assert_eq!(removed.index, 1);
        assert_eq!(removed.playback_id, first.playback_id);
        let next = media.jump(0);
        assert_ne!(next.playback_id, first.playback_id);
        media.set_shuffle(true);
        let heard = media.step(1, StepReason::User, None);
        media.step(1, StepReason::User, None);
        assert_eq!(media.step(-1, StepReason::User, None).index, heard.index);
        assert_eq!(media.step(-1, StepReason::User, None).index, 0);
    }

    #[test]
    fn a_late_skip_cannot_override_the_next_click() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "b");
        let media = service_with_resolver("slow-step", resolver);
        media.cycle_repeat();
        media.cycle_repeat();
        media.play(
            "test",
            track("a"),
            vec![track("a"), track("b"), track("c")],
            0,
            None,
            None,
        );
        let slow = media.clone();
        let pending = thread::spawn(move || slow.step(1, StepReason::User, None));
        gate.wait_entered();
        let latest = media.step(1, StepReason::User, None);
        gate.release();
        assert_eq!(latest.index, 2);
        assert_eq!(
            pending.join().expect("skip").playback_id,
            latest.playback_id
        );
    }

    #[test]
    fn history_pages_keep_order_and_have_no_duplicates() {
        let media = service("history-pages");
        for id in ["a", "b", "c"] {
            media.record_history(&track(id), None, "module");
        }

        let first = media
            .history_page("module", &json!({ "limit": 2 }))
            .expect("first page");
        let ids: Vec<&str> = first
            .get("items")
            .and_then(Value::as_array)
            .expect("items")
            .iter()
            .filter_map(|entry| entry.pointer("/track/id").and_then(Value::as_str))
            .collect();
        assert_eq!(ids, ["c", "b"]);
        assert_eq!(first.get("total").and_then(Value::as_u64), Some(3));
        let cursor = first
            .get("nextCursor")
            .and_then(Value::as_str)
            .expect("next cursor")
            .to_string();

        let second = media
            .history_page("module", &json!({ "cursor": cursor, "limit": 2 }))
            .expect("second page");
        let ids: Vec<&str> = second
            .get("items")
            .and_then(Value::as_array)
            .expect("items")
            .iter()
            .filter_map(|entry| entry.pointer("/track/id").and_then(Value::as_str))
            .collect();
        assert_eq!(ids, ["a"]);
        assert!(second.get("nextCursor").is_none_or(Value::is_null));
    }

    #[test]
    fn an_empty_history_has_no_cursor() {
        let media = service("history-empty");
        let page = media
            .history_page("module", &json!({}))
            .expect("empty page");
        assert!(page
            .get("items")
            .and_then(Value::as_array)
            .unwrap()
            .is_empty());
        assert_eq!(page.get("total").and_then(Value::as_u64), Some(0));
        assert!(page.get("nextCursor").is_none_or(Value::is_null));
    }

    #[test]
    fn history_pages_reject_invalid_limits_and_cursors() {
        let media = service("history-invalid");
        let error = media
            .history_page("module", &json!({ "limit": 101 }))
            .expect_err("limit is out of range");
        assert_eq!(error.code, "input");

        media.record_history(&track("a"), None, "module");
        media.record_history(&track("b"), None, "module");
        let page = media
            .history_page("module", &json!({ "limit": 1 }))
            .expect("first page");
        let cursor = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .expect("next cursor");
        let tampered = format!("{cursor}0");
        let error = media
            .history_page("module", &json!({ "cursor": tampered, "limit": 1 }))
            .expect_err("tampered cursor");
        assert_eq!(error.code, "input");
    }

    #[test]
    fn batch_marker_never_leaves_the_host() {
        let item = MediaTrack {
            batch_id: Some("secret-batch".to_string()),
            ..track("one")
        };
        let value = serde_json::to_value(&item).expect("serialize");
        assert!(value.get("batchId").is_none());
        let restored: MediaTrack = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored.batch_id, None);
    }

    #[test]
    fn wave_batch_is_appended_without_losing_history() {
        let media = service("append");
        wave_state(&media, &["a", "b"]);
        let mut next = vec![track("c"), track("d")];
        next[0].batch_id = Some("batch-2".to_string());
        next[1].batch_id = Some("batch-2".to_string());
        let session = media.session.load(Ordering::Relaxed);
        let snapshot = media
            .append_wave_batch(
                session,
                "user:onyourwave",
                &TrackKey::new("yandex", "b"),
                next,
            )
            .expect("append");
        let ids: Vec<&str> = snapshot.queue.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c", "d"]);
        assert_eq!(snapshot.index, 0);
        assert_eq!(snapshot.revision, 1);
    }

    #[test]
    fn stale_wave_batch_is_discarded() {
        let media = service("stale");
        wave_state(&media, &["a", "b"]);
        let session = media.session.load(Ordering::Relaxed);
        assert!(media
            .append_wave_batch(
                session + 1,
                "user:onyourwave",
                &TrackKey::new("yandex", "b"),
                vec![track("c")]
            )
            .is_none());
        assert!(media
            .append_wave_batch(
                session,
                "user:other",
                &TrackKey::new("yandex", "b"),
                vec![track("c")]
            )
            .is_none());
        assert!(media
            .append_wave_batch(
                session,
                "user:onyourwave",
                &TrackKey::new("yandex", "a"),
                vec![track("c")]
            )
            .is_none());
        assert_eq!(media.snapshot().queue.len(), 2);
    }

    #[test]
    fn new_session_drops_a_pending_prefetch() {
        let media = service("session");
        let job = PrefetchJob {
            session: media.session.load(Ordering::Relaxed),
            station: "user:onyourwave".to_string(),
            last_key: TrackKey::new("yandex", "a"),
        };
        *media
            .prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(job);
        media.begin_session();
        assert!(media
            .prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_none());
        assert_eq!(media.session.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn refresh_uses_the_actual_audio_key_without_replacing_the_catalogue_row() {
        let media = service_with_resolver("pinned-source", Arc::new(FakeResolver::new()));
        current_track(&media, &["row", "next"]);
        {
            let mut state = media.lock();
            state.playback_key = Some(TrackKey::new(HITMOZ_SOURCE, "audio"));
            state.playback_original = true;
            state.playback_edition_unverified = true;
        }
        let state = media.refresh_current_stream(None, "row").expect("refresh");
        assert_eq!(state.url.as_deref(), Some("https://cdn.test/hitmoz/audio"));
        assert_eq!(state.queue[0].id, "row");
        assert!(state.playback_edition_unverified);
        assert_eq!(state.playback_source.as_deref(), Some(HITMOZ_SOURCE));
    }

    #[test]
    fn refresh_updates_only_the_stream() {
        let resolver = Arc::new(FakeResolver::new());
        resolver.answer(
            "a",
            Ok(PreparedStream {
                url: "https://cdn.test/fresh".to_string(),
                preview: false,
            }),
        );
        let media = service_with_resolver("refresh", resolver.clone());
        current_track(&media, &["a", "b"]);

        let refreshed = media.refresh_current_stream(None, "a").expect("refresh");
        assert_eq!(refreshed.url.as_deref(), Some("https://cdn.test/fresh"));
        assert_eq!(refreshed.queue.len(), 2);
        assert_eq!(refreshed.index, 0);
        assert!(refreshed.playing);
        assert_eq!(refreshed.stream_revision, 2);
        assert_eq!(refreshed.revision, 2);
        assert_eq!(
            resolver
                .calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_slice(),
            &[("yandex".to_string(), "a".to_string(), true)]
        );
    }

    #[test]
    fn refresh_rejects_a_track_that_is_not_current() {
        let resolver = Arc::new(FakeResolver::new());
        let media = service_with_resolver("refresh-stale", resolver.clone());
        current_track(&media, &["a", "b"]);

        let error = media
            .refresh_current_stream(None, "b")
            .expect_err("another track is current");
        assert_eq!(error.code, "stale");
        assert!(resolver
            .calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty());
        assert_eq!(
            media.snapshot().url.as_deref(),
            Some("https://cdn.test/original")
        );
    }

    #[test]
    fn refresh_rejects_a_track_from_another_source_with_the_same_id() {
        let resolver = Arc::new(FakeResolver::new());
        let media = service_with_resolver("refresh-source", resolver.clone());
        current_track(&media, &["a", "b"]);

        let error = media
            .refresh_current_stream(Some("local"), "a")
            .expect_err("the current track is Yandex");
        assert_eq!(error.code, "stale");
        assert!(resolver
            .calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty());
    }

    #[test]
    fn a_failed_refresh_keeps_the_queue_and_the_old_link() {
        let resolver = Arc::new(FakeResolver::new());
        resolver.answer("a", Err(ServiceError::new("network", "offline")));
        let media = service_with_resolver("refresh-error", resolver);
        current_track(&media, &["a", "b"]);

        let error = media
            .refresh_current_stream(None, "a")
            .expect_err("the resolver is offline");
        assert_eq!(error.code, "network");
        let state = media.snapshot();
        assert_eq!(state.url.as_deref(), Some("https://cdn.test/original"));
        assert_eq!(state.queue.len(), 2);
        assert_eq!(state.index, 0);
        assert_eq!(state.stream_revision, 1);
    }

    struct BlockingResolver {
        blocked: String,
        started: Mutex<Option<mpsc::Sender<()>>>,
        release: Arc<(Mutex<bool>, Condvar)>,
    }

    impl StreamResolver for BlockingResolver {
        fn resolve_stream(
            &self,
            key: &TrackKey,
            _force: bool,
        ) -> Result<PreparedStream, ServiceError> {
            let track_id = key.track_id();
            if track_id == self.blocked {
                if let Some(started) = self
                    .started
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
                {
                    let _ = started.send(());
                }
                let (lock, wake) = &*self.release;
                let mut released = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                while !*released {
                    released = wake
                        .wait(released)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
            Ok(PreparedStream {
                url: format!("https://cdn.test/{track_id}"),
                preview: false,
            })
        }
    }

    #[derive(Default)]
    struct Gate {
        open: Mutex<bool>,
        wake: Condvar,
        entered: Mutex<bool>,
        entered_wake: Condvar,
    }

    impl Gate {
        fn wait(&self) {
            *self
                .entered
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
            self.entered_wake.notify_all();
            let mut open = self
                .open
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            while !*open {
                open = self
                    .wake
                    .wait(open)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn wait_entered(&self) {
            let mut entered = self
                .entered
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            while !*entered {
                entered = self
                    .entered_wake
                    .wait(entered)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn release(&self) {
            *self
                .open
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
            self.wake.notify_all();
        }
    }

    type ResolveCall = (String, String, bool);

    /// Caching resolver double with gates and call counters.
    ///
    /// It wraps the real `StreamCache`, so a test observes both the player's
    /// prefetch decisions and the cache's single-flight behaviour. A gate
    /// blocks only the provider fetch, exactly like a slow network call, and
    /// never holds the cache lock.
    struct CachedResolver {
        cache: StreamCache,
        calls: Mutex<Vec<ResolveCall>>,
        fetches: Mutex<Vec<(String, String)>>,
        gates: Mutex<HashMap<(String, String), Arc<Gate>>>,
        fail_once: Mutex<HashSet<(String, String)>>,
        started: Mutex<Option<mpsc::Sender<ResolveCall>>>,
        finished: Mutex<Option<mpsc::Sender<ResolveCall>>>,
    }

    impl CachedResolver {
        fn new() -> Self {
            Self {
                cache: StreamCache::new(8, Duration::from_secs(120)),
                calls: Mutex::new(Vec::new()),
                fetches: Mutex::new(Vec::new()),
                gates: Mutex::new(HashMap::new()),
                fail_once: Mutex::new(HashSet::new()),
                started: Mutex::new(None),
                finished: Mutex::new(None),
            }
        }

        fn watch(&self) -> (mpsc::Receiver<ResolveCall>, mpsc::Receiver<ResolveCall>) {
            let (started_tx, started_rx) = mpsc::channel();
            let (finished_tx, finished_rx) = mpsc::channel();
            *self
                .started
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(started_tx);
            *self
                .finished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(finished_tx);
            (started_rx, finished_rx)
        }

        fn gate(&self, source: &str, track_id: &str) -> Arc<Gate> {
            let gate = Arc::new(Gate::default());
            self.gates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert((source.to_string(), track_id.to_string()), gate.clone());
            gate
        }

        fn fail_once(&self, source: &str, track_id: &str) {
            self.fail_once
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert((source.to_string(), track_id.to_string()));
        }

        fn call_count(&self, source: &str, track_id: &str) -> usize {
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .filter(|(item_source, item_id, _)| item_source == source && item_id == track_id)
                .count()
        }

        fn fetch_count(&self, source: &str, track_id: &str) -> usize {
            self.fetches
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .filter(|(item_source, item_id)| item_source == source && item_id == track_id)
                .count()
        }

        fn clear_cache(&self) {
            self.cache.clear();
        }

        fn notify(slot: &Mutex<Option<mpsc::Sender<ResolveCall>>>, call: &ResolveCall) {
            let guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(sender) = guard.as_ref() {
                let _ = sender.send(call.clone());
            }
        }
    }

    impl StreamResolver for CachedResolver {
        fn resolve_stream(
            &self,
            key: &TrackKey,
            force: bool,
        ) -> Result<PreparedStream, ServiceError> {
            let source = key.source();
            let track_id = key.track_id();
            let call = (source.to_string(), track_id.to_string(), force);
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(call.clone());
            Self::notify(&self.started, &call);
            let identifier = (source.to_string(), track_id.to_string());
            let result = self.cache.resolve(key, force, || {
                self.fetches
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(identifier.clone());
                let gate = self
                    .gates
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&identifier)
                    .cloned();
                if let Some(gate) = gate {
                    gate.wait();
                }
                if self
                    .fail_once
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&identifier)
                {
                    return Err(ServiceError::new("network", "offline"));
                }
                Ok(PreparedStream {
                    url: format!("https://cdn.test/{source}/{track_id}"),
                    preview: false,
                })
            });
            Self::notify(&self.finished, &call);
            result
        }
    }

    fn expect_call(
        receiver: &mpsc::Receiver<ResolveCall>,
        source: &str,
        track_id: &str,
        force: bool,
    ) {
        let call = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("a resolver call");
        assert_eq!(call, (source.to_string(), track_id.to_string(), force));
    }

    #[test]
    fn a_slow_play_cannot_overwrite_a_newer_session() {
        let (started, waiting) = mpsc::channel();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let resolver = Arc::new(BlockingResolver {
            blocked: "old".to_string(),
            started: Mutex::new(Some(started)),
            release: release.clone(),
        });
        let media = service_with_resolver("play-race", resolver);

        let old = track("old");
        let old_media = media.clone();
        let handle =
            thread::spawn(move || old_media.play("module", old.clone(), vec![old], 0, None, None));
        waiting
            .recv_timeout(Duration::from_secs(2))
            .expect("the first resolution started");

        let new = track("new");
        let newer = media.play("module", new.clone(), vec![new], 0, None, None);
        assert_eq!(
            newer.track.as_ref().map(|item| item.id.as_str()),
            Some("new")
        );

        {
            let (lock, wake) = &*release;
            *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
            wake.notify_all();
        }
        let older = handle.join().expect("the first play finished");
        assert_eq!(
            older.track.as_ref().map(|item| item.id.as_str()),
            Some("new")
        );

        let state = media.snapshot();
        assert_eq!(
            state.track.as_ref().map(|item| item.id.as_str()),
            Some("new")
        );
        assert_eq!(
            state
                .queue
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["new"]
        );
        assert!(state.playing);
    }

    #[test]
    fn a_refresh_that_finishes_after_a_new_play_is_stale() {
        let (started, waiting) = mpsc::channel();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let resolver = Arc::new(BlockingResolver {
            blocked: "a".to_string(),
            started: Mutex::new(Some(started)),
            release: release.clone(),
        });
        let media = service_with_resolver("refresh-session", resolver);
        current_track(&media, &["a", "b"]);

        let refreshing = media.clone();
        let handle = thread::spawn(move || refreshing.refresh_current_stream(None, "a"));
        waiting
            .recv_timeout(Duration::from_secs(2))
            .expect("the refresh resolution started");

        let next = track("b");
        let newer = media.play("module", next.clone(), vec![next], 0, None, None);
        assert_eq!(newer.track.as_ref().map(|item| item.id.as_str()), Some("b"));

        {
            let (lock, wake) = &*release;
            *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
            wake.notify_all();
        }
        let error = handle
            .join()
            .expect("the refresh thread")
            .expect_err("the old refresh must be stale");
        assert_eq!(error.code, "stale");

        let state = media.snapshot();
        assert_eq!(state.track.as_ref().map(|item| item.id.as_str()), Some("b"));
        assert_eq!(state.url.as_deref(), Some("https://cdn.test/b"));
        assert_eq!(state.stream_revision, newer.stream_revision);
        assert_eq!(state.revision, newer.revision);
    }

    #[test]
    fn a_refresh_that_finishes_after_stop_is_stale() {
        let (started, waiting) = mpsc::channel();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let resolver = Arc::new(BlockingResolver {
            blocked: "a".to_string(),
            started: Mutex::new(Some(started)),
            release: release.clone(),
        });
        let media = service_with_resolver("refresh-stop", resolver);
        current_track(&media, &["a", "b"]);

        let refreshing = media.clone();
        let handle = thread::spawn(move || refreshing.refresh_current_stream(None, "a"));
        waiting
            .recv_timeout(Duration::from_secs(2))
            .expect("the refresh resolution started");

        let stopped = media.stop();
        assert!(stopped.track.is_none());
        assert!(!stopped.playing);

        {
            let (lock, wake) = &*release;
            *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
            wake.notify_all();
        }
        let error = handle
            .join()
            .expect("the refresh thread")
            .expect_err("the stopped session must reject the refresh");
        assert_eq!(error.code, "stale");

        let state = media.snapshot();
        assert!(state.track.is_none());
        assert!(state.url.is_none());
        assert!(!state.playing);
        assert_eq!(state.stream_revision, stopped.stream_revision);
        assert_eq!(state.revision, stopped.revision);
    }

    #[test]
    fn an_unknown_source_is_rejected_before_any_stream_request() {
        let media = service("unknown-stream-source");
        let error = media
            .music
            .stream_url_cached(&TrackKey::new("missing", "42"), false)
            .expect_err("an unknown source must not fall back to Yandex");
        assert_eq!(error.code, "unsupported");
        assert!(error.message.contains("missing"));
    }

    #[test]
    fn starting_a_track_prepares_the_next_link_in_the_background() {
        let resolver = Arc::new(CachedResolver::new());
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-next", resolver.clone());

        let state = media.play(
            "module",
            track("a"),
            vec![track("a"), track("b")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);
        expect_call(&finished, "yandex", "b", false);

        let after = media.snapshot();
        assert_eq!(after.revision, state.revision);
        assert_eq!(after.stream_revision, state.stream_revision);
        assert_eq!(after.index, 0);
        assert_eq!(after.queue.len(), 2);
        assert_eq!(after.url.as_deref(), Some("https://cdn.test/yandex/a"));
        assert_eq!(resolver.fetch_count("yandex", "b"), 1);
    }

    #[test]
    fn a_prepared_link_is_used_when_the_next_track_starts() {
        let resolver = Arc::new(CachedResolver::new());
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-use", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);
        expect_call(&finished, "yandex", "b", false);

        let next = media.step(1, StepReason::User, None);
        assert_eq!(next.track.as_ref().map(|item| item.id.as_str()), Some("b"));
        assert_eq!(next.url.as_deref(), Some("https://cdn.test/yandex/b"));
        assert_eq!(resolver.fetch_count("yandex", "b"), 1);
    }

    #[test]
    fn recently_played_tracks_are_reused_from_the_cache() {
        let resolver = Arc::new(CachedResolver::new());
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-recent", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b"), track("c")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);
        expect_call(&finished, "yandex", "b", false);

        let first = media.step(1, StepReason::User, None);
        assert_eq!(first.track.as_ref().map(|item| item.id.as_str()), Some("b"));
        assert_eq!(resolver.fetch_count("yandex", "b"), 1);

        let back = media.step(-1, StepReason::User, None);
        assert_eq!(back.track.as_ref().map(|item| item.id.as_str()), Some("a"));
        assert_eq!(resolver.fetch_count("yandex", "a"), 1);

        let again = media.step(1, StepReason::User, None);
        assert_eq!(again.track.as_ref().map(|item| item.id.as_str()), Some("b"));
        assert_eq!(resolver.fetch_count("yandex", "b"), 1);
    }

    #[test]
    fn shuffle_does_not_prefetch_a_random_track() {
        let resolver = Arc::new(CachedResolver::new());
        let media = service_with_resolver("prefetch-shuffle", resolver.clone());
        media.set_shuffle(true);

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b")],
            0,
            None,
            None,
        );
        assert!(media
            .stream_prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_none());
        assert_eq!(resolver.call_count("yandex", "b"), 0);
    }

    #[test]
    fn repeat_one_does_not_prefetch_a_track_that_will_not_start() {
        let resolver = Arc::new(CachedResolver::new());
        let media = service_with_resolver("prefetch-repeat", resolver.clone());
        media.cycle_repeat();
        media.cycle_repeat();
        assert_eq!(media.snapshot().repeat, "one");

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b")],
            0,
            None,
            None,
        );
        assert!(media
            .stream_prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_none());
        assert_eq!(resolver.call_count("yandex", "b"), 0);

        let same = media.step(1, StepReason::Finished, None);
        assert_eq!(same.track.as_ref().map(|item| item.id.as_str()), Some("a"));
        assert_eq!(same.index, 0);
        assert_eq!(resolver.call_count("yandex", "b"), 0);
    }

    #[test]
    fn a_queue_change_moves_the_prefetch_to_the_new_next_track() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "b");
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-move", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b"), track("c")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);

        let moved = media.move_track(2, 1);
        let ids: Vec<&str> = moved.queue.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["a", "c", "b"]);
        assert_eq!(moved.index, 0);
        assert_eq!(resolver.call_count("yandex", "b"), 1);

        gate.release();
        expect_call(&finished, "yandex", "b", false);
        expect_call(&started, "yandex", "c", false);
        expect_call(&finished, "yandex", "c", false);

        let state = media.snapshot();
        let ids: Vec<&str> = state.queue.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["a", "c", "b"]);
        assert_eq!(state.index, 0);
        assert_eq!(state.url.as_deref(), Some("https://cdn.test/yandex/a"));
        assert_eq!(resolver.fetch_count("yandex", "c"), 1);
    }

    #[test]
    fn removing_the_next_track_prepares_the_new_one() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "b");
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-remove", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b"), track("c")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);

        let removed = media.remove_at(1);
        let ids: Vec<&str> = removed.queue.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(removed.index, 0);
        assert_eq!(
            removed.track.as_ref().map(|item| item.id.as_str()),
            Some("a")
        );

        gate.release();
        expect_call(&finished, "yandex", "b", false);
        expect_call(&started, "yandex", "c", false);
        expect_call(&finished, "yandex", "c", false);

        let state = media.snapshot();
        let ids: Vec<&str> = state.queue.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(state.url.as_deref(), Some("https://cdn.test/yandex/a"));
        assert_eq!(resolver.fetch_count("yandex", "c"), 1);
    }

    #[test]
    fn a_late_prefetch_never_overwrites_a_newer_jump() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "b");
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-jump", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b"), track("c"), track("d")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);

        let jumped = media.jump(2);
        assert_eq!(
            jumped.track.as_ref().map(|item| item.id.as_str()),
            Some("c")
        );
        assert_eq!(jumped.url.as_deref(), Some("https://cdn.test/yandex/c"));
        assert_eq!(jumped.index, 2);
        expect_call(&started, "yandex", "c", false);
        expect_call(&finished, "yandex", "c", false);

        gate.release();
        expect_call(&finished, "yandex", "b", false);
        expect_call(&started, "yandex", "d", false);
        expect_call(&finished, "yandex", "d", false);

        let state = media.snapshot();
        assert_eq!(state.track.as_ref().map(|item| item.id.as_str()), Some("c"));
        assert_eq!(state.url.as_deref(), Some("https://cdn.test/yandex/c"));
        assert_eq!(state.revision, jumped.revision);
        assert_eq!(state.stream_revision, jumped.stream_revision);
        assert_eq!(resolver.fetch_count("yandex", "d"), 1);
    }

    #[test]
    fn a_new_play_replaces_a_prefetch_from_the_previous_session() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "b");
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-session", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);

        let newer = media.play(
            "module",
            track("c"),
            vec![track("c"), track("d")],
            0,
            None,
            None,
        );
        assert_eq!(newer.track.as_ref().map(|item| item.id.as_str()), Some("c"));
        expect_call(&started, "yandex", "c", false);
        expect_call(&finished, "yandex", "c", false);

        gate.release();
        expect_call(&finished, "yandex", "b", false);
        expect_call(&started, "yandex", "d", false);
        expect_call(&finished, "yandex", "d", false);

        let state = media.snapshot();
        assert_eq!(state.track.as_ref().map(|item| item.id.as_str()), Some("c"));
        assert_eq!(state.url.as_deref(), Some("https://cdn.test/yandex/c"));
        let ids: Vec<&str> = state.queue.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["c", "d"]);
        assert_eq!(resolver.fetch_count("yandex", "b"), 1);
        assert_eq!(resolver.fetch_count("yandex", "d"), 1);
    }

    #[test]
    fn stop_discards_a_prefetch_from_the_stopped_session() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "b");
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-stop", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);

        let stopped = media.stop();
        gate.release();
        expect_call(&finished, "yandex", "b", false);

        let state = media.snapshot();
        assert!(state.track.is_none());
        assert!(state.url.is_none());
        assert!(!state.playing);
        assert_eq!(state.revision, stopped.revision);
        assert_eq!(resolver.call_count("yandex", "b"), 1);
    }

    #[test]
    fn a_cleared_cache_is_not_repopulated_by_a_late_prefetch() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "b");
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-logout", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);

        // Wait until the provider call is actually blocked, not merely until
        // the resolver method was entered. Otherwise `clear` could run before
        // the flight exists and the test would not reproduce a logout during
        // an in-flight request.
        gate.wait_entered();
        resolver.clear_cache();
        gate.release();
        expect_call(&finished, "yandex", "b", false);

        let next = media.step(1, StepReason::User, None);
        assert_eq!(next.track.as_ref().map(|item| item.id.as_str()), Some("b"));
        assert_eq!(next.url.as_deref(), Some("https://cdn.test/yandex/b"));
        assert_eq!(resolver.fetch_count("yandex", "b"), 2);
    }

    #[test]
    fn a_failed_prefetch_is_not_retried_until_the_track_is_requested() {
        let resolver = Arc::new(CachedResolver::new());
        resolver.fail_once("yandex", "b");
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-error", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("b")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "a", false);
        expect_call(&finished, "yandex", "b", false);

        let unchanged = media.snapshot();
        assert_eq!(
            unchanged.track.as_ref().map(|item| item.id.as_str()),
            Some("a")
        );
        assert!(unchanged.playing);
        assert!(unchanged.error.is_none());
        assert_eq!(resolver.fetch_count("yandex", "b"), 1);

        let next = media.step(1, StepReason::User, None);
        assert_eq!(next.track.as_ref().map(|item| item.id.as_str()), Some("b"));
        assert_eq!(next.url.as_deref(), Some("https://cdn.test/yandex/b"));
        assert_eq!(resolver.fetch_count("yandex", "b"), 2);
    }

    #[test]
    fn a_prefetch_does_not_block_play_or_the_state_lock() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "b");
        let (started, _finished) = resolver.watch();
        let media = service_with_resolver("prefetch-blocking", resolver);

        let (played, played_rx) = mpsc::channel();
        let playing = media.clone();
        let worker = thread::spawn(move || {
            let state = playing.play(
                "module",
                track("a"),
                vec![track("a"), track("b")],
                0,
                None,
                None,
            );
            let _ = played.send(state);
        });
        expect_call(&started, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);

        let received = played_rx.recv_timeout(Duration::from_secs(2));
        let snapshot = received.is_ok().then(|| media.snapshot());
        gate.release();

        let state = received.expect("play returned while the prefetch was blocked");
        let snapshot = snapshot.expect("the state lock is free during a prefetch");
        assert_eq!(state.track.as_ref().map(|item| item.id.as_str()), Some("a"));
        assert_eq!(
            snapshot.track.as_ref().map(|item| item.id.as_str()),
            Some("a")
        );
        worker.join().expect("play thread");
    }

    #[test]
    fn a_prefetch_uses_the_source_of_the_next_track() {
        let resolver = Arc::new(CachedResolver::new());
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-source", resolver.clone());
        let mut local = track("same");
        local.source = "local".to_string();

        media.play(
            "module",
            track("same"),
            vec![track("same"), local],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "same", false);
        expect_call(&started, "local", "same", false);
        expect_call(&finished, "yandex", "same", false);
        expect_call(&finished, "local", "same", false);

        let next = media.step(1, StepReason::User, None);
        assert_eq!(
            next.track.as_ref().map(|item| item.source.as_str()),
            Some("local")
        );
        assert_eq!(next.url.as_deref(), Some("https://cdn.test/local/same"));
        assert_eq!(resolver.fetch_count("yandex", "same"), 1);
        assert_eq!(resolver.fetch_count("local", "same"), 1);
    }

    #[test]
    fn a_link_is_not_applied_to_the_same_id_from_another_source() {
        let resolver = Arc::new(CachedResolver::new());
        let gate = resolver.gate("yandex", "x");
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-source-guard", resolver.clone());

        // Shuffle keeps the play from preparing "x" in the background, so the
        // only request for "x" is the jump that is blocked below.
        media.set_shuffle(true);
        media.play(
            "module",
            track("a"),
            vec![track("a"), track("x")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&finished, "yandex", "a", false);

        let jumping = media.clone();
        let jump = thread::spawn(move || jumping.jump(1));
        expect_call(&started, "yandex", "x", false);
        gate.wait_entered();

        let mut local = track("x");
        local.source = "local".to_string();
        media.remove_at(1);
        media.append_to_queue(local);

        gate.release();
        expect_call(&finished, "yandex", "x", false);
        let state = jump.join().expect("jump thread");

        assert_eq!(state.track.as_ref().map(|item| item.id.as_str()), Some("a"));
        assert_eq!(state.index, 0);
        assert_eq!(state.url.as_deref(), Some("https://cdn.test/yandex/a"));
        assert_eq!(resolver.fetch_count("yandex", "x"), 1);
        assert_eq!(resolver.fetch_count("local", "x"), 0);
    }

    #[test]
    fn a_duplicate_of_the_current_track_is_not_prefetched_again() {
        let resolver = Arc::new(CachedResolver::new());
        let (started, finished) = resolver.watch();
        let media = service_with_resolver("prefetch-duplicate", resolver.clone());

        media.play(
            "module",
            track("a"),
            vec![track("a"), track("a"), track("b")],
            0,
            None,
            None,
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&finished, "yandex", "a", false);
        assert!(media
            .stream_prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_none());
        assert_eq!(resolver.call_count("yandex", "b"), 0);

        let second = media.step(1, StepReason::User, None);
        assert_eq!(second.index, 1);
        assert_eq!(
            second.track.as_ref().map(|item| item.id.as_str()),
            Some("a")
        );
        expect_call(&started, "yandex", "a", false);
        expect_call(&finished, "yandex", "a", false);
        expect_call(&started, "yandex", "b", false);
        expect_call(&finished, "yandex", "b", false);

        let third = media.step(1, StepReason::User, None);
        assert_eq!(third.index, 2);
        assert_eq!(third.track.as_ref().map(|item| item.id.as_str()), Some("b"));
        assert_eq!(resolver.fetch_count("yandex", "a"), 1);
        assert_eq!(resolver.fetch_count("yandex", "b"), 1);
    }
}
