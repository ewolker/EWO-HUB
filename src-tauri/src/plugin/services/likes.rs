//! Persistent likes of sources that have no account of their own.
//!
//! A like is a source-aware [`TrackKey`] plus a metadata snapshot. The
//! snapshot keeps the row readable and matches equivalent recordings across
//! catalogues. Yandex likes stay account state of Yandex and are not copied
//! here, so this store never pretends to be a cloud sync.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::core::error::{AppError, AppResult};

use super::local_store;
use super::music::ServiceError;
use super::source::SourceId;
use super::track::TrackKey;

const LIKES_FILE: &str = "likes.json";
const LIKES_VERSION: u32 = 1;
const MAX_LIKES: usize = 20_000;
const MAX_TEXT: usize = 512;

/// Metadata kept with a like as a fallback while the source record is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LikeSnapshot {
    pub title: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub cover_url: Option<String>,
    /// The row was playable when the like was made.
    ///
    /// A like of another source keeps the metadata of that moment, so the row
    /// stays playable until the source says otherwise. Records written before
    /// the field existed are playable: the user asked for that track.
    #[serde(default = "default_available")]
    pub available: bool,
}

/// A like without the field means a playable row.
fn default_available() -> bool {
    true
}

impl LikeSnapshot {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            version: None,
            artists: Vec::new(),
            genres: Vec::new(),
            album: None,
            duration_ms: None,
            cover_url: None,
            available: true,
        }
    }

    pub(super) fn same_recording(&self, other: &Self) -> bool {
        let normalize = super::artist::normalized;
        if normalize(&self.title) != normalize(&other.title)
            || normalize(self.version.as_deref().unwrap_or_default())
                != normalize(other.version.as_deref().unwrap_or_default())
            || !matches!((self.duration_ms, other.duration_ms), (Some(a), Some(b))
                if a > 0 && b > 0 && a.abs_diff(b) <= 2_000)
        {
            return false;
        }
        fn credits(names: &[String]) -> std::collections::BTreeSet<String> {
            names
                .iter()
                .flat_map(|name| ewo_music_core::split_credits(name))
                .map(|name| super::artist::normalized(&name))
                .filter(|name| !name.is_empty())
                .collect()
        }
        let artists = credits(&self.artists);
        !artists.is_empty() && !self.title.trim().is_empty() && artists == credits(&other.artists)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LikeRecord {
    pub key: TrackKey,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<TrackKey>,
    pub snapshot: LikeSnapshot,
    pub liked_at: i64,
}

impl LikeRecord {
    fn matches(&self, key: &TrackKey, snapshot: &LikeSnapshot) -> bool {
        &self.key == key || self.aliases.contains(key) || self.snapshot.same_recording(snapshot)
    }

    fn merge(&mut self, other: Self) {
        let is_metadata =
            |key: &TrackKey| matches!(key.source(), "deezer" | "genius" | "musicbrainz");
        let prefer_metadata = is_metadata(&other.key) && !is_metadata(&self.key);
        if let Some(album) = other
            .snapshot
            .album
            .filter(|_| prefer_metadata || self.snapshot.album.is_none())
        {
            self.snapshot.album = Some(album);
        }
        if let Some(cover) = other
            .snapshot
            .cover_url
            .filter(|_| prefer_metadata || self.snapshot.cover_url.is_none())
        {
            self.snapshot.cover_url = Some(cover);
        }
        if other.snapshot.available
            && (!self.snapshot.available || is_metadata(&self.key) && !is_metadata(&other.key))
        {
            self.aliases
                .push(std::mem::replace(&mut self.key, other.key));
            self.snapshot.available = true;
        } else if other.key != self.key {
            self.aliases.push(other.key);
        }
        for alias in other.aliases {
            if alias != self.key && !self.aliases.contains(&alias) {
                self.aliases.push(alias);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LikeState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    likes: Vec<LikeRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sources: Vec<LikeSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedRecording {
    pub key: TrackKey,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LikeSource {
    key: TrackKey,
    snapshot: LikeSnapshot,
    recording: SavedRecording,
}

impl LikeSource {
    fn matches(&self, key: &TrackKey, snapshot: &LikeSnapshot) -> bool {
        &self.key == key || self.snapshot.same_recording(snapshot)
    }
}

impl Default for LikeState {
    fn default() -> Self {
        Self {
            version: LIKES_VERSION,
            likes: Vec::new(),
            sources: Vec::new(),
        }
    }
}

/// Persistent likes of the local library and future providers.
pub struct LikeStore {
    path: Option<PathBuf>,
    state: Mutex<LikeState>,
}

impl LikeStore {
    pub fn open(root: PathBuf) -> AppResult<Self> {
        Self::open_with_migration(root, true)
    }

    pub(crate) fn open_with_migration(root: PathBuf, persist: bool) -> AppResult<Self> {
        let path = root.join(LIKES_FILE);
        let mut state: LikeState = local_store::load(&path)
            .map_err(AppError::Config)?
            .unwrap_or_default();
        let changed = sanitize(&mut state);
        let store = Self {
            path: Some(path),
            state: Mutex::new(state),
        };
        if changed && persist {
            store.save()?;
        }
        Ok(store)
    }

    /// A store for tests and for players that run without a data directory.
    pub fn memory() -> Self {
        Self {
            path: None,
            state: Mutex::new(LikeState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LikeState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn save(&self) -> AppResult<()> {
        let Some(path) = self.path.as_ref() else {
            return Ok(());
        };
        let snapshot = self.lock().clone();
        local_store::save(path, &snapshot, "the likes").map_err(|err| AppError::Config(err.message))
    }

    pub fn contains(&self, key: &TrackKey) -> bool {
        self.lock()
            .likes
            .iter()
            .any(|record| &record.key == key || record.aliases.contains(key))
    }

    pub(super) fn contains_recording(&self, key: &TrackKey, snapshot: &LikeSnapshot) -> bool {
        self.lock()
            .likes
            .iter()
            .any(|record| record.matches(key, snapshot))
    }

    pub fn keys(&self) -> HashSet<TrackKey> {
        self.lock()
            .likes
            .iter()
            .map(|record| record.key.clone())
            .collect()
    }

    pub fn list(&self) -> Vec<LikeRecord> {
        let mut likes = self.lock().likes.clone();
        likes.sort_by_key(|like| std::cmp::Reverse(like.liked_at));
        likes
    }

    pub(super) fn recording(
        &self,
        key: &TrackKey,
        snapshot: &LikeSnapshot,
    ) -> Option<SavedRecording> {
        self.lock()
            .sources
            .iter()
            .find(|row| row.matches(key, snapshot))
            .map(|row| row.recording.clone())
    }

    pub(super) fn set_recording(
        &self,
        key: TrackKey,
        snapshot: LikeSnapshot,
        recording: Option<SavedRecording>,
    ) -> Result<(), ServiceError> {
        validate_key(&key)?;
        let snapshot = clean_snapshot(snapshot);
        let mut state = self.lock();
        let mut next = state.clone();
        next.sources.retain(|row| !row.matches(&key, &snapshot));
        if let Some(mut recording) = recording {
            validate_key(&recording.key)?;
            recording.version = recording
                .version
                .map(|version| clamp_text(&version, MAX_TEXT));
            if next.sources.len() >= MAX_LIKES {
                return Err(ServiceError::new("input", "too many saved recordings"));
            }
            next.sources.push(LikeSource {
                key,
                snapshot,
                recording,
            });
        } else if next.sources.len() == state.sources.len() {
            return Ok(());
        }
        if let Some(path) = self.path.as_ref() {
            local_store::save(path, &next, "the likes")?;
        }
        *state = next;
        Ok(())
    }

    /// Adds, refreshes or removes one like. Returns `true` when the stored
    /// state changed.
    pub fn set(
        &self,
        key: TrackKey,
        snapshot: LikeSnapshot,
        liked: bool,
    ) -> Result<bool, ServiceError> {
        validate_key(&key)?;
        let snapshot = clean_snapshot(snapshot);
        let mut state = self.lock();
        let existing = state
            .likes
            .iter()
            .position(|record| record.matches(&key, &snapshot));
        let mut next = state.clone();
        if liked {
            let record = LikeRecord {
                key,
                aliases: Vec::new(),
                snapshot,
                liked_at: now_ms(),
            };
            match existing {
                Some(index) => {
                    if next.likes[index].key == record.key {
                        next.likes[index].snapshot = record.snapshot;
                    } else {
                        next.likes[index].merge(record);
                    }
                }
                None => {
                    if next.likes.len() >= MAX_LIKES {
                        return Err(ServiceError::new(
                            "input",
                            format!("at most {MAX_LIKES} likes are supported"),
                        ));
                    }
                    next.likes.push(record);
                }
            }
        } else if existing.is_some() {
            next.likes.retain(|record| !record.matches(&key, &snapshot));
        } else {
            return Ok(false);
        }
        if let Some(path) = self.path.as_ref() {
            local_store::save(path, &next, "the likes")?;
        }
        *state = next;
        Ok(true)
    }

    pub fn remove(&self, key: &TrackKey) -> Result<bool, ServiceError> {
        self.set(key.clone(), LikeSnapshot::new("removed"), false)
    }
}

fn validate_key(key: &TrackKey) -> Result<(), ServiceError> {
    if SourceId::parse(key.source()).is_err() {
        return Err(ServiceError::new("input", "invalid like track source"));
    }
    let id = key.track_id();
    if id.is_empty() || id.len() > 128 || id.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(ServiceError::new("input", "invalid like track identifier"));
    }
    Ok(())
}

fn clean_snapshot(mut snapshot: LikeSnapshot) -> LikeSnapshot {
    snapshot.title = clamp_text(&snapshot.title, MAX_TEXT);
    if snapshot.title.is_empty() {
        snapshot.title = "Untitled".to_string();
    }
    snapshot.artists = snapshot
        .artists
        .into_iter()
        .map(|artist| clamp_text(&artist, MAX_TEXT))
        .filter(|artist| !artist.is_empty())
        .take(16)
        .collect();
    snapshot.genres = snapshot
        .genres
        .into_iter()
        .map(|genre| clamp_text(&genre, 96))
        .filter(|genre| !genre.is_empty())
        .take(24)
        .collect();
    snapshot.album = snapshot
        .album
        .map(|value| clamp_text(&value, MAX_TEXT))
        .filter(|value| !value.is_empty());
    snapshot.cover_url = snapshot.cover_url.filter(|value| value.len() <= 2048);
    if snapshot.duration_ms.is_some_and(|value| value <= 0) {
        snapshot.duration_ms = None;
    }
    snapshot
}

fn clamp_text(value: &str, max: usize) -> String {
    value.trim().chars().take(max).collect()
}

fn sanitize(state: &mut LikeState) -> bool {
    let mut changed = state.version != LIKES_VERSION;
    state.version = LIKES_VERSION;
    if state.likes.len() > MAX_LIKES {
        state.likes.truncate(MAX_LIKES);
        changed = true;
    }
    let mut seen = HashSet::new();
    state.likes.retain_mut(|record| {
        if validate_key(&record.key).is_err() || !seen.insert(record.key.clone()) {
            changed = true;
            return false;
        }
        let snapshot = clean_snapshot(record.snapshot.clone());
        if snapshot != record.snapshot {
            record.snapshot = snapshot;
            changed = true;
        }
        true
    });
    let mut groups = std::collections::HashMap::<String, Vec<usize>>::new();
    let mut records: Vec<LikeRecord> = Vec::new();
    for record in std::mem::take(&mut state.likes) {
        let candidates = groups
            .entry(super::artist::normalized(&record.snapshot.title))
            .or_default();
        if let Some(&index) = candidates
            .iter()
            .find(|&&i| records[i].snapshot.same_recording(&record.snapshot))
        {
            records[index].liked_at = records[index].liked_at.max(record.liked_at);
            records[index].merge(record);
            changed = true;
        } else {
            candidates.push(records.len());
            records.push(record);
        }
    }
    state.likes = records;
    changed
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

    fn temp_root(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let root = std::env::temp_dir().join(format!("project-hub-likes-{name}-{stamp}"));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn snapshot(title: &str) -> LikeSnapshot {
        LikeSnapshot {
            title: title.to_string(),
            version: None,
            artists: vec!["Artist".to_string()],
            genres: vec!["rock".to_string()],
            album: Some("Album".to_string()),
            duration_ms: Some(1000),
            cover_url: None,
            available: true,
        }
    }

    #[test]
    fn a_like_saved_before_the_availability_field_is_playable() {
        let snapshot: LikeSnapshot = serde_json::from_str(r#"{"title":"Old"}"#).expect("old like");
        assert!(snapshot.available);
    }

    #[test]
    fn a_like_survives_a_restart_and_an_unlike_removes_it() {
        let dir = temp_root("restart");
        let key = TrackKey::new("local", "a".repeat(64));
        {
            let store = LikeStore::open(dir.clone()).expect("open");
            assert!(store
                .set(key.clone(), snapshot("Track"), true)
                .expect("like"));
            assert!(store.contains(&key));
        }
        let reopened = LikeStore::open(dir).expect("reopen");
        assert!(reopened.contains(&key));
        assert!(reopened
            .set(key.clone(), snapshot("Track"), false)
            .expect("unlike"));
        assert!(!reopened.contains(&key));
    }

    #[test]
    fn the_same_identifier_in_two_sources_is_two_likes() {
        let store = LikeStore::memory();
        let local = TrackKey::new("local", "42");
        let external = TrackKey::new("external", "42");
        store
            .set(local.clone(), snapshot("Local"), true)
            .expect("like");
        assert!(store.contains(&local));
        assert!(!store.contains(&external));
        assert_eq!(store.list().len(), 1);
        store
            .set(external.clone(), snapshot("External"), true)
            .expect("like");
        assert_eq!(store.list().len(), 2);
    }

    #[test]
    fn cross_catalogue_like_and_unlike_use_one_recording() {
        let store = LikeStore::memory();
        let search = TrackKey::new("fkcensor", "search");
        let album = TrackKey::new("deezer", "album");
        let original = snapshot("лиза, настя");
        let mut metadata = original.clone();
        metadata.title = " ЛИЗА,  НАСТЯ ".into();
        metadata.duration_ms = Some(2900);
        store
            .set(search.clone(), original.clone(), true)
            .expect("search like");
        assert!(store.contains_recording(&album, &metadata));
        store
            .set(album.clone(), metadata.clone(), true)
            .expect("album like");
        let likes = store.list();
        assert_eq!(likes.len(), 1);
        assert_eq!(likes[0].key, search);
        assert!(likes[0].aliases.contains(&album));
        assert!(store.set(album, metadata, false).expect("unlike"));
        assert!(!store.contains_recording(&search, &original));
    }

    #[test]
    fn migration_keeps_distinct_editions_and_duration() {
        let root = temp_root("editions");
        let original = snapshot("лиза, настя");
        let mut remix = original.clone();
        remix.version = Some("Remix".into());
        let mut live = original.clone();
        live.title.push_str(" (Live)");
        let mut longer = original.clone();
        longer.duration_ms = Some(3001);
        let likes = [
            ("fkcensor", original.clone()),
            ("deezer", original.clone()),
            ("musicbrainz", original),
            ("hitmoz", remix),
            ("hitmoz", live),
            ("hitmoz", longer),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (source, snapshot))| LikeRecord {
            key: TrackKey::new(source, index.to_string()),
            aliases: Vec::new(),
            snapshot,
            liked_at: index as i64,
        })
        .collect();
        local_store::save(
            &root.join(LIKES_FILE),
            &LikeState {
                version: 1,
                likes,
                sources: Vec::new(),
            },
            "likes",
        )
        .expect("fixture");
        let store = LikeStore::open(root.clone()).expect("migrate");
        let records = store.list();
        assert_eq!(records.len(), 4);
        assert_eq!(records[3].aliases.len(), 2);
        assert_eq!(
            records
                .iter()
                .map(|record| record.liked_at)
                .collect::<Vec<_>>(),
            vec![5, 4, 3, 2]
        );
        assert_eq!(LikeStore::open(root).expect("reopen").list(), records);
    }

    #[test]
    fn saved_recording_survives_restart_and_auto_keeps_the_like() {
        let dir = temp_root("saved-recording");
        let key = TrackKey::new("deezer", "album");
        let equivalent = TrackKey::new("hitmoz", "catalogue");
        let snapshot = snapshot("Track");
        let chosen = SavedRecording {
            key: TrackKey::new("yandex", "42"),
            version: Some("Original".into()),
        };
        let store = LikeStore::open(dir.clone()).expect("store");
        store
            .set(key.clone(), snapshot.clone(), true)
            .expect("like");
        assert!(store.recording(&key, &snapshot).is_none());
        store
            .set_recording(key.clone(), snapshot.clone(), Some(chosen.clone()))
            .expect("save");
        let reopened = LikeStore::open(dir).expect("reopen");
        assert_eq!(reopened.recording(&equivalent, &snapshot), Some(chosen));
        reopened
            .set_recording(equivalent, snapshot.clone(), None)
            .expect("auto");
        assert!(reopened.contains(&key));
        assert!(reopened.recording(&key, &snapshot).is_none());
    }

    #[test]
    fn a_removed_like_keeps_no_stale_record() {
        let store = LikeStore::memory();
        let key = TrackKey::new("local", "x");
        store
            .set(key.clone(), snapshot("Track"), true)
            .expect("like");
        assert!(store.remove(&key).expect("remove"));
        assert!(store.list().is_empty());
    }

    #[test]
    fn invalid_sources_and_identifiers_are_rejected() {
        let store = LikeStore::memory();
        assert_eq!(
            store
                .set(TrackKey::new("Bad Source", "x"), snapshot("x"), true)
                .expect_err("bad source")
                .code,
            "input"
        );
        assert_eq!(
            store
                .set(TrackKey::new("local", ""), snapshot("x"), true)
                .expect_err("empty id")
                .code,
            "input"
        );
    }

    #[test]
    fn a_damaged_like_file_is_moved_aside() {
        let dir = temp_root("corrupt");
        std::fs::write(dir.join(LIKES_FILE), b"{oops").expect("write");
        let store = LikeStore::open(dir.clone()).expect("open");
        assert!(store.list().is_empty());
        assert!(dir.join("likes.corrupt.json").exists());
    }
}
