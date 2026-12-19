//! EWO MIX: the personal radio of the host.
//!
//! The module never builds this queue. It only draws the page and sends the
//! listener's feedback; the catalogue search, the taste profile, the history
//! and the balance between familiar recordings and discoveries live here.
//! A twenty-position cycle targets 30/25/25/15/5 percent across providers.
//!
//! Repeats, dislikes and recently played tracks are excluded by recording
//! identity (title plus the credit set), not by the provider identifier: the
//! same song found in two catalogues is still one song.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::core::error::{AppError, AppResult};
use crate::core::logging::Logger;

use super::artist::normalized;
use super::collection::split_artists;
use super::hitmoz::SearchMode;
use super::likes::{LikeRecord, LikeSnapshot, LikeStore};
use super::local_store;
use super::media::MediaTrack;
use super::music::{MusicService, ServiceError, WAVE_STATION};
use super::source::{DRIVEMUSIC_SOURCE, HITMOZ_SOURCE, YANDEX_SOURCE};
use super::track::TrackKey;

/// Station marker of the EWO MIX session.
pub const MIX_STATION: &str = "ewo:mix";
pub const TRACK_WAVE_EMPTY: &str = "track_wave_empty";
pub const MIX_EMPTY: &str = "mix_empty";

const STATE_FILE: &str = "mix.json";
const STATE_VERSION: u32 = 1;
const SHOWN_LIMIT: usize = 200;
const DISLIKE_LIMIT: usize = 500;
const SIGNAL_LIMIT: usize = 200;
const PROFILE_TTL: Duration = Duration::from_secs(300);
const EXTERNAL_VALIDATION_LIMIT: usize = 36;
const EXTERNAL_SEARCH_ARTISTS: usize = 8;
const EXTERNAL_SEARCH_RESULTS: usize = 24;
const DISCOVERY_TTL: Duration = Duration::from_secs(900);
const DISCOVERY_CACHE_LIMIT: usize = 32;
const DAY_MS: i64 = 86_400_000;
const OFFERED_MS: i64 = 6 * 60 * 60 * 1000;

mod discovery;
mod selection;
use selection::compose;

/// Persisted listening memory of EWO MIX.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MixState {
    #[serde(default)]
    version: u32,
    /// Tracks the listener rejected. Kept until the dislike is undone.
    #[serde(default)]
    dislikes: Vec<MixEntry>,
    /// Recently built batch rows, newest first. A track that was already shown
    /// is not offered again while it stays inside this window.
    #[serde(default)]
    shown: Vec<MixEntry>,
    #[serde(default)]
    played: Vec<MixEntry>,
    /// Recent full plays and quick skips. They nudge the artist weights without
    /// changing the account likes.
    #[serde(default)]
    signals: Vec<MixSignal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MixEntry {
    key: TrackKey,
    title: String,
    #[serde(default)]
    artists: Vec<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    isrc: Option<String>,
    #[serde(default)]
    duration_ms: Option<i64>,
    #[serde(default)]
    at: i64,
}

impl MixEntry {
    fn from_track(track: &MediaTrack) -> Self {
        Self {
            key: track.key(),
            title: track.title.clone(),
            artists: track.artists.clone(),
            version: track.version.clone(),
            isrc: track.isrc.clone(),
            duration_ms: track.duration_ms,
            at: now_ms(),
        }
    }

    fn matches(&self, track: &MediaTrack) -> bool {
        let key = track.key();
        if self.key == key {
            return true;
        }
        let version = |version: Option<&str>| normalized(version.unwrap_or_default());
        if version(self.version.as_deref()) != version(track.version.as_deref()) {
            return false;
        }
        if let (Some(left), Some(right)) = (self.isrc.as_deref(), track.isrc.as_deref()) {
            return left.eq_ignore_ascii_case(right);
        }
        if matches!((self.duration_ms, track.duration_ms), (Some(left), Some(right))
            if left > 0 && right > 0 && left.abs_diff(right) > 3_000)
        {
            return false;
        }
        let title = normalized(&self.title);
        if title.is_empty() || title != normalized(&track.title) {
            return false;
        }
        let left = credits(&self.artists);
        let right = credits(&track.artists);
        if left.is_empty() || right.is_empty() {
            return false;
        }
        // Some catalogues omit featured artists. Require closely matching
        // durations before accepting incomplete credits across providers.
        left == right
            || (self.key.source() != key.source()
                && matches!((self.duration_ms, track.duration_ms), (Some(a), Some(b))
                    if a > 0 && b > 0 && a.abs_diff(b) <= 1_000)
                && (left.iter().all(|name| right.contains(name))
                    || right.iter().all(|name| left.contains(name))))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MixSignal {
    title: String,
    #[serde(default)]
    artists: Vec<String>,
    #[serde(default)]
    genres: Vec<String>,
    /// `finished` is a full play, `skip` is a quick skip.
    kind: String,
    #[serde(default)]
    at: i64,
}

/// Taste profile, rebuilt at most once per [`PROFILE_TTL`].
#[derive(Clone)]
struct Profile {
    /// Most important artists, highest weight first.
    artists: Vec<(String, f64)>,
    genre_weights: HashMap<String, f64>,
    artist_ids: HashMap<String, String>,
    yandex_known: Vec<MediaTrack>,
    external_known: Vec<MediaTrack>,
    yandex_likes: HashSet<String>,
}

impl Profile {
    fn weight(&self, artist: &str) -> f64 {
        let artist = normalized(artist);
        self.artists
            .iter()
            .find(|(name, _)| normalized(name) == artist)
            .map(|(_, weight)| *weight)
            .unwrap_or(0.0)
    }

    fn score(&self, track: &MediaTrack) -> f64 {
        let artist = track
            .artists
            .iter()
            .map(|name| self.weight(name))
            .reduce(f64::max)
            .unwrap_or_default();
        let genre = track
            .genres
            .iter()
            .filter_map(|name| self.genre_weights.get(&normalized(name)))
            .copied()
            .reduce(f64::max)
            .unwrap_or_default();
        artist.clamp(-3.0, 5.0) + genre.clamp(-2.0, 3.0) * 0.6
    }
}

#[derive(Clone)]
struct Seed {
    artist: String,
    genres: Vec<String>,
    affinity: f64,
}

type DiscoveryCache = HashMap<String, (Instant, Vec<Seed>)>;

/// Personal radio that mixes the Yandex account with the external catalogues.
pub struct MixService {
    music: Arc<MusicService>,
    likes: Arc<LikeStore>,
    favorite_artists: Option<Arc<super::favorite_artists::FavoriteArtists>>,
    playlists: Option<Arc<super::local_playlists::LocalPlaylists>>,
    deezer: std::sync::OnceLock<Option<super::deezer::Deezer>>,
    workers: Arc<std::sync::atomic::AtomicUsize>,
    path: PathBuf,
    state: Mutex<MixState>,
    profile: Mutex<Option<(Instant, Arc<Profile>)>>,
    profile_revision: AtomicU64,
    discovery: Mutex<DiscoveryCache>,
    /// Serializes batch builders so a prefetch and a manual step never hammer
    /// the catalogues at the same time.
    wave_cursor: Mutex<Option<String>>,
    counter: AtomicU64,
    logger: Option<Arc<Logger>>,
}

impl MixService {
    pub fn open(root: PathBuf, music: Arc<MusicService>, likes: Arc<LikeStore>) -> AppResult<Self> {
        let path = root.join(STATE_FILE);
        let mut state: MixState = local_store::load(&path)
            .map_err(AppError::Config)?
            .unwrap_or_default();
        sanitize(&mut state);
        Ok(Self {
            music,
            likes,
            favorite_artists: None,
            playlists: None,
            deezer: Default::default(),
            workers: Default::default(),
            path,
            state: Mutex::new(state),
            profile: Mutex::new(None),
            profile_revision: AtomicU64::new(0),
            discovery: Mutex::new(HashMap::new()),
            wave_cursor: Mutex::new(None),
            counter: AtomicU64::new(0),
            logger: None,
        })
    }

    pub fn with_logger(mut self, logger: Arc<Logger>) -> Self {
        self.logger = Some(logger);
        self
    }

    pub fn with_favorite_artists(
        mut self,
        store: Arc<super::favorite_artists::FavoriteArtists>,
    ) -> Self {
        self.favorite_artists = Some(store);
        self
    }

    pub fn with_playlists(mut self, store: Arc<super::local_playlists::LocalPlaylists>) -> Self {
        self.playlists = Some(store);
        self
    }

    fn state(&self) -> MutexGuard<'_, MixState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn save(&self, state: &MixState) {
        // A failed write must not stop playback: the next change tries again.
        let _ = local_store::save(&self.path, state, "the EWO MIX state");
    }

    fn invalidate_profile(&self) {
        self.profile_revision.fetch_add(1, Ordering::Relaxed);
        *self
            .profile
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    fn profile(&self) -> Arc<Profile> {
        {
            let cache = self
                .profile
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((at, profile)) = cache.as_ref() {
                if at.elapsed() < PROFILE_TTL {
                    return profile.clone();
                }
            }
        }
        let revision = self.profile_revision.load(Ordering::Relaxed);
        let built = Arc::new(self.build_profile());
        let mut cache = self
            .profile
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.profile_revision.load(Ordering::Relaxed) == revision {
            *cache = Some((Instant::now(), built.clone()));
        }
        built
    }

    fn build_profile(&self) -> Profile {
        let mut weights = HashMap::new();
        let mut genre_weights = HashMap::new();
        let mut artist_ids = HashMap::new();
        let local_likes = self.likes.list();
        let mut yandex_known = Vec::new();
        let mut yandex_likes = HashSet::new();
        if let Ok(data) = self.music.mix_likes() {
            yandex_likes.extend(string_list(data.get("ids")));
            if let Some(tracks) = data.get("tracks").and_then(Value::as_array) {
                for (index, value) in tracks.iter().enumerate() {
                    let Some(mut track) = media_from_music_track(value) else {
                        continue;
                    };
                    let weight = like_weight(index);
                    add_artists(&mut weights, &track.artists, weight);
                    add_genres(&mut genre_weights, &track.genres, weight);
                    for (name, id) in track.artists.iter().zip(&track.artist_ids) {
                        if !id.is_empty() {
                            artist_ids
                                .entry(normalized(name))
                                .or_insert_with(|| id.clone());
                        }
                    }
                    track.liked = true;
                    if track.available {
                        yandex_known.push(track);
                    }
                }
            }
        }

        let mut external_known = Vec::new();
        for (index, record) in local_likes.iter().enumerate() {
            let Some(track) = media_from_like(record) else {
                continue;
            };
            let weight = like_weight(index);
            add_artists(&mut weights, &track.artists, weight);
            add_genres(&mut genre_weights, &track.genres, weight);
            if track.available && is_external(&track) {
                external_known.push(track);
            }
        }

        let mut artists: Vec<(String, f64)> = weights.into_values().collect();
        artists.sort_by(|left, right| right.1.total_cmp(&left.1));

        Profile {
            artists,
            genre_weights,
            artist_ids,
            yandex_known,
            external_known,
            yandex_likes,
        }
    }

    /// Builds one batch. The player records it as shown after accepting it.
    pub fn next_batch(
        self: &Arc<Self>,
        count: usize,
        exclude: &[TrackKey],
        anchor: Option<&MediaTrack>,
        artist: Option<&ewo_music_core::FavoriteArtist>,
    ) -> Result<Vec<MediaTrack>, ServiceError> {
        let service = self.clone();
        let args = (exclude.to_vec(), anchor.cloned(), artist.cloned());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let _ = std::thread::Builder::new()
            .name("mix-batch".into())
            .spawn(move || {
                let result = service.build_batch(count, &args.0, args.1.as_ref(), args.2.as_ref());
                let _ = tx.send(result);
            });
        let result = rx.recv_timeout(Duration::from_secs(16));
        if let Ok(Ok(batch)) = result {
            return Ok(batch);
        }
        // The fallback never waits for a catalogue and keeps the seed and exclusions.
        let cached = self
            .profile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, p)| p.clone());
        let mut known = cached
            .filter(|_| self.music.has_yandex_session())
            .map(|p| p.yandex_known.clone())
            .unwrap_or_default();
        known.extend(
            self.likes
                .list()
                .iter()
                .filter_map(media_from_like)
                .filter(is_external),
        );
        let origin = anchor.map(MixEntry::from_track);
        let state = self.state();
        let now = now_ms();
        let recent: Vec<_> = state
            .shown
            .iter()
            .filter(|e| now.saturating_sub(e.at) < OFFERED_MS)
            .chain(
                state
                    .played
                    .iter()
                    .filter(|e| now.saturating_sub(e.at) < 3 * DAY_MS),
            )
            .cloned()
            .collect();
        let filter = Filter {
            excluded: exclude.iter().cloned().collect(),
            shown: &recent,
            dislikes: &state.dislikes,
        };
        known.retain(|t| {
            filter.allows(t)
                && !origin.as_ref().is_some_and(|e| e.matches(t))
                && artist.is_none_or(|a| {
                    t.artists
                        .iter()
                        .any(|n| normalized(n) == normalized(&a.name))
                })
                && anchor.is_none_or(|a| {
                    t.artists
                        .iter()
                        .any(|n| a.artists.iter().any(|m| normalized(n) == normalized(m)))
                })
        });
        drop(state);
        let batch = compose(
            [known, vec![], vec![], vec![], vec![]],
            count.clamp(1, 30),
            exclude.len(),
        );
        if !batch.is_empty() {
            return Ok(batch);
        }
        result.unwrap_or_else(|_| {
            Err(ServiceError::new(
                if anchor.is_some() || artist.is_some() {
                    TRACK_WAVE_EMPTY
                } else {
                    MIX_EMPTY
                },
                "No playable recommendations found",
            ))
        })
    }

    fn build_batch(
        &self,
        count: usize,
        exclude: &[TrackKey],
        anchor: Option<&MediaTrack>,
        artist: Option<&ewo_music_core::FavoriteArtist>,
    ) -> Result<Vec<MediaTrack>, ServiceError> {
        let started = Instant::now();
        let count = count.clamp(1, 30);
        let mut cursor = self
            .wave_cursor
            .try_lock()
            .map_err(|_| ServiceError::new(MIX_EMPTY, "Mix is already being prepared"))?;
        let collection = self.profile();
        let mut profile = (*collection).clone();
        if let Some(store) = &self.playlists {
            let mut seen = HashSet::new();
            let mut weights = HashMap::new();
            for item in store.list().into_iter().flat_map(|list| list.items) {
                if seen.insert(item.key) {
                    add_artists(&mut weights, &split_artists(&item.snapshot.artist), 0.6);
                }
            }
            for (name, weight) in &mut profile.artists {
                if let Some((_, boost)) = weights.remove(&normalized(name)) {
                    *weight += boost.min(2.0);
                }
            }
            profile
                .artists
                .extend(weights.into_values().map(|(name, w)| (name, w.min(2.0))));
        }
        if let Some(store) = &self.favorite_artists {
            for artist in store.list() {
                if let ewo_music_core::ArtistKey::Yandex(id) = artist.key {
                    profile.artist_ids.insert(normalized(&artist.name), id);
                }
                if let Some((_, weight)) = profile
                    .artists
                    .iter_mut()
                    .find(|(name, _)| normalized(name) == normalized(&artist.name))
                {
                    *weight += 2.0;
                } else {
                    profile.artists.push((artist.name, 2.0));
                }
            }
        }
        let (shown, dislikes) = {
            let state = self.state();
            let now = now_ms();
            apply_signals(&mut profile, &state.signals, now);
            let shown: Vec<_> = state
                .shown
                .iter()
                .filter(|entry| now.saturating_sub(entry.at) < OFFERED_MS)
                .chain(
                    state
                        .played
                        .iter()
                        .filter(|entry| now.saturating_sub(entry.at) < 3 * DAY_MS),
                )
                .cloned()
                .collect();
            (shown, state.dislikes.clone())
        };
        let filter = Filter {
            excluded: exclude.iter().cloned().collect(),
            shown: &shown,
            dislikes: &dislikes,
        };

        let mut rng = Rng::new(self.next_seed());
        let mut yandex_known = filter_tracks(profile.yandex_known.clone(), true, &filter);
        let mut external_known = filter_tracks(profile.external_known.clone(), false, &filter);
        let (wave, seeds) = if let Some(anchor) = anchor {
            let (wave, seeds) = self.track_candidates(anchor, exclude, &filter);
            let names: HashSet<_> = seeds.iter().map(|seed| normalized(&seed.artist)).collect();
            let related = |track: &MediaTrack| {
                track
                    .artists
                    .iter()
                    .any(|artist| names.contains(&normalized(artist)))
            };
            yandex_known.retain(related);
            external_known.retain(related);
            (wave, seeds)
        } else if let Some(artist) = artist {
            let (tracks, seeds) = self.artist_candidates(artist, exclude);
            yandex_known.clear();
            external_known.clear();
            (tracks, seeds)
        } else {
            let mut wave = self.yandex_wave(cursor.as_deref());
            if wave.is_empty() && cursor.is_some() {
                wave = self.yandex_wave(None);
            }
            *cursor = wave.last().map(|track| track.id.clone());
            let seeds = self.seed_artists(&collection, &profile, &wave);
            (wave, seeds)
        };
        let anchor_entry = anchor.map(MixEntry::from_track);
        let (liked_wave, mut yandex_new): (Vec<_>, Vec<_>) = filter_tracks(wave, true, &filter)
            .into_iter()
            .partition(|track| profile.yandex_likes.contains(&track.id));
        let mut known_ids: HashSet<_> = yandex_known.iter().map(MediaTrack::key).collect();
        yandex_known.extend(liked_wave.into_iter().filter_map(|mut track| {
            track.liked = true;
            known_ids.insert(track.key()).then_some(track)
        }));
        // Public search can provide useful seeds even when its audio is preview-only.
        // Keep those seeds, but never let guest previews take playable slots.
        if !self.music.has_yandex_session() {
            yandex_known.clear();
            yandex_new.clear();
        }
        let (mut found, search_errors) = self.external_search(&profile, &seeds);
        for seed in &seeds {
            found.extend(self.music.recovered_for_mix(&seed.artist, 4));
        }
        let found_counts = source_counts(&found);
        let mut external_new = filter_tracks(found, false, &filter);
        external_new.retain(|track| !self.likes.contains(&track.key()));

        rank_by_taste(&mut yandex_known, &profile, &mut rng);
        rank_by_taste(&mut external_known, &profile, &mut rng);
        rank_by_taste(&mut yandex_new, &profile, &mut rng);

        let external_pool = interleave(
            alternate_catalogs(external_known),
            alternate_catalogs(diversify_artists(external_new)),
        );
        let eligible = source_counts(external_pool.iter().map(|(_, track)| track));
        let (external, checked) = self.validate(external_pool, count);
        let playable = source_counts(external.iter().map(|(_, track)| track));
        let mut external_known = Vec::new();
        let mut external_new = Vec::new();
        for (familiar, track) in external {
            if familiar {
                external_known.push(track);
            } else {
                external_new.push(track);
            }
        }

        let current_dislikes = self.state().dislikes.clone();
        let mut groups: [Vec<MediaTrack>; 5] = Default::default();
        for track in interleave(yandex_known, external_known)
            .into_iter()
            .chain(interleave(yandex_new, external_new))
            .map(|(_, track)| track)
        {
            if current_dislikes.iter().any(|entry| entry.matches(&track))
                || anchor_entry
                    .as_ref()
                    .is_some_and(|entry| entry.matches(&track))
            {
                continue;
            }
            let category = selection::category(&track, &profile, &seeds);
            groups[category].push(track);
        }
        let mut picked = compose(groups, count, exclude.len());
        if let Some(previous) = exclude
            .last()
            .and_then(|key| shown.iter().find(|e| &e.key == key))
        {
            separate_batches(&previous.artists, &mut picked);
        }
        if let Some(logger) = &self.logger {
            let discoveries = picked
                .iter()
                .filter(|track| {
                    !track.liked
                        && track
                            .artists
                            .iter()
                            .any(|artist| collection.weight(artist) == 0.0)
                })
                .count();
            logger.debug("ewo.mix", format!(
                "batch {} ms; [Yandex, HitMoz, DriveMusic] external search errors {search_errors:?}, found {found_counts:?}, eligible {eligible:?}, checked {checked:?}, playable {playable:?}, selected {:?}; liked {}, new {}, tracks with artists outside likes {discoveries}",
                started.elapsed().as_millis(), source_counts(&picked),
                picked.iter().filter(|track| track.liked).count(), picked.iter().filter(|track| !track.liked).count(),
            ));
        }
        if picked.is_empty() {
            return Err(ServiceError::new(
                if anchor.is_some() || artist.is_some() {
                    TRACK_WAVE_EMPTY
                } else {
                    MIX_EMPTY
                },
                "No playable recommendations found",
            ));
        }
        Ok(picked)
    }

    /// Remembers tracks accepted into the queue or recently played elsewhere.
    pub fn note_shown(&self, tracks: &[MediaTrack]) {
        if tracks.is_empty() {
            return;
        }
        let mut state = self.state();
        for track in tracks.iter().rev() {
            state.shown.retain(|entry| !entry.matches(track));
            state.shown.insert(0, MixEntry::from_track(track));
        }
        state.shown.truncate(SHOWN_LIMIT);
        self.save(&state);
    }

    /// Rejects the recording across sources without penalizing its artists.
    pub fn dislike(&self, track: &MediaTrack) {
        let mut state = self.state();
        state.dislikes.retain(|entry| !entry.matches(track));
        state.dislikes.insert(0, MixEntry::from_track(track));
        state.dislikes.truncate(DISLIKE_LIMIT);
        self.save(&state);
    }

    pub fn undo_dislike(&self, track: &MediaTrack) {
        let mut state = self.state();
        let before = state.dislikes.len();
        state.dislikes.retain(|entry| !entry.matches(track));
        let changed = state.dislikes.len() != before;
        if changed {
            self.save(&state);
        }
    }

    pub fn is_disliked(&self, track: &MediaTrack) -> bool {
        self.state()
            .dislikes
            .iter()
            .any(|entry| entry.matches(track))
    }

    /// Records measured listening separately from tracks offered in the queue.
    pub fn note_signal(&self, track: &MediaTrack, kind: &str) {
        if !matches!(kind, "finished" | "partial" | "skip") {
            return;
        }
        {
            let mut state = self.state();
            if state.dislikes.iter().any(|entry| entry.matches(track)) {
                return;
            }
            if kind != "skip" {
                state.played.retain(|entry| !entry.matches(track));
                state.played.insert(0, MixEntry::from_track(track));
                state.played.truncate(SHOWN_LIMIT);
            }
            state.signals.insert(
                0,
                MixSignal {
                    title: track.title.clone(),
                    artists: track.artists.clone(),
                    genres: track.genres.clone(),
                    kind: kind.to_string(),
                    at: now_ms(),
                },
            );
            state.signals.truncate(SIGNAL_LIMIT);
            self.save(&state);
        }
    }

    /// A like changed the profile right away, without waiting for the TTL.
    pub fn note_like(&self) {
        self.invalidate_profile();
    }

    fn next_seed(&self) -> u64 {
        let counter = self.counter.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos() as u64)
            .unwrap_or(0);
        nanos ^ counter.wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }

    fn yandex_wave(&self, cursor: Option<&str>) -> Vec<MediaTrack> {
        let Ok(data) = self
            .music
            .handle("wave", &json!({ "station": WAVE_STATION, "queue": cursor }))
        else {
            return Vec::new();
        };
        tracks_from_response(&data)
    }

    fn track_candidates(
        &self,
        anchor: &MediaTrack,
        exclude: &[TrackKey],
        filter: &Filter<'_>,
    ) -> (Vec<MediaTrack>, Vec<Seed>) {
        let recovered = if anchor.artists.is_empty() && anchor.source == HITMOZ_SOURCE {
            self.music
                .hitmoz()
                .and_then(|catalog| catalog.track(&anchor.id).ok())
                .and_then(|metadata| {
                    let artists = split_artists(&metadata.artist);
                    (!artists.is_empty()).then(|| MediaTrack {
                        artists,
                        ..anchor.clone()
                    })
                })
        } else {
            None
        };
        let anchor = recovered.as_ref().unwrap_or(anchor);
        let query = format!("{} {}", anchor.artists.join(", "), anchor.title);
        let entry = MixEntry::from_track(anchor);
        let mut results = if anchor.source == YANDEX_SOURCE {
            Vec::new()
        } else {
            self.music
                .handle("search", &json!({"query": query, "type": "track"}))
                .map(|data| tracks_from_response(&data))
                .unwrap_or_default()
        };
        if anchor.source != YANDEX_SOURCE
            && match_wave_seed(anchor, &results).is_none()
            && !anchor.artists.is_empty()
        {
            if let Ok(data) = self
                .music
                .handle("search", &json!({"query": anchor.title, "type": "track"}))
            {
                results = tracks_from_response(&data);
            }
        }
        let matched = if anchor.source == YANDEX_SOURCE {
            Some(anchor)
        } else {
            match_wave_seed(anchor, &results)
        };
        let mut wave = matched
            .as_ref()
            .and_then(|track| {
                let cursor = exclude
                    .iter()
                    .rev()
                    .find(|key| key.is_source(YANDEX_SOURCE))
                    .map(TrackKey::track_id);
                self.music
                    .handle(
                        "wave",
                        &json!({"station": format!("track:{}", track.id), "queue": cursor}),
                    )
                    .ok()
            })
            .map(|data| tracks_from_response(&data))
            .unwrap_or_default();

        let seed_track = matched
            .filter(|_| anchor.artists.is_empty())
            .unwrap_or(anchor);
        let mut seeds = seeds_from_tracks(std::slice::from_ref(seed_track), 4.0);
        let related = seed_track.artists.first().map_or_else(Vec::new, |artist| {
            self.related_seeds(
                artist,
                matched
                    .as_ref()
                    .and_then(|track| track.artist_ids.first())
                    .map(String::as_str),
            )
        });
        let wave_seeds = seeds_from_tracks(&wave, 2.0);
        let mut related = related.into_iter();
        let mut wave_seeds = wave_seeds.into_iter();
        seeds.extend(related.next());
        seeds.extend(wave_seeds.next());
        seeds.extend(related);
        seeds.extend(wave_seeds);
        let mut seen = HashSet::new();
        seeds
            .retain(|seed| !seed.artist.trim().is_empty() && seen.insert(normalized(&seed.artist)));
        seeds.truncate(EXTERNAL_SEARCH_ARTISTS);
        let matched_entry = matched.map(MixEntry::from_track);
        let is_seed = |track: &MediaTrack| {
            entry.matches(track)
                || matched_entry
                    .as_ref()
                    .is_some_and(|seed| seed.matches(track))
        };
        wave.retain(|track| !is_seed(track));
        if wave
            .iter()
            .filter(|track| filter.allows(track))
            .take(4)
            .count()
            < 4
        {
            wave.extend(self.search_artists(&seeds));
        }
        wave.retain(|track| !is_seed(track));
        if wave
            .iter()
            .filter(|track| filter.allows(track))
            .take(4)
            .count()
            < 4
        {
            let genre = matched
                .and_then(|track| track.genres.first())
                .or_else(|| anchor.genres.first());
            if let Some(genre) = genre {
                if let Ok(data) = self
                    .music
                    .handle("wave", &json!({"station": format!("genre:{genre}")}))
                {
                    let tracks = tracks_from_response(&data);
                    if seeds.len() < EXTERNAL_SEARCH_ARTISTS {
                        seeds.extend(
                            seeds_from_tracks(&tracks, 1.0)
                                .into_iter()
                                .filter(|seed| seen.insert(normalized(&seed.artist)))
                                .take(EXTERNAL_SEARCH_ARTISTS - seeds.len()),
                        );
                    }
                    wave.extend(tracks.into_iter().filter(|track| !is_seed(track)));
                }
            }
        }
        (wave, seeds)
    }

    fn artist_candidates(
        &self,
        artist: &ewo_music_core::FavoriteArtist,
        exclude: &[TrackKey],
    ) -> (Vec<MediaTrack>, Vec<Seed>) {
        let id = match &artist.key {
            ewo_music_core::ArtistKey::Yandex(id) => Some(id.as_str()),
            ewo_music_core::ArtistKey::MusicBrainz(_) => None,
        };
        let cursor = exclude
            .iter()
            .rev()
            .find(|key| key.is_source(YANDEX_SOURCE))
            .map(TrackKey::track_id);
        let mut wave = id
            .and_then(|id| {
                self.music
                    .handle(
                        "wave",
                        &json!({"station": format!("artist:{id}"), "queue": cursor}),
                    )
                    .ok()
            })
            .map(|data| tracks_from_response(&data))
            .unwrap_or_default();
        let mut seeds = vec![Seed {
            artist: artist.name.clone(),
            genres: Vec::new(),
            affinity: 4.0,
        }];
        seeds.extend(self.related_seeds(&artist.name, id));
        seeds.extend(seeds_from_tracks(&wave, 2.0));
        let mut seen = HashSet::new();
        seeds
            .retain(|seed| !seed.artist.trim().is_empty() && seen.insert(normalized(&seed.artist)));
        seeds.truncate(EXTERNAL_SEARCH_ARTISTS);
        if wave.len() < 4 {
            wave.extend(self.search_artists(&seeds));
        }
        (wave, seeds)
    }

    fn search_artists(&self, seeds: &[Seed]) -> Vec<MediaTrack> {
        std::thread::scope(|scope| {
            let searches: Vec<_> = seeds
                .iter()
                .map(|seed| {
                    scope.spawn(|| {
                        self.music
                            .handle("search", &json!({"query": seed.artist, "type": "track"}))
                            .map(|data| tracks_from_response(&data))
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|track| {
                                track
                                    .artists
                                    .iter()
                                    .any(|artist| normalized(artist) == normalized(&seed.artist))
                            })
                            .take(10)
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            searches
                .into_iter()
                .flat_map(|search| search.join().unwrap_or_default())
                .collect()
        })
    }

    fn yandex_related(&self, name: &str, id: Option<&str>) -> Vec<Seed> {
        let name_key = normalized(name);
        let key = id.map_or_else(
            || format!("artist-name:{name_key}"),
            |id| format!("artist:{id}"),
        );
        self.cached_discovery(key, || {
            let resolved;
            let id = if let Some(id) = id {
                id
            } else {
                let result = self
                    .music
                    .handle("search", &json!({"query": name, "type": "artist"}))?;
                let matches: HashSet<_> = result
                    .get("artists")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|artist| {
                        artist
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| normalized(name) == name_key)
                    })
                    .filter_map(|artist| artist.get("id").and_then(Value::as_str))
                    .collect();
                if matches.len() != 1 {
                    return Ok(Vec::new());
                }
                resolved = matches.into_iter().next().unwrap_or_default().to_string();
                &resolved
            };
            Ok(self
                .music
                .related_artists(id)?
                .into_iter()
                .map(|artist| Seed {
                    artist: artist.name,
                    genres: artist.genres,
                    affinity: 2.5,
                })
                .collect())
        })
    }

    fn seed_artists(
        &self,
        collection: &Profile,
        profile: &Profile,
        wave: &[MediaTrack],
    ) -> Vec<Seed> {
        let mut rng = Rng::new(self.next_seed());
        let mut favorites = profile
            .artists
            .iter()
            .filter(|(_, weight)| *weight > 0.0)
            .collect::<Vec<_>>();
        favorites.sort_by(|left, right| right.1.total_cmp(&left.1));
        favorites.truncate(12);
        rng.shuffle(&mut favorites);
        // Rotate among collection favorites, giving recent listening a small say.
        favorites.sort_by_cached_key(|(artist, weight)| {
            std::cmp::Reverse(((*weight - collection.weight(artist)) * 2.0).round() as i64)
        });
        let favorite = favorites
            .get(rng.below(favorites.len().min(3)))
            .map(|(artist, _)| Seed {
                artist: artist.clone(),
                genres: Vec::new(),
                affinity: 0.0,
            });
        let mut genres: Vec<_> = profile
            .genre_weights
            .iter()
            .filter(|(_, weight)| **weight > 0.0)
            .collect();
        genres.sort_by(|a, b| b.1.total_cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let genre = genres
            .get(rng.below(genres.len().min(5)))
            .map(|(name, _)| name.as_str());
        let (mut related, mut genre_artists) = std::thread::scope(|scope| {
            let related = scope.spawn(|| {
                favorite.as_ref().map_or_else(Vec::new, |seed| {
                    let id = profile
                        .artist_ids
                        .get(&normalized(&seed.artist))
                        .map(String::as_str);
                    self.related_seeds(&seed.artist, id)
                })
            });
            let genre_artists = genre.map_or_else(Vec::new, |genre| {
                let station = format!("genre:{genre}");
                self.cached_discovery(station.clone(), || {
                    let data = self.music.handle("wave", &json!({"station": station}))?;
                    let mut seeds = seeds_from_tracks(&tracks_from_response(&data), 2.0);
                    for seed in &mut seeds {
                        seed.genres.push(genre.to_string());
                    }
                    Ok(seeds)
                })
            });
            (related.join().unwrap_or_default(), genre_artists)
        });
        let mut exploration = seeds_from_tracks(wave, 0.5);
        let is_discovery = |seed: &Seed| {
            profile.weight(&seed.artist) <= 0.0 && profile.weight(&seed.artist) >= -0.5
        };
        for pool in [&mut related, &mut genre_artists, &mut exploration] {
            pool.retain(is_discovery);
            rng.shuffle(pool);
        }
        let mut seen = HashSet::new();
        let favored = favorites.into_iter().map(|(artist, _)| Seed {
            artist: artist.clone(),
            genres: Vec::new(),
            affinity: 0.0,
        });
        let priority = favorite
            .into_iter()
            .chain(related.drain(..related.len().min(1)))
            .chain(genre_artists.drain(..genre_artists.len().min(1)))
            .chain(exploration.drain(..exploration.len().min(1)))
            .collect::<Vec<_>>();
        priority
            .into_iter()
            .chain(favored.clone().take(2))
            .chain(related)
            .chain(genre_artists)
            .chain(exploration)
            .chain(favored.skip(2))
            .chain(seeds_from_tracks(wave, 0.5))
            .filter(|seed| !seed.artist.trim().is_empty() && seen.insert(normalized(&seed.artist)))
            .take(EXTERNAL_SEARCH_ARTISTS)
            .collect()
    }

    fn cached_discovery(
        &self,
        key: String,
        fetch: impl FnOnce() -> Result<Vec<Seed>, ServiceError>,
    ) -> Vec<Seed> {
        let mut cache = self
            .discovery
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        cache.retain(|_, (at, _)| at.elapsed() < DISCOVERY_TTL);
        if let Some((_, seeds)) = cache.get(&key) {
            return seeds.clone();
        }
        drop(cache);
        let Ok(seeds) = fetch() else {
            return Vec::new();
        };
        let mut cache = self
            .discovery
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if cache.len() >= DISCOVERY_CACHE_LIMIT {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(key, _)| key.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(key, (Instant::now(), seeds.clone()));
        seeds
    }

    /// Searches the external catalogues by the strongest artists, in parallel.
    fn external_search(&self, profile: &Profile, seeds: &[Seed]) -> (Vec<MediaTrack>, [usize; 3]) {
        let errors = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
        if seeds.is_empty() {
            return (Vec::new(), [0; 3]);
        }
        let collected = Mutex::new(Vec::new());
        let music = &self.music;
        let next = AtomicU64::new(0);
        std::thread::scope(|scope| {
            let next = &next;
            for _ in 0..seeds.len().min(4) {
                let collected = &collected;
                let errors = &errors;
                scope.spawn(move || {
                    while let Some(seed) = seeds.get(next.fetch_add(1, Ordering::Relaxed) as usize)
                    {
                        let mut rows = Vec::new();
                        let drive = scope.spawn(move || {
                            music.drivemusic.search(
                                &seed.artist,
                                SearchMode::Artist,
                                EXTERNAL_SEARCH_RESULTS,
                            )
                        });
                        let hitmoz = music.hitmoz().and_then(|catalog| {
                            catalog
                                .search(&seed.artist, SearchMode::Artist, EXTERNAL_SEARCH_RESULTS)
                                .ok()
                        });
                        if let Some(tracks) = hitmoz {
                            rows.extend(tracks.into_iter().map(|track| MediaTrack {
                                id: track.id,
                                source: track.source,
                                title: track.title,
                                artists: split_artists(&track.artist),
                                album: None,
                                cover_url: track.cover_url,
                                duration_ms: track.duration_ms,
                                ..Default::default()
                            }));
                        } else {
                            errors[1].fetch_add(1, Ordering::Relaxed);
                        }
                        if let Ok(Ok(tracks)) = drive.join() {
                            rows.extend(tracks.into_iter().map(|track| MediaTrack {
                                id: track.id,
                                source: track.source,
                                title: track.title,
                                artists: split_artists(&track.artist),
                                album: None,
                                duration_ms: track.duration_ms,
                                ..Default::default()
                            }));
                        } else {
                            errors[2].fetch_add(1, Ordering::Relaxed);
                        }
                        if !rows.is_empty() {
                            collected
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .push((seed.clone(), rows));
                        }
                    }
                });
            }
        });

        let mut scored: Vec<(f64, MediaTrack)> = collected
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .into_iter()
            .flat_map(|(seed, rows)| {
                rows.into_iter()
                    .enumerate()
                    .filter_map(move |(index, mut track)| {
                        let artist = normalized(&seed.artist);
                        if !track
                            .artists
                            .iter()
                            .any(|credit| normalized(credit) == artist)
                        {
                            return None;
                        }
                        track.genres = seed.genres.clone();
                        let rank = index % EXTERNAL_SEARCH_RESULTS;
                        let score =
                            profile.score(&track) * 0.7 + seed.affinity - rank as f64 * 0.045;
                        Some((score, track))
                    })
            })
            .collect();
        scored.sort_by(|left, right| {
            right
                .0
                .total_cmp(&left.0)
                .then_with(|| left.1.source.cmp(&right.1.source))
                .then_with(|| left.1.id.cmp(&right.1.id))
        });
        let mut seen = HashSet::new();
        scored.retain(|(_, track)| {
            !track.id.is_empty() && track.available && seen.insert(track.key())
        });
        (
            scored.into_iter().map(|(_, track)| track).collect(),
            errors.map(|count| count.into_inner() as usize),
        )
    }
}

/// A candidate was excluded by the listener's own memory.
struct Filter<'a> {
    excluded: HashSet<TrackKey>,
    shown: &'a [MixEntry],
    dislikes: &'a [MixEntry],
}

impl Filter<'_> {
    fn allows(&self, track: &MediaTrack) -> bool {
        if track.id.is_empty() || !track.available || self.excluded.contains(&track.key()) {
            return false;
        }
        if self.dislikes.iter().any(|entry| entry.matches(track)) {
            return false;
        }
        !self.shown.iter().any(|entry| entry.matches(track))
    }
}

fn filter_tracks(tracks: Vec<MediaTrack>, yandex: bool, filter: &Filter<'_>) -> Vec<MediaTrack> {
    let mut seen = HashSet::new();
    tracks
        .into_iter()
        .filter(|track| {
            if (yandex && !track.is_yandex()) || (!yandex && !is_external(track)) {
                return false;
            }
            filter.allows(track) && seen.insert(track.key())
        })
        .collect()
}

fn is_external(track: &MediaTrack) -> bool {
    matches!(track.source.as_str(), HITMOZ_SOURCE | DRIVEMUSIC_SOURCE)
        || super::replacements::Feed::for_source(&track.source).is_some()
}

fn source_counts<'a>(tracks: impl IntoIterator<Item = &'a MediaTrack>) -> [usize; 3] {
    let mut counts = [0; 3];
    for track in tracks {
        match track.source.as_str() {
            YANDEX_SOURCE => counts[0] += 1,
            HITMOZ_SOURCE => counts[1] += 1,
            DRIVEMUSIC_SOURCE => counts[2] += 1,
            _ => {}
        }
    }
    counts
}

fn alternate_catalogs(tracks: Vec<MediaTrack>) -> Vec<MediaTrack> {
    let prefer_hitmoz = tracks
        .first()
        .is_some_and(|track| track.source == HITMOZ_SOURCE);
    let (preferred, other): (Vec<_>, Vec<_>) = tracks
        .into_iter()
        .partition(|track| (track.source == HITMOZ_SOURCE) == prefer_hitmoz);
    let pairs = preferred.len().min(other.len());
    let mut preferred = preferred.into_iter();
    let mut other = other.into_iter();
    let mut ordered = Vec::with_capacity(preferred.len() + other.len());
    for _ in 0..pairs {
        ordered.extend(preferred.next());
        ordered.extend(other.next());
    }
    ordered.extend(preferred);
    ordered.extend(other);
    ordered
}

/// Spend the first stream probes on distinct artists before probing deep cuts.
fn diversify_artists(tracks: Vec<MediaTrack>) -> Vec<MediaTrack> {
    let mut artists = HashSet::new();
    let (mut first, rest): (Vec<_>, Vec<_>) = tracks.into_iter().partition(|track| {
        track
            .artists
            .first()
            .is_none_or(|artist| artists.insert((track.source.clone(), normalized(artist))))
    });
    first.extend(rest);
    first
}

fn interleave(known: Vec<MediaTrack>, new: Vec<MediaTrack>) -> Vec<(bool, MediaTrack)> {
    let mut pool = Vec::new();
    for index in 0..known.len().max(new.len()) {
        if let Some(track) = known.get(index) {
            pool.push((true, track.clone()));
        }
        if let Some(track) = new.get(index) {
            pool.push((false, track.clone()));
        }
    }
    pool
}

fn rank_by_taste(tracks: &mut [MediaTrack], profile: &Profile, rng: &mut Rng) {
    rng.shuffle(tracks);
    tracks.sort_by_cached_key(|track| std::cmp::Reverse((profile.score(track) * 1000.0) as i64));
}

fn separate_batches(previous: &[String], tracks: &mut [MediaTrack]) {
    let distinct = |left: &[String], right: &[String]| {
        !left
            .iter()
            .any(|a| right.iter().any(|b| normalized(a) == normalized(b)))
    };
    if tracks
        .first()
        .is_none_or(|first| distinct(previous, &first.artists))
    {
        return;
    }
    if let Some(index) = (1..tracks.len()).find(|&i| {
        distinct(previous, &tracks[i].artists)
            && distinct(&tracks[i].artists, &tracks[0].artists)
            && tracks
                .get(i + 1)
                .is_none_or(|after| distinct(&tracks[i - 1].artists, &after.artists))
    }) {
        tracks[..=index].rotate_right(1);
    }
}

fn take_from(
    group: &mut Vec<MediaTrack>,
    composer: &mut Composer,
    level: u8,
) -> Option<MediaTrack> {
    let index = group
        .iter()
        .position(|candidate| composer.accepts(candidate, level))?;
    let candidate = group.remove(index);
    composer.add(&candidate);
    Some(candidate)
}

#[derive(Default)]
struct Composer {
    keys: HashSet<TrackKey>,
    recordings: Vec<MixEntry>,
    artists: HashMap<String, usize>,
    albums: HashSet<String>,
    recent_genres: Vec<Vec<String>>,
    last: Vec<String>,
}

impl Composer {
    fn accepts(&self, track: &MediaTrack, level: u8) -> bool {
        if self.keys.contains(&track.key()) {
            return false;
        }
        if self.recordings.iter().any(|entry| entry.matches(track)) {
            return false;
        }
        if level == 0
            && (album_key(track).is_some_and(|album| self.albums.contains(&album))
                || track.genres.iter().any(|genre| {
                    self.recent_genres.len() == 3
                        && self
                            .recent_genres
                            .iter()
                            .all(|genres| genres.contains(&normalized(genre)))
                }))
        {
            return false;
        }
        for artist in &track.artists {
            let name = normalized(artist);
            if name.is_empty() {
                continue;
            }
            if self.artists.get(&name).copied().unwrap_or(0) >= 2 {
                return false;
            }
            if level < 2 && self.last.iter().any(|last| last == &name) {
                return false;
            }
        }
        true
    }

    fn add(&mut self, track: &MediaTrack) {
        self.keys.insert(track.key());
        self.recordings.push(MixEntry::from_track(track));
        if let Some(album) = album_key(track) {
            self.albums.insert(album);
        }
        self.recent_genres.insert(
            0,
            track.genres.iter().map(|genre| normalized(genre)).collect(),
        );
        self.recent_genres.truncate(3);
        let mut names = Vec::new();
        for artist in &track.artists {
            let name = normalized(artist);
            if name.is_empty() {
                continue;
            }
            if names.contains(&name) {
                continue;
            }
            *self.artists.entry(name.clone()).or_insert(0) += 1;
            names.push(name);
        }
        self.last = names;
    }
}

fn album_key(track: &MediaTrack) -> Option<String> {
    let album = normalized(track.album.as_deref()?);
    let artist = normalized(track.artists.first()?);
    (!album.is_empty() && !artist.is_empty()).then(|| format!("{artist}|{album}"))
}

/// Small deterministic shuffle so a batch can be reproduced in a test.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn below(&mut self, limit: usize) -> usize {
        if limit == 0 {
            return 0;
        }
        (self.next() % limit as u64) as usize
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for index in (1..items.len()).rev() {
            let other = self.below(index + 1);
            items.swap(index, other);
        }
    }
}

fn media_from_music_track(value: &Value) -> Option<MediaTrack> {
    let id = value.get("id").and_then(Value::as_str)?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    Some(MediaTrack {
        id,
        source: value
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or(YANDEX_SOURCE)
            .to_string(),
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        artists: string_list(value.get("artists")),
        genres: string_list(value.get("genres")),
        version: value
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string),
        isrc: value
            .get("isrc")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map(str::to_string),
        artist_ids: string_list(value.get("artistIds")),
        album: value
            .get("albumTitle")
            .or_else(|| value.get("album"))
            .and_then(Value::as_str)
            .map(str::to_string),
        album_id: value
            .get("albumId")
            .and_then(Value::as_str)
            .map(str::to_string),
        cover_url: value
            .get("coverUrl")
            .and_then(Value::as_str)
            .map(str::to_string),
        duration_ms: value.get("durationMs").and_then(Value::as_i64),
        available: value
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        ..Default::default()
    })
}

fn media_from_like(record: &LikeRecord) -> Option<MediaTrack> {
    let LikeSnapshot {
        title,
        artists,
        genres,
        album,
        duration_ms,
        cover_url,
        available,
        ..
    } = record.snapshot.clone();
    if record.key.track_id().is_empty() {
        return None;
    }
    Some(MediaTrack {
        id: record.key.track_id().to_string(),
        source: record.key.source().to_string(),
        title,
        artists,
        genres,
        album,
        cover_url,
        duration_ms,
        available,
        liked: true,
        ..Default::default()
    })
}

fn tracks_from_response(data: &Value) -> Vec<MediaTrack> {
    data.get("tracks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(media_from_music_track)
        .collect()
}

fn match_wave_seed<'a>(anchor: &MediaTrack, results: &'a [MediaTrack]) -> Option<&'a MediaTrack> {
    let entry = MixEntry::from_track(anchor);
    let exact = results.iter().find(|track| entry.matches(track));
    if exact.is_some() || !anchor.artists.is_empty() {
        return exact;
    }
    // Infer missing credits only from an unambiguous title and duration match.
    let title = normalized(&anchor.title);
    let mut exact = results.iter().filter(|track| {
        normalized(&track.title) == title && track.version.is_none() && !track.artists.is_empty()
            && matches!((anchor.duration_ms, track.duration_ms), (Some(a), Some(b)) if a > 0 && b > 0 && a.abs_diff(b) <= 2_000)
    });
    let first = exact.next()?;
    exact.next().is_none().then_some(first)
}

fn seeds_from_tracks(tracks: &[MediaTrack], affinity: f64) -> Vec<Seed> {
    let mut seeds = Vec::new();
    let mut seen = HashSet::new();
    for track in tracks {
        for artist in &track.artists {
            if seen.insert(normalized(artist)) {
                seeds.push(Seed {
                    artist: artist.clone(),
                    genres: track.genres.clone(),
                    affinity,
                });
            }
        }
    }
    seeds
}

fn like_weight(index: usize) -> f64 {
    2.0 + 1.0 / (1.0 + index as f64 / 30.0)
}

fn add_genres(weights: &mut HashMap<String, f64>, genres: &[String], weight: f64) {
    let unique: HashSet<_> = genres
        .iter()
        .map(|genre| normalized(genre))
        .filter(|genre| !genre.is_empty())
        .collect();
    let share = weight / unique.len().max(1) as f64;
    for genre in unique {
        *weights.entry(genre).or_default() += share;
    }
}

fn apply_signals(profile: &mut Profile, signals: &[MixSignal], now: i64) {
    let mut artist_changes = HashMap::new();
    let mut genre_changes = HashMap::new();
    for signal in signals {
        let weight = match signal.kind.as_str() {
            "finished" => 0.8,
            "partial" => 0.35,
            "skip" => -0.2,
            _ => continue,
        };
        let age = now.saturating_sub(signal.at).max(0) as f64 / DAY_MS as f64;
        let weight = weight * 0.5_f64.powf(age / 30.0);
        add_artists(&mut artist_changes, &signal.artists, weight);
        add_genres(&mut genre_changes, &signal.genres, weight);
    }
    for (artist, weight) in &mut profile.artists {
        if let Some((_, change)) = artist_changes.remove(&normalized(artist)) {
            *weight += change.clamp(-1.0, 2.0);
        }
    }
    profile.artists.extend(
        artist_changes
            .into_values()
            .map(|(artist, weight)| (artist, weight.clamp(-1.0, 2.0))),
    );
    for (genre, weight) in genre_changes {
        *profile.genre_weights.entry(genre).or_default() += weight.clamp(-1.0, 2.0);
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn add_artists(weights: &mut HashMap<String, (String, f64)>, artists: &[String], weight: f64) {
    for artist in artists {
        let name = normalized(artist);
        if name.is_empty() {
            continue;
        }
        weights
            .entry(name)
            .or_insert_with(|| (artist.clone(), 0.0))
            .1 += weight;
    }
}

fn credits(artists: &[String]) -> Vec<String> {
    let mut artists: Vec<String> = artists
        .iter()
        .flat_map(|artist| split_artists(artist))
        .map(|artist| normalized(&artist))
        .collect();
    artists.retain(|artist| !artist.is_empty());
    artists.sort();
    artists.dedup();
    artists
}

fn sanitize(state: &mut MixState) -> bool {
    let mut changed = state.version != STATE_VERSION;
    state.version = STATE_VERSION;
    if state.dislikes.len() > DISLIKE_LIMIT {
        state.dislikes.truncate(DISLIKE_LIMIT);
        changed = true;
    }
    if state.shown.len() > SHOWN_LIMIT {
        state.shown.truncate(SHOWN_LIMIT);
        changed = true;
    }
    if state.signals.len() > SIGNAL_LIMIT {
        state.signals.truncate(SIGNAL_LIMIT);
        changed = true;
    }
    changed |= dedupe_entries(&mut state.dislikes);
    changed |= dedupe_entries(&mut state.shown);
    changed |= dedupe_entries(&mut state.played);
    state.played.truncate(SHOWN_LIMIT);
    changed
}

fn dedupe_entries(entries: &mut Vec<MixEntry>) -> bool {
    let mut seen = HashSet::new();
    let before = entries.len();
    entries.retain(|entry| !entry.key.track_id().is_empty() && seen.insert(entry.key.clone()));
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
    entries.len() != before
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, source: &str, artist: &str, title: &str) -> MediaTrack {
        MediaTrack {
            id: id.to_string(),
            source: source.to_string(),
            title: title.to_string(),
            artists: vec![artist.to_string()],
            ..Default::default()
        }
    }

    fn candidate(mut track: MediaTrack, familiar: bool) -> MediaTrack {
        track.liked = familiar;
        track
    }

    #[test]
    fn adjacent_batches_keep_distinct_credits_when_possible() {
        let mut rows = vec![
            track("1", "hitmoz", "A", "One"),
            track("2", "hitmoz", "B", "Two"),
            track("3", "hitmoz", "A", "Three"),
        ];
        separate_batches(&["A".into()], &mut rows);
        assert_eq!(rows[0].id, "1");
        rows.pop();
        separate_batches(&["A".into()], &mut rows);
        assert_eq!(rows[0].id, "2");
    }

    #[test]
    fn target_proportions_hold_across_two_batches() {
        let groups = std::array::from_fn(|category| {
            (0..10)
                .map(|i| {
                    let id = format!("{category}-{i}");
                    track(&id, "hitmoz", &id, "Song")
                })
                .collect::<Vec<_>>()
        });
        let mut counts = [0; 5];
        for offset in [0, 10] {
            for item in compose(groups.clone(), 10, offset) {
                counts[(item.id.as_bytes()[0] - b'0') as usize] += 1;
            }
        }
        assert_eq!(counts, [6, 5, 5, 3, 1]);
    }

    #[test]
    fn the_same_recording_is_never_picked_twice() {
        let yandex = vec![candidate(track("1", "yandex", "Artist", "Song"), true)];
        let external = vec![candidate(track("two", "hitmoz", "Artist", "Song"), false)];
        let picked = compose(
            [yandex, Vec::new(), external, Vec::new(), Vec::new()],
            10,
            0,
        );
        assert_eq!(picked.len(), 1);
    }

    #[test]
    fn track_wave_with_missing_credit_requires_a_unique_title_and_duration_match() {
        let mut anchor = track("external", "hitmoz", "", "Same Title");
        anchor.artists.clear();
        anchor.duration_ms = Some(180_000);
        let mut first = track("1", "yandex", "First", "Same Title");
        first.duration_ms = Some(179_000);
        let mut other = track("2", "yandex", "Other", "Same Title");
        other.duration_ms = Some(192_000);
        assert_eq!(
            match_wave_seed(&anchor, &[first.clone(), other.clone()])
                .map(|track| track.id.as_str()),
            Some("1")
        );
        other.duration_ms = first.duration_ms;
        assert!(match_wave_seed(&anchor, &[first, other]).is_none());
    }

    #[test]
    fn incomplete_catalogue_credits_need_matching_durations() {
        let mut solo = track("1", "hitmoz", "собакой сдохъ", "Повторяя отца");
        let mut duet = track("2", "drivemusic", "собакой сдохъ", "Повторяя отца");
        duet.artists.push("полья".into());
        solo.duration_ms = Some(181_000);
        duet.duration_ms = None;
        let entry = MixEntry::from_track(&solo);
        assert!(!entry.matches(&duet));
        duet.duration_ms = Some(181_000);
        assert!(entry.matches(&duet));
        assert!(MixEntry::from_track(&duet).matches(&solo));
        duet.duration_ms = Some(183_000);
        assert!(!entry.matches(&duet));
        duet.duration_ms = solo.duration_ms;
        duet.artists.remove(0);
        assert!(!entry.matches(&duet));
    }

    #[test]
    fn matching_treats_remixes_and_conflicting_recordings_as_distinct() {
        let mut original = track("1", "yandex", "Artist", "Song");
        original.isrc = Some("AA0000000001".into());
        original.duration_ms = Some(180_000);
        let entry = MixEntry::from_track(&original);
        let mut alternate = track("2", "hitmoz", "Artist", "Song");
        alternate.duration_ms = Some(181_000);
        assert!(entry.matches(&alternate));
        alternate.version = Some("Remix".into());
        assert!(!entry.matches(&alternate));
        alternate.version = None;
        alternate.duration_ms = Some(190_000);
        assert!(!entry.matches(&alternate));
        alternate.isrc = Some("AA0000000002".into());
        assert!(!entry.matches(&alternate));
        alternate.isrc = original.isrc;
        assert!(entry.matches(&alternate));
    }

    #[test]
    fn recent_skips_cannot_erase_liked_collection_taste() {
        let genres = vec!["Post-punk".into()];
        let mut profile = Profile {
            artists: vec![("Favorite".into(), like_weight(0))],
            genre_weights: [("post-punk".into(), like_weight(0))].into(),
            artist_ids: HashMap::new(),
            yandex_known: Vec::new(),
            external_known: Vec::new(),
            yandex_likes: HashSet::new(),
        };
        let now = 60 * DAY_MS;
        let skip = MixSignal {
            title: "Song".into(),
            artists: vec!["Favorite".into()],
            genres: genres.clone(),
            kind: "skip".into(),
            at: now,
        };
        let mut old = profile.clone();
        apply_signals(
            &mut old,
            &[MixSignal {
                at: now - 30 * DAY_MS,
                ..skip.clone()
            }],
            now,
        );
        assert!((old.weight("Favorite") - (like_weight(0) - 0.1)).abs() < 1e-6);
        apply_signals(&mut profile, &vec![skip; 30], now);
        assert!(profile.weight("Favorite") > 0.0);
        let mut discovery = track("1", "hitmoz", "Unknown", "New song");
        discovery.genres = genres;
        assert!(
            profile.score(&discovery) > profile.score(&track("2", "hitmoz", "Unknown", "Other"))
        );
    }

    #[test]
    fn one_artist_does_not_take_more_than_two_rows() {
        let group: Vec<MediaTrack> = (0..6)
            .map(|index| {
                candidate(
                    track(
                        &format!("t{index}"),
                        "yandex",
                        "Same",
                        &format!("Song {index}"),
                    ),
                    true,
                )
            })
            .collect();
        let picked = compose(
            [group, Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            10,
            0,
        );
        assert_eq!(picked.len(), 2);
    }

    #[test]
    fn an_empty_group_is_replaced_instead_of_leaving_a_hole() {
        let yandex: Vec<MediaTrack> = (0..10)
            .map(|index| {
                candidate(
                    track(&format!("y{index}"), "yandex", &format!("A{index}"), "T"),
                    index % 2 == 0,
                )
            })
            .collect();
        let picked = compose(
            [yandex, Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            10,
            0,
        );
        assert_eq!(picked.len(), 10);
        assert!(picked.iter().all(MediaTrack::is_yandex));
    }

    #[test]
    fn a_short_pool_returns_a_short_batch() {
        let group = vec![candidate(track("only", "yandex", "Artist", "Song"), true)];
        let picked = compose(
            [group, Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            10,
            0,
        );
        assert_eq!(picked.len(), 1);
    }

    #[test]
    fn dislikes_survive_a_restart_and_undo_removes_them() {
        let root = std::env::temp_dir().join(format!(
            "project-hub-mix-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        let music = Arc::new(
            MusicService::new(root.join("secrets").join("yandex-music.bin")).expect("music"),
        );
        let likes = Arc::new(LikeStore::memory());
        let rejected = track("42", "hitmoz", "Artist", "Song");
        {
            let service =
                MixService::open(root.clone(), music.clone(), likes.clone()).expect("open mix");
            service.dislike(&rejected);
            assert!(service.is_disliked(&rejected));
        }
        let reopened = MixService::open(root, music, likes).expect("reopen mix");
        assert!(reopened.is_disliked(&rejected));
        reopened.undo_dislike(&rejected);
        assert!(!reopened.is_disliked(&rejected));
    }

    #[test]
    fn a_dislike_of_one_source_hides_the_same_recording_of_another() {
        let root = std::env::temp_dir().join(format!(
            "project-hub-mix-identity-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        let music = Arc::new(
            MusicService::new(root.join("secrets").join("yandex-music.bin")).expect("music"),
        );
        let service =
            MixService::open(root, music, Arc::new(LikeStore::memory())).expect("open mix");
        service.dislike(&track("1", "yandex", "Artist", "Song"));
        assert!(service.is_disliked(&track("2", "drivemusic", "Artist", "Song")));
    }
}
