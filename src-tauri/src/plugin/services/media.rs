//! Shared media session of the host.
//!
//! There is exactly one audio engine in the application. A module may start a
//! session, but the track, queue and stream URL live here so switching from
//! the music module to any other page never interrupts playback.
//!
//! A session may belong to a radio station ("Моя волна"). In that case the
//! queue is endless: when the last batch is finished, the next one is fetched
//! from the music service and playback continues. Rotor feedback (started,
//! skipped, finished, liked) is reported from here as well, so the module
//! never sees the station protocol details.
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
use crate::plugin::services::music::MusicService;

/// Track metadata copied from a module into the shared player.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaTrack {
    #[serde(default)]
    pub id: String,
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

/// A radio batch left behind by the player, kept so "previous" can cross the
/// batch border. Storing it in the host means the button works even when the
/// module interface is closed.
#[derive(Debug, Clone)]
struct WaveCheckpoint {
    station: String,
    batch_id: Option<String>,
    queue: Vec<MediaTrack>,
}

impl WaveCheckpoint {
    fn from_state(state: &MediaState) -> Option<Self> {
        let station = state.station.clone()?;
        if state.queue.is_empty() {
            return None;
        }
        Some(Self {
            station,
            batch_id: state.batch_id.clone(),
            queue: state.queue.clone(),
        })
    }
}

/// How many batches the transport remembers in each direction.
const WAVE_STACK_LIMIT: usize = 12;

/// Stores the active media session and publishes every change on the core bus.
pub struct MediaService {
    state: Mutex<MediaState>,
    history: Mutex<Vec<HistoryEntry>>,
    history_path: PathBuf,
    events: EventBus,
    revision: AtomicU64,
    music: Arc<MusicService>,
    /// Account likes copied into the player. Kept briefly so a radio batch
    /// that the host requests on its own still shows the right like state.
    liked_cache: Mutex<Option<(Instant, Vec<String>)>>,
    /// Batches behind the current one, newest last, for the "previous" button.
    wave_back: Mutex<Vec<WaveCheckpoint>>,
    /// Batches ahead of the current one after stepping back, newest first.
    wave_forward: Mutex<Vec<WaveCheckpoint>>,
}

impl MediaService {
    pub fn new(events: EventBus, music: Arc<MusicService>, history_path: PathBuf) -> Self {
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
            liked_cache: Mutex::new(None),
            wave_back: Mutex::new(Vec::new()),
            wave_forward: Mutex::new(Vec::new()),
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

    fn back_stack(&self) -> MutexGuard<'_, Vec<WaveCheckpoint>> {
        self.wave_back
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn forward_stack(&self) -> MutexGuard<'_, Vec<WaveCheckpoint>> {
        self.wave_forward
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push_checkpoint(stack: &mut Vec<WaveCheckpoint>, item: WaveCheckpoint) {
        stack.push(item);
        if stack.len() > WAVE_STACK_LIMIT {
            stack.remove(0);
        }
    }

    /// Drops the batch history: a new session must not step into an old one.
    fn forget_batches(&self) {
        self.back_stack().clear();
        self.forward_stack().clear();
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
        &self,
        owner: &str,
        mut track: MediaTrack,
        mut queue: Vec<MediaTrack>,
        index: usize,
        station: Option<String>,
        batch_id: Option<String>,
    ) -> MediaState {
        // A new explicit play starts a fresh transport history.
        self.forget_batches();
        self.apply_cached_likes(&mut track, &mut queue);
        let resolved = self.music.stream_url(&track.id);

        let mut state = self.lock();
        match resolved {
            Ok((url, preview)) => {
                let previous = state.track.clone();
                let previous_station = state.station.clone();
                let previous_batch = state.batch_id.clone();
                state.owner = owner.to_string();
                state.track = Some(track.clone());
                state.url = Some(url);
                state.queue = queue;
                state.index = index;
                state.playing = true;
                state.preview = preview;
                state.error = None;
                state.station = station;
                state.batch_id = batch_id;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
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

    /// Clears the session and stops the player in the interface.
    pub fn stop(&self) -> MediaState {
        let mut state = self.lock();
        let owner = state.owner.clone();
        *state = MediaState {
            revision: self.revision.fetch_add(1, Ordering::Relaxed) + 1,
            ..Default::default()
        };
        let snapshot = state.clone();
        drop(state);
        self.forget_batches();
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
    pub fn feedback(&self, kind: &str) -> MediaState {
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
        if kind == "dislike" {
            // The dedicated dislike event is not accepted by every rotor
            // version; a skip still teaches the station that the track was
            // rejected, so it is the fallback.
            self.report_dislike(&station, &track.id, snapshot.batch_id.as_deref());
            return self.step(1, StepReason::Silent, None);
        }
        self.report(
            &station,
            kind,
            Some(&track.id),
            snapshot.batch_id.as_deref(),
            None,
        );
        snapshot
    }

    /// Moves through the queue and resolves the stream URL of the next track.
    ///
    /// A radio session that reaches the end of the current batch receives the
    /// next one from the music service instead of wrapping around. Going back
    /// from the first track restores the previous batch, so "previous" at 1/5
    /// lands on 5/5 of the batch before it.
    pub fn step(&self, delta: i32, reason: StepReason, played_seconds: Option<i64>) -> MediaState {
        let start = self.snapshot();
        if start.queue.is_empty() || start.track.is_none() {
            return start;
        }

        if delta < 0 && start.index == 0 && start.station.is_some() {
            if let Some(snapshot) = self.step_back(&start) {
                return snapshot;
            }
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

        if delta > 0 && start.index + 1 >= start.queue.len() {
            if let Some(station) = start.station.clone() {
                if let Some(snapshot) = self.step_forward(&start) {
                    return snapshot;
                }
                return self.continue_wave(&start, &station, reason, played_seconds);
            }
        }
        self.move_within(&start, delta, reason, played_seconds)
    }

    /// Restores the batch before the current one and starts its last track.
    fn step_back(&self, start: &MediaState) -> Option<MediaState> {
        let target = self.back_stack().pop()?;
        let index = target.queue.len().saturating_sub(1);
        let snapshot = self.activate_batch(start, &target, index);
        let landed = snapshot.track.as_ref().map(|track| track.id.as_str())
            == target.queue.get(index).map(|track| track.id.as_str());
        if landed {
            if let Some(checkpoint) = WaveCheckpoint::from_state(start) {
                Self::push_checkpoint(&mut self.forward_stack(), checkpoint);
            }
        } else {
            Self::push_checkpoint(&mut self.back_stack(), target);
        }
        Some(snapshot)
    }

    /// Returns to the batch that "previous" left, or `None` when there is none.
    fn step_forward(&self, start: &MediaState) -> Option<MediaState> {
        let target = self.forward_stack().pop()?;
        let snapshot = self.activate_batch(start, &target, 0);
        let landed = snapshot.track.as_ref().map(|track| track.id.as_str())
            == target.queue.first().map(|track| track.id.as_str());
        if landed {
            if let Some(checkpoint) = WaveCheckpoint::from_state(start) {
                Self::push_checkpoint(&mut self.back_stack(), checkpoint);
            }
        } else {
            Self::push_checkpoint(&mut self.forward_stack(), target);
        }
        Some(snapshot)
    }

    /// Switches the player to a kept batch and starts the track at `index`.
    fn activate_batch(
        &self,
        start: &MediaState,
        target: &WaveCheckpoint,
        index: usize,
    ) -> MediaState {
        let Some(mut track) = target.queue.get(index).cloned() else {
            return start.clone();
        };
        let mut queue = target.queue.clone();
        self.apply_cached_likes(&mut track, &mut queue);
        let resolved = self.music.stream_url(&track.id);

        let mut state = self.lock();
        if state.revision != start.revision {
            return state.clone();
        }
        match resolved {
            Ok((url, preview)) => {
                state.queue = queue;
                state.index = index;
                state.track = Some(track.clone());
                state.url = Some(url);
                state.playing = true;
                state.preview = preview;
                state.error = None;
                state.station = Some(target.station.clone());
                state.batch_id = target.batch_id.clone();
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                let snapshot = state.clone();
                drop(state);
                self.record_history(&track, snapshot.station.as_deref(), &snapshot.owner);
                self.publish(snapshot.clone());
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

    /// Fetches the next radio batch and starts its first track.
    fn continue_wave(
        &self,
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
        let batch = self
            .music
            .handle("wave", &json!({ "station": station, "queue": last_id }));

        let (mut tracks, batch_id) = match batch {
            Ok(data) => {
                let tracks: Vec<MediaTrack> = data
                    .get("tracks")
                    .and_then(|value| serde_json::from_value(value.clone()).ok())
                    .unwrap_or_default();
                let batch_id = data
                    .get("batchId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                (tracks, batch_id)
            }
            Err(err) => {
                return self.fail(start, err.message);
            }
        };
        // The batch comes straight from the radio service, which does not know
        // the account likes. Copy them so the player bar shows the right state.
        let liked = self.liked_ids();
        if !liked.is_empty() {
            for track in &mut tracks {
                track.liked = liked.iter().any(|id| id == &track.id);
            }
        }
        let Some(first) = tracks.first().cloned() else {
            return self.fail(start, "the wave returned no tracks".to_string());
        };
        let resolved = self.music.stream_url(&first.id);

        let mut state = self.lock();
        // Another play/stop happened while the batch was loading.
        if state.revision != start.revision {
            return state.clone();
        }
        match resolved {
            Ok((url, preview)) => {
                if let Some(previous) = start.track.as_ref() {
                    if let Some(kind) = reason_kind(reason) {
                        self.report(
                            station,
                            kind,
                            Some(&previous.id),
                            start.batch_id.as_deref(),
                            played_seconds,
                        );
                    }
                }
                state.queue = tracks;
                state.index = 0;
                state.track = Some(first.clone());
                state.url = Some(url);
                state.playing = true;
                state.preview = preview;
                state.error = None;
                state.station = Some(station.to_string());
                state.batch_id = batch_id;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                let snapshot = state.clone();
                drop(state);
                if let Some(checkpoint) = WaveCheckpoint::from_state(start) {
                    Self::push_checkpoint(&mut self.back_stack(), checkpoint);
                }
                self.record_history(
                    snapshot.track.as_ref().unwrap_or(&first),
                    snapshot.station.as_deref(),
                    &snapshot.owner,
                );
                self.report(
                    station,
                    "trackStarted",
                    Some(&first.id),
                    snapshot.batch_id.as_deref(),
                    None,
                );
                self.publish(snapshot.clone());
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

    /// Moves inside the already known queue, wrapping at the edges.
    fn move_within(
        &self,
        start: &MediaState,
        delta: i32,
        reason: StepReason,
        played_seconds: Option<i64>,
    ) -> MediaState {
        let len = start.queue.len() as i32;
        let next = (start.index as i32 + delta).rem_euclid(len.max(1)) as usize;
        let track = start.queue[next].clone();
        let resolved = self.music.stream_url(&track.id);

        let mut state = self.lock();
        // The queue may have been replaced while the URL was resolved.
        if state.revision != start.revision || state.queue.len() != start.queue.len() {
            return state.clone();
        }
        match resolved {
            Ok((url, preview)) => {
                if let (Some(station), Some(previous)) =
                    (state.station.clone(), start.track.as_ref())
                {
                    if let Some(kind) = reason_kind(reason) {
                        self.report(
                            &station,
                            kind,
                            Some(&previous.id),
                            state.batch_id.as_deref(),
                            played_seconds,
                        );
                    }
                }
                state.index = next;
                state.track = Some(track.clone());
                state.url = Some(url);
                state.playing = true;
                state.preview = preview;
                state.error = None;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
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
    pub fn jump(&self, index: usize) -> MediaState {
        let start = self.snapshot();
        if start.queue.is_empty() {
            return start;
        }
        let index = index.min(start.queue.len() - 1);
        let mut track = start.queue[index].clone();
        let mut queue = start.queue.clone();
        self.apply_cached_likes(&mut track, &mut queue);
        let resolved = self.music.stream_url(&track.id);

        let mut state = self.lock();
        if state.revision != start.revision {
            return state.clone();
        }
        match resolved {
            Ok((url, preview)) => {
                if let (Some(station), Some(previous)) =
                    (state.station.clone(), start.track.as_ref())
                {
                    if previous.id != track.id {
                        self.report(
                            &station,
                            "skip",
                            Some(&previous.id),
                            state.batch_id.as_deref(),
                            None,
                        );
                    }
                }
                state.queue = queue;
                state.index = index;
                state.track = Some(track.clone());
                state.url = Some(url);
                state.playing = true;
                state.preview = preview;
                state.error = None;
                state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
                let snapshot = state.clone();
                drop(state);
                self.record_history(&track, snapshot.station.as_deref(), &snapshot.owner);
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
    pub fn remove_at(&self, index: usize) -> MediaState {
        let start = self.snapshot();
        if index >= start.queue.len() {
            return start;
        }
        let current_id = start.track.as_ref().map(|track| track.id.clone());
        let mut queue = start.queue.clone();
        queue.remove(index);
        let new_index = current_id
            .as_ref()
            .and_then(|id| queue.iter().position(|track| &track.id == id))
            .unwrap_or_else(|| index.min(queue.len().saturating_sub(1)));
        let current_removed = current_id
            .as_ref()
            .map(|id| !queue.iter().any(|track| &track.id == id))
            .unwrap_or(false);
        {
            let mut state = self.lock();
            if state.revision != start.revision {
                return state.clone();
            }
            state.queue = queue.clone();
            state.index = new_index;
            state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
            let snapshot = state.clone();
            drop(state);
            self.publish(snapshot.clone());
            if !current_removed {
                return snapshot;
            }
        }
        if queue.is_empty() {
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
        let mut queue = start.queue.clone();
        let item = queue.remove(from);
        queue.insert(to, item);
        let current_id = start.track.as_ref().map(|track| track.id.clone());
        let index = current_id
            .as_ref()
            .and_then(|id| queue.iter().position(|track| &track.id == id))
            .unwrap_or(start.index);
        let mut state = self.lock();
        if state.revision != start.revision {
            return state.clone();
        }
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
        let queue = start.track.clone().into_iter().collect::<Vec<_>>();
        let mut state = self.lock();
        if state.revision != start.revision {
            return state.clone();
        }
        state.queue = queue;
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
