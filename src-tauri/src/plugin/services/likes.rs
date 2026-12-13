//! Persistent likes of sources that have no account of their own.
//!
//! A like is a source-aware [`TrackKey`] plus a metadata snapshot. The
//! snapshot keeps the row readable after a local file is moved or removed, but
//! it is never identity: the key decides whether two records are the same
//! composition. Yandex likes stay account state of Yandex and are not copied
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
            artists: Vec::new(),
            genres: Vec::new(),
            album: None,
            duration_ms: None,
            cover_url: None,
            available: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LikeRecord {
    pub key: TrackKey,
    pub snapshot: LikeSnapshot,
    pub liked_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LikeState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    likes: Vec<LikeRecord>,
}

impl Default for LikeState {
    fn default() -> Self {
        Self {
            version: LIKES_VERSION,
            likes: Vec::new(),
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
        let path = root.join(LIKES_FILE);
        let mut state: LikeState = local_store::load(&path)
            .map_err(AppError::Config)?
            .unwrap_or_default();
        let changed = sanitize(&mut state);
        let store = Self {
            path: Some(path),
            state: Mutex::new(state),
        };
        if changed {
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
        self.lock().likes.iter().any(|record| &record.key == key)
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
        let existing = state.likes.iter().position(|record| record.key == key);
        let mut next = state.clone();
        if liked {
            let record = LikeRecord {
                key,
                snapshot,
                liked_at: now_ms(),
            };
            match existing {
                Some(index) => next.likes[index] = record,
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
        } else if let Some(index) = existing {
            next.likes.remove(index);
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
