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

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::core::events::{EventBus, HubEvent};
use crate::plugin::services::cursor::{self, PageStore};
use crate::plugin::services::music::{MusicService, ServiceError};
use crate::plugin::services::stream_cache::StreamResolver;

/// Source used by tracks that were created before the field existed.
pub fn default_source() -> String {
    "yandex".to_string()
}

/// Track metadata copied from a module into the shared player.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaTrack {
    #[serde(default)]
    pub id: String,
    /// Where the track came from. The field is additive: old queues and
    /// history files without it are read as `"yandex"`, and the source
    /// registry itself is a later phase.
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artists: Vec<String>,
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
            id: String::new(),
            source: default_source(),
            title: String::new(),
            artists: Vec::new(),
            artist_ids: Vec::new(),
            album: None,
            album_id: None,
            cover_url: None,
            duration_ms: None,
            liked: false,
            batch_id: None,
        }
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
    /// Last failure of a player command, cleared by the next successful one.
    #[serde(default)]
    pub error: Option<String>,
    /// Radio station of the session, for example `user:onyourwave`.
    #[serde(default)]
    pub station: Option<String>,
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
    /// Bumped whenever the playable link of the current track changes.
    ///
    /// The interface reloads the audio element on this value rather than on
    /// the URL text: a refreshed signed link may occasionally be identical,
    /// and an element that already failed must still be reloaded.
    #[serde(default)]
    pub stream_revision: u64,
}

/// Why the player moved to another track. Rotor feedback differs between a
/// deliberate skip and a track that simply ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepReason {
    User,
    Finished,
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
    last_id: String,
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
    /// Bumped by every explicit play and stop. A prefetch of an older session
    /// must not append its tracks to the queue that replaced it.
    session: AtomicU64,
    /// The one background batch request that may be in flight.
    prefetch: Mutex<Option<PrefetchJob>>,
    /// Short-lived ordered snapshots for the paginated history view.
    history_pages: PageStore<HistoryEntry>,
}

impl MediaService {
    pub fn new(events: EventBus, music: Arc<MusicService>, history_path: PathBuf) -> Self {
        let streams: Arc<dyn StreamResolver> = music.clone();
        Self::with_streams(events, music, streams, history_path)
    }

    fn with_streams(
        events: EventBus,
        music: Arc<MusicService>,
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
            session: AtomicU64::new(0),
            prefetch: Mutex::new(None),
            history_pages: PageStore::new(),
        }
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

    /// Applies the like cache only, without a network request. A module that
    /// starts playback already sends the correct flags, so the host must not
    /// add another round trip just to repeat them.
    fn apply_cached_like(&self, track: &mut MediaTrack) {
        let cache = self
            .liked_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, ids)) = cache.as_ref() {
            track.liked = ids.iter().any(|id| id == &track.id);
        }
    }

    /// Same as [`Self::apply_cached_like`] for a whole module-provided list.
    fn apply_cached_likes(&self, track: &mut MediaTrack, queue: &mut [MediaTrack]) {
        let cache = self
            .liked_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some((_, ids)) = cache.as_ref() else {
            return;
        };
        track.liked = ids.iter().any(|id| id == &track.id);
        for item in queue.iter_mut() {
            item.liked = ids.iter().any(|id| id == &item.id);
        }
    }

    /// Keeps the local like cache in step with a change made by the player.
    fn remember_like(&self, track_id: &str, liked: bool) {
        let mut cache = self
            .liked_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, ids)) = cache.as_mut() {
            ids.retain(|id| id != track_id);
            if liked {
                ids.push(track_id.to_string());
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
        let session = self.session.fetch_add(1, Ordering::Relaxed) + 1;
        let mut job = self
            .prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *job = None;
        session
    }

    /// Claims the right to fetch the next batch in the background.
    fn arm_prefetch(self: &Arc<Self>, station: &str, last_id: &str) {
        let job = PrefetchJob {
            session: self.session.load(Ordering::Relaxed),
            station: station.to_string(),
            last_id: last_id.to_string(),
        };
        let mut current = self
            .prefetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if current.as_ref() == Some(&job) {
            return;
        }
        *current = Some(job.clone());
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
        // same track within a few seconds are one event.
        if let Some(last) = history.first() {
            if last.owner == owner && last.track.id == track.id && now - last.played_at < 4_000 {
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

    /// Toggles the like flag of the current track through the account service.
    pub fn toggle_like(&self) -> MediaState {
        let start = self.snapshot();
        let Some(track) = start.track.clone() else {
            return start;
        };
        let liked = !track.liked;
        if let Err(err) = self.music.set_like(&track.id, liked) {
            let mut state = self.lock();
            state.error = Some(err.message);
            state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
            let snapshot = state.clone();
            drop(state);
            self.publish(snapshot.clone());
            return snapshot;
        }
        self.remember_like(&track.id, liked);
        let mut state = self.lock();
        if let Some(current) = state.track.as_mut() {
            if current.id == track.id {
                current.liked = liked;
            }
        }
        for item in state.queue.iter_mut() {
            if item.id == track.id {
                item.liked = liked;
            }
        }
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    /// Updates the like flag without touching the account. The module calls
    /// this after it changed a like itself, so the player bar stays in sync.
    pub fn set_liked(&self, track_id: &str, liked: bool) -> MediaState {
        self.remember_like(track_id, liked);
        let mut state = self.lock();
        let mut changed = false;
        if let Some(current) = state.track.as_mut() {
            if current.id == track_id && current.liked != liked {
                current.liked = liked;
                changed = true;
            }
        }
        for item in state.queue.iter_mut() {
            if item.id == track_id && item.liked != liked {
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

    /// Starts a new session or replaces the current track.
    ///
    /// The stream URL is resolved here, on the host side, so a module with
    /// `audio:play` can start a track but never reads or replays the link.
    pub fn play(
        self: &Arc<Self>,
        owner: &str,
        mut track: MediaTrack,
        mut queue: Vec<MediaTrack>,
        index: usize,
        station: Option<String>,
        batch_id: Option<String>,
    ) -> MediaState {
        // A new explicit play starts a fresh queue and a fresh transport epoch.
        let session = self.begin_session();
        if let Some(batch) = batch_id.clone() {
            track.batch_id = Some(batch.clone());
            for item in &mut queue {
                item.batch_id = Some(batch.clone());
            }
        }
        self.apply_cached_likes(&mut track, &mut queue);
        let resolved = self.streams.resolve_stream(&track.id, false);

        let mut state = self.lock();
        // A second play may have started while this one was resolving. The
        // older answer must never overwrite the newer session.
        if self.session.load(Ordering::Relaxed) != session {
            return state.clone();
        }
        match resolved {
            Ok(stream) => {
                let previous = state.track.clone();
                let previous_station = state.station.clone();
                let previous_batch = previous
                    .as_ref()
                    .and_then(|item| item.batch_id.clone())
                    .or_else(|| state.batch_id.clone());
                state.owner = owner.to_string();
                state.track = Some(track.clone());
                state.url = Some(stream.url);
                state.queue = queue;
                state.index = index;
                state.playing = true;
                state.preview = stream.preview;
                state.error = None;
                state.station = station;
                state.batch_id = batch_id;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                state.stream_revision = state.stream_revision.wrapping_add(1);
                let snapshot = state.clone();
                drop(state);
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
                    if previous.id != track.id {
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
    pub fn set_playing(&self, playing: bool) -> MediaState {
        let mut state = self.lock();
        if state.track.is_some() {
            state.playing = playing;
            state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        }
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    /// Resolves a fresh link for the current track without touching the queue.
    ///
    /// The command is used by the interface when the audio element reports a
    /// network error or an expired link. `track_id` is checked before and after
    /// the network request, so a slow refresh of an old track can never replace
    /// the link of a track that started meanwhile.
    pub fn refresh_current_stream(&self, track_id: &str) -> Result<MediaState, ServiceError> {
        let session = self.session.load(Ordering::Relaxed);
        {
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
        }

        let stream = self.streams.resolve_stream(track_id, true)?;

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
        if current.id != track_id {
            return Err(ServiceError::new(
                "stale",
                "the requested track is no longer current",
            ));
        }
        state.url = Some(stream.url);
        state.preview = stream.preview;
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
            revision: self.revision.fetch_add(1, Ordering::Relaxed) + 1,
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

    /// Reports a like or dislike for the current track.
    ///
    /// A dislike also moves to the next track, which is how the Yandex clients
    /// behave. The track itself is not removed from the account library here;
    /// the module decides whether it also wants to change the liked list.
    pub fn feedback(self: &Arc<Self>, kind: &str) -> MediaState {
        let snapshot = self.snapshot();
        let Some(state) = snapshot.track.as_ref().map(|_| &snapshot) else {
            return snapshot;
        };
        let (Some(station), Some(track)) = (state.station.clone(), state.track.clone()) else {
            return snapshot;
        };
        if !matches!(kind, "like" | "dislike") {
            return snapshot;
        }
        let batch_id = track.batch_id.as_deref().or(snapshot.batch_id.as_deref());
        if kind == "dislike" {
            // The dedicated dislike event is not accepted by every rotor
            // version; a skip still teaches the station that the track was
            // rejected, so it is the fallback.
            self.report_dislike(&station, &track.id, batch_id);
            return self.step(1, StepReason::Silent, None);
        }
        self.report(&station, kind, Some(&track.id), batch_id, None);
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
        let start = self.snapshot();
        if start.queue.is_empty() || start.track.is_none() {
            return start;
        }

        if delta > 0 && start.repeat == "one" {
            return self.jump(start.index);
        }
        if delta > 0 && start.shuffle && start.station.is_none() && start.queue.len() > 1 {
            let seed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|value| value.subsec_nanos() as usize)
                .unwrap_or(0);
            let offset = 1 + seed % (start.queue.len() - 1);
            return self.jump((start.index + offset) % start.queue.len());
        }

        if delta < 0 && start.station.is_some() && start.index == 0 {
            // The wave begins here: there is no earlier track to go back to.
            return start;
        }

        if delta > 0 && start.index + 1 >= start.queue.len() {
            if let Some(station) = start.station.clone() {
                return self.step_past_wave(&start, &station, reason, played_seconds);
            }
        }
        self.move_within(&start, delta, reason, played_seconds)
    }

    /// Appends the next wave batch and starts the track after the queue tail.
    fn step_past_wave(
        self: &Arc<Self>,
        start: &MediaState,
        station: &str,
        reason: StepReason,
        played_seconds: Option<i64>,
    ) -> MediaState {
        let last_id = start
            .track
            .as_ref()
            .map(|track| track.id.clone())
            .or_else(|| start.queue.last().map(|track| track.id.clone()))
            .unwrap_or_default();
        let session = self.session.load(Ordering::Relaxed);
        let tracks = match self.fetch_wave_batch(station, &last_id) {
            Ok(tracks) => tracks,
            Err(message) => {
                // A background batch may have arrived while this request was
                // running; in that case playback continues without an error.
                let current = self.snapshot();
                if current.index + 1 < current.queue.len() {
                    return self.move_within(&current, 1, reason, played_seconds);
                }
                return self.fail(start, message);
            }
        };
        let extended = self
            .append_wave_batch(session, station, &last_id, tracks)
            .unwrap_or_else(|| self.snapshot());
        if extended.index + 1 >= extended.queue.len() {
            return extended;
        }
        self.move_within(&extended, 1, reason, played_seconds)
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
            if !liked.is_empty() {
                track.liked = liked.iter().any(|id| id == &track.id);
            }
        }
        Ok(tracks)
    }

    /// Appends a fetched batch when the queue is still the one the station
    /// answered for. Returns `None` when the session, station or tail changed
    /// while the request was in flight.
    fn append_wave_batch(
        &self,
        session: u64,
        station: &str,
        last_id: &str,
        tracks: Vec<MediaTrack>,
    ) -> Option<MediaState> {
        let mut state = self.lock();
        if self.session.load(Ordering::Relaxed) != session
            || state.station.as_deref() != Some(station)
            || state.queue.last().map(|track| track.id.as_str()) != Some(last_id)
        {
            return None;
        }
        state.queue.extend(tracks);
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        Some(snapshot)
    }

    /// Starts the background request once the last known track is playing.
    fn maybe_prefetch(self: &Arc<Self>, state: &MediaState) {
        let (Some(station), Some(track)) = (state.station.as_deref(), state.track.as_ref()) else {
            return;
        };
        if state.index + 1 != state.queue.len() {
            return;
        }
        self.arm_prefetch(station, &track.id);
    }

    /// Fetches the next batch and appends it without touching playback.
    fn prefetch_next_batch(self: Arc<Self>, job: PrefetchJob) {
        let tracks = match self.fetch_wave_batch(&job.station, &job.last_id) {
            Ok(tracks) => tracks,
            Err(_) => {
                // A background failure is not fatal: the synchronous path
                // retries when the listener actually crosses the border.
                self.release_prefetch(&job);
                return;
            }
        };
        self.append_wave_batch(job.session, &job.station, &job.last_id, tracks);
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
        }
    }

    /// Moves inside the already known queue, wrapping at the edges.
    fn move_within(
        self: &Arc<Self>,
        start: &MediaState,
        delta: i32,
        reason: StepReason,
        played_seconds: Option<i64>,
    ) -> MediaState {
        let len = start.queue.len() as i32;
        let next = (start.index as i32 + delta).rem_euclid(len.max(1)) as usize;
        let track = start.queue[next].clone();
        let session = self.session.load(Ordering::Relaxed);
        let resolved = self.streams.resolve_stream(&track.id, false);

        let mut state = self.lock();
        // A prefetched wave batch may have grown the queue while the URL was
        // resolved. A new session makes this step stale as well.
        if self.session.load(Ordering::Relaxed) != session
            || state.index != start.index
            || state.queue.get(next).map(|item| item.id.as_str()) != Some(track.id.as_str())
        {
            return state.clone();
        }
        match resolved {
            Ok(stream) => {
                if let (Some(station), Some(previous)) =
                    (state.station.clone(), start.track.as_ref())
                {
                    if let Some(kind) = reason_kind(reason) {
                        let batch_id = previous.batch_id.as_deref().or(state.batch_id.as_deref());
                        self.report(&station, kind, Some(&previous.id), batch_id, played_seconds);
                    }
                }
                state.index = next;
                state.batch_id = track.batch_id.clone().or_else(|| state.batch_id.clone());
                state.track = Some(track.clone());
                state.url = Some(stream.url);
                state.playing = true;
                state.preview = stream.preview;
                state.error = None;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                state.stream_revision = state.stream_revision.wrapping_add(1);
                let snapshot = state.clone();
                drop(state);
                self.record_history(
                    snapshot.track.as_ref().unwrap_or(&track),
                    snapshot.station.as_deref(),
                    &snapshot.owner,
                );
                if let Some(station) = snapshot.station.clone() {
                    self.report(
                        &station,
                        "trackStarted",
                        Some(&track.id),
                        snapshot.batch_id.as_deref(),
                        None,
                    );
                }
                self.publish(snapshot.clone());
                self.maybe_prefetch(&snapshot);
                snapshot
            }
            Err(err) => {
                state.error = Some(err.message);
                state.playing = false;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                let snapshot = state.clone();
                drop(state);
                self.publish(snapshot.clone());
                snapshot
            }
        }
    }

    /// Starts a queue item directly. Used by queue clicks and exact repeats.
    pub fn jump(self: &Arc<Self>, index: usize) -> MediaState {
        let start = self.snapshot();
        if start.queue.is_empty() {
            return start;
        }
        let index = index.min(start.queue.len() - 1);
        let mut track = start.queue[index].clone();
        self.apply_cached_like(&mut track);
        let session = self.session.load(Ordering::Relaxed);
        let resolved = self.streams.resolve_stream(&track.id, false);

        let mut state = self.lock();
        // A prefetched wave batch may have grown the queue while the URL was
        // resolved. A replaced queue item at the same position aborts the jump.
        if self.session.load(Ordering::Relaxed) != session
            || state.queue.get(index).map(|item| item.id.as_str()) != Some(track.id.as_str())
        {
            return state.clone();
        }
        match resolved {
            Ok(stream) => {
                if let (Some(station), Some(previous)) =
                    (state.station.clone(), start.track.as_ref())
                {
                    if previous.id != track.id {
                        let batch_id = previous.batch_id.as_deref().or(state.batch_id.as_deref());
                        self.report(&station, "skip", Some(&previous.id), batch_id, None);
                    }
                }
                // Keep the queue itself: a prefetched batch may have been
                // appended while the stream URL was resolved.
                if let Some(item) = state.queue.get_mut(index) {
                    *item = track.clone();
                }
                state.index = index;
                state.batch_id = track.batch_id.clone().or_else(|| state.batch_id.clone());
                state.track = Some(track.clone());
                state.url = Some(stream.url);
                state.playing = true;
                state.preview = stream.preview;
                state.error = None;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                state.stream_revision = state.stream_revision.wrapping_add(1);
                let snapshot = state.clone();
                drop(state);
                self.record_history(&track, snapshot.station.as_deref(), &snapshot.owner);
                if let Some(station) = snapshot.station.clone() {
                    let batch_id = track.batch_id.as_deref().or(snapshot.batch_id.as_deref());
                    self.report(&station, "trackStarted", Some(&track.id), batch_id, None);
                }
                self.publish(snapshot.clone());
                self.maybe_prefetch(&snapshot);
                snapshot
            }
            Err(err) => {
                state.error = Some(err.message);
                state.playing = false;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                let snapshot = state.clone();
                drop(state);
                self.publish(snapshot.clone());
                snapshot
            }
        }
    }

    /// Replaces the queue without changing the playing track. Used by undo.
    pub fn restore_queue(&self, queue: Vec<MediaTrack>, index: usize) -> MediaState {
        let mut state = self.lock();
        if queue.is_empty() {
            return state.clone();
        }
        state.queue = queue;
        state.index = index.min(state.queue.len() - 1);
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    /// Removes one queue item. Removing the playing track starts its neighbour.
    pub fn remove_at(self: &Arc<Self>, index: usize) -> MediaState {
        let start = self.snapshot();
        if index >= start.queue.len() {
            return start;
        }
        let removed = start.queue[index].clone();
        let mut state = self.lock();
        // A prefetched wave batch may have grown the queue meanwhile; the item
        // must still be the one the listener clicked. Keeping the current
        // queue also keeps the prefetched tail intact.
        if state.queue.get(index).map(|track| track.id.as_str()) != Some(removed.id.as_str()) {
            return state.clone();
        }
        let current_id = state.track.as_ref().map(|track| track.id.clone());
        state.queue.remove(index);
        let new_index = current_id
            .as_ref()
            .and_then(|id| state.queue.iter().position(|track| &track.id == id))
            .unwrap_or_else(|| index.min(state.queue.len().saturating_sub(1)));
        let current_removed = current_id
            .as_ref()
            .map(|id| !state.queue.iter().any(|track| &track.id == id))
            .unwrap_or(false);
        state.index = new_index;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        if !current_removed {
            return snapshot;
        }
        if snapshot.queue.is_empty() {
            self.stop()
        } else {
            self.jump(new_index)
        }
    }

    /// Moves a queue item without interrupting playback.
    pub fn move_track(&self, from: usize, to: usize) -> MediaState {
        let start = self.snapshot();
        if from >= start.queue.len() || to >= start.queue.len() || from == to {
            return start;
        }
        let item = start.queue[from].clone();
        let mut state = self.lock();
        // A prefetched wave batch may have grown the queue meanwhile; the
        // moved item must still be the one the listener dragged.
        if state.queue.get(from).map(|track| track.id.as_str()) != Some(item.id.as_str()) {
            return state.clone();
        }
        let mut queue = state.queue.clone();
        let item = queue.remove(from);
        queue.insert(to.min(queue.len()), item);
        let current_id = state.track.as_ref().map(|track| track.id.clone());
        let index = current_id
            .as_ref()
            .and_then(|id| queue.iter().position(|track| &track.id == id))
            .unwrap_or(state.index);
        state.queue = queue;
        state.index = index;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    /// Leaves only the playing track in the queue; the undo belongs to the UI.
    pub fn clear_queue(&self) -> MediaState {
        let start = self.snapshot();
        let Some(track) = start.track.clone() else {
            return start;
        };
        let mut state = self.lock();
        if state.track.as_ref().map(|item| item.id.as_str()) != Some(track.id.as_str()) {
            return state.clone();
        }
        state.queue = vec![track];
        state.index = 0;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    pub fn set_shuffle(&self, enabled: bool) -> MediaState {
        let mut state = self.lock();
        state.shuffle = enabled;
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    pub fn cycle_repeat(&self) -> MediaState {
        let mut state = self.lock();
        let next = match state.repeat.as_str() {
            "all" => "one",
            "one" => "off",
            _ => "all",
        };
        state.repeat = next.to_string();
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        snapshot
    }

    fn fail(&self, start: &MediaState, message: String) -> MediaState {
        let mut state = self.lock();
        if state.revision != start.revision {
            return state.clone();
        }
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
        StepReason::Silent => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::services::stream_cache::PreparedStream;
    use std::collections::{HashMap, VecDeque};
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
    struct FakeResolver {
        calls: Mutex<Vec<(String, bool)>>,
        answers: Mutex<HashMap<String, VecDeque<Result<PreparedStream, ServiceError>>>>,
    }

    impl FakeResolver {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answers: Mutex::new(HashMap::new()),
            }
        }

        fn answer(&self, track_id: &str, result: Result<PreparedStream, ServiceError>) {
            self.answers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry(track_id.to_string())
                .or_default()
                .push_back(result);
        }
    }

    impl StreamResolver for FakeResolver {
        fn resolve_stream(
            &self,
            track_id: &str,
            force: bool,
        ) -> Result<PreparedStream, ServiceError> {
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((track_id.to_string(), force));
            if let Some(answer) = self
                .answers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get_mut(track_id)
                .and_then(VecDeque::pop_front)
            {
                return answer;
            }
            Ok(PreparedStream {
                url: format!("https://cdn.test/{track_id}"),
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
            .append_wave_batch(session, "user:onyourwave", "b", next)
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
            .append_wave_batch(session + 1, "user:onyourwave", "b", vec![track("c")])
            .is_none());
        assert!(media
            .append_wave_batch(session, "user:other", "b", vec![track("c")])
            .is_none());
        assert!(media
            .append_wave_batch(session, "user:onyourwave", "a", vec![track("c")])
            .is_none());
        assert_eq!(media.snapshot().queue.len(), 2);
    }

    #[test]
    fn new_session_drops_a_pending_prefetch() {
        let media = service("session");
        let job = PrefetchJob {
            session: media.session.load(Ordering::Relaxed),
            station: "user:onyourwave".to_string(),
            last_id: "a".to_string(),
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

        let refreshed = media.refresh_current_stream("a").expect("refresh");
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
            &[("a".to_string(), true)]
        );
    }

    #[test]
    fn refresh_rejects_a_track_that_is_not_current() {
        let resolver = Arc::new(FakeResolver::new());
        let media = service_with_resolver("refresh-stale", resolver.clone());
        current_track(&media, &["a", "b"]);

        let error = media
            .refresh_current_stream("b")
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
    fn a_failed_refresh_keeps_the_queue_and_the_old_link() {
        let resolver = Arc::new(FakeResolver::new());
        resolver.answer("a", Err(ServiceError::new("network", "offline")));
        let media = service_with_resolver("refresh-error", resolver);
        current_track(&media, &["a", "b"]);

        let error = media
            .refresh_current_stream("a")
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
            track_id: &str,
            _force: bool,
        ) -> Result<PreparedStream, ServiceError> {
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
        let handle = thread::spawn(move || refreshing.refresh_current_stream("a"));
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
        let handle = thread::spawn(move || refreshing.refresh_current_stream("a"));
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
}
