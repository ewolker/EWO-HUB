//! Order of the likes that live in an account.
//!
//! A provider keeps its own likes, but it does not tell the shell when a
//! track was liked. The shell needs one moment per like to show every source
//! in a single list where the newest like comes first. This store keeps that
//! moment and nothing else: no title, no artists, no stream link. It is an
//! order, not a second copy of an account.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::core::error::{AppError, AppResult};

use super::local_store;
use super::music::ServiceError;
use super::track::TrackKey;

const ORDER_FILE: &str = "liked-order.json";
const ORDER_VERSION: u32 = 1;
const MAX_ENTRIES: usize = 20_000;

/// One liked track and the moment the shell learned about the like.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LikeOrderEntry {
    pub key: TrackKey,
    pub liked_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrderState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    entries: Vec<LikeOrderEntry>,
}

impl Default for OrderState {
    fn default() -> Self {
        Self {
            version: ORDER_VERSION,
            entries: Vec::new(),
        }
    }
}

/// The timeline of the likes of an account.
pub struct LikedOrder {
    path: Option<PathBuf>,
    state: Mutex<OrderState>,
}

impl LikedOrder {
    pub fn open(root: PathBuf) -> AppResult<Self> {
        let path = root.join(ORDER_FILE);
        let mut state: OrderState = local_store::load(&path)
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

    /// A store for tests and for a shell without a data directory.
    pub fn memory() -> Self {
        Self {
            path: None,
            state: Mutex::new(OrderState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, OrderState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn save(&self) -> AppResult<()> {
        let Some(path) = self.path.as_ref() else {
            return Ok(());
        };
        let snapshot = self.lock().clone();
        local_store::save(path, &snapshot, "the like order")
            .map_err(|err| AppError::Config(err.message))
    }

    /// The moment of the like, if the shell knows it.
    pub fn get(&self, key: &TrackKey) -> Option<i64> {
        self.lock()
            .entries
            .iter()
            .find(|entry| &entry.key == key)
            .map(|entry| entry.liked_at)
    }

    /// The newest known moment.
    pub fn newest(&self) -> Option<i64> {
        self.lock().entries.iter().map(|entry| entry.liked_at).max()
    }

    /// The oldest known moment.
    pub fn oldest(&self) -> Option<i64> {
        self.lock().entries.iter().map(|entry| entry.liked_at).min()
    }

    /// True while the shell knows no moment at all.
    pub fn is_empty(&self) -> bool {
        self.lock().entries.is_empty()
    }

    /// The key of every known like.
    pub fn keys(&self) -> Vec<TrackKey> {
        self.lock()
            .entries
            .iter()
            .map(|entry| entry.key.clone())
            .collect()
    }

    /// Remembers the moment of a like. Returns `true` when the store changed.
    pub fn stamp(&self, key: &TrackKey, liked_at: i64) -> Result<bool, ServiceError> {
        let mut state = self.lock();
        let mut next = state.clone();
        let changed = match next.entries.iter().position(|entry| &entry.key == key) {
            Some(index) => {
                if next.entries[index].liked_at == liked_at {
                    false
                } else {
                    next.entries[index].liked_at = liked_at;
                    true
                }
            }
            None => {
                if next.entries.len() >= MAX_ENTRIES {
                    return Err(ServiceError::new(
                        "input",
                        format!("at most {MAX_ENTRIES} likes are supported"),
                    ));
                }
                next.entries.push(LikeOrderEntry {
                    key: key.clone(),
                    liked_at,
                });
                true
            }
        };
        if !changed {
            return Ok(false);
        }
        if let Some(path) = self.path.as_ref() {
            local_store::save(path, &next, "the like order")?;
        }
        *state = next;
        Ok(true)
    }

    /// Remembers a like that just happened.
    pub fn touch(&self, key: &TrackKey) -> Result<bool, ServiceError> {
        self.stamp(key, now_ms())
    }

    /// Forgets a like. Returns `true` when the store changed.
    pub fn remove(&self, key: &TrackKey) -> Result<bool, ServiceError> {
        let mut state = self.lock();
        let Some(index) = state.entries.iter().position(|entry| &entry.key == key) else {
            return Ok(false);
        };
        let mut next = state.clone();
        next.entries.remove(index);
        if let Some(path) = self.path.as_ref() {
            local_store::save(path, &next, "the like order")?;
        }
        *state = next;
        Ok(true)
    }
}

fn sanitize(state: &mut OrderState) -> bool {
    let mut changed = state.version != ORDER_VERSION;
    state.version = ORDER_VERSION;
    if state.entries.len() > MAX_ENTRIES {
        state.entries.truncate(MAX_ENTRIES);
        changed = true;
    }
    let mut seen = HashSet::new();
    let mut duplicates = false;
    state.entries.retain(|entry| {
        if seen.insert(entry.key.clone()) {
            true
        } else {
            duplicates = true;
            false
        }
    });
    changed || duplicates
}

/// The current moment in milliseconds since the Unix epoch.
pub(super) fn now_ms() -> i64 {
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
        let root = std::env::temp_dir().join(format!("project-hub-like-order-{name}-{stamp}"));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn key(id: &str) -> TrackKey {
        TrackKey::new("yandex", id)
    }

    #[test]
    fn a_moment_survives_a_restart() {
        let dir = temp_root("restart");
        {
            let store = LikedOrder::open(dir.clone()).expect("open");
            store.stamp(&key("7"), 1_700_000_000_000).expect("stamp");
        }
        let reopened = LikedOrder::open(dir).expect("reopen");
        assert_eq!(reopened.get(&key("7")), Some(1_700_000_000_000));
    }

    #[test]
    fn a_forgotten_like_leaves_no_moment() {
        let store = LikedOrder::memory();
        store.touch(&key("7")).expect("touch");
        assert!(store.get(&key("7")).is_some());
        assert!(store.remove(&key("7")).expect("remove"));
        assert!(store.get(&key("7")).is_none());
        assert!(!store.remove(&key("7")).expect("remove again"));
    }

    #[test]
    fn the_oldest_and_the_newest_moment_are_reported() {
        let store = LikedOrder::memory();
        store.stamp(&key("a"), 20).expect("stamp");
        store.stamp(&key("b"), 10).expect("stamp");
        assert_eq!(store.newest(), Some(20));
        assert_eq!(store.oldest(), Some(10));
        assert_eq!(store.keys().len(), 2);
    }

    #[test]
    fn a_damaged_order_file_is_moved_aside() {
        let dir = temp_root("corrupt");
        std::fs::write(dir.join(ORDER_FILE), b"{oops").expect("write");
        let store = LikedOrder::open(dir.clone()).expect("open");
        assert!(store.is_empty());
        assert!(dir.join("liked-order.corrupt.json").exists());
    }
}
