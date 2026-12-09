//! User-selected music folders.
//!
//! The list is deliberately separate from the tracks: removing a folder stops
//! future scans but never deletes the recordings that were found in it, and an
//! offline drive keeps its entry instead of disappearing from the list.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::core::error::{AppError, AppResult};

use super::local::{canonical_path, is_valid_track_id, normalized_key, track_id_for};
use super::local_store;
use super::music::ServiceError;

const ROOTS_FILE: &str = "roots.json";
const ROOTS_VERSION: u32 = 1;
const MAX_ROOTS: usize = 64;

/// One folder the listener asked to scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalRoot {
    /// Hash of the normalized canonical path, stable across restarts.
    pub id: String,
    /// Absolute path. It is shown to the shell only, never to a module.
    pub path: String,
    pub added_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RootsState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    roots: Vec<LocalRoot>,
}

impl Default for RootsState {
    fn default() -> Self {
        Self {
            version: ROOTS_VERSION,
            roots: Vec::new(),
        }
    }
}

/// Persistent list of music folders.
pub struct LocalRoots {
    path: PathBuf,
    state: Mutex<RootsState>,
}

impl LocalRoots {
    pub fn open(root: PathBuf) -> AppResult<Self> {
        let path = root.join(ROOTS_FILE);
        let mut state: RootsState = local_store::load(&path)
            .map_err(AppError::Config)?
            .unwrap_or_default();
        let changed = sanitize(&mut state);
        let roots = Self {
            path,
            state: Mutex::new(state),
        };
        if changed {
            let snapshot = roots.lock().clone();
            local_store::save(&roots.path, &snapshot, "the music folder list")
                .map_err(|err| AppError::Config(err.message))?;
        }
        Ok(roots)
    }

    fn lock(&self) -> MutexGuard<'_, RootsState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn list(&self) -> Vec<LocalRoot> {
        self.lock().roots.clone()
    }

    pub fn get(&self, id: &str) -> Option<LocalRoot> {
        if !is_valid_track_id(id) {
            return None;
        }
        self.lock().roots.iter().find(|root| root.id == id).cloned()
    }

    /// Adds a folder. A repeated path returns the existing entry instead of a
    /// second one. The path is canonicalized once and kept host-only.
    pub fn add(&self, path: &Path) -> Result<(LocalRoot, bool), ServiceError> {
        if !path.is_dir() {
            return Err(ServiceError::new(
                "input",
                "the selected music folder is not accessible",
            ));
        }
        let canonical =
            canonical_path(path).map_err(|message| ServiceError::new("input", message))?;
        let key = normalized_key(&canonical);
        let mut state = self.lock();
        if let Some(existing) = state
            .roots
            .iter()
            .find(|root| normalized_key(Path::new(&root.path)) == key)
        {
            return Ok((existing.clone(), false));
        }
        if state.roots.len() >= MAX_ROOTS {
            return Err(ServiceError::new(
                "input",
                format!("at most {MAX_ROOTS} music folders can be tracked"),
            ));
        }
        let root = LocalRoot {
            id: track_id_for(&canonical),
            path: canonical.to_string_lossy().into_owned(),
            added_at: now_ms(),
        };
        let mut next = state.clone();
        next.roots.push(root.clone());
        local_store::save(&self.path, &next, "the music folder list")?;
        *state = next;
        Ok((root, true))
    }

    /// Removes the folder from future scans. Tracks are untouched.
    pub fn remove(&self, id: &str) -> Result<Option<LocalRoot>, ServiceError> {
        if !is_valid_track_id(id) {
            return Err(ServiceError::new(
                "input",
                "invalid music folder identifier",
            ));
        }
        let mut state = self.lock();
        let Some(index) = state.roots.iter().position(|root| root.id == id) else {
            return Ok(None);
        };
        let removed = state.roots.remove(index);
        if let Err(err) = local_store::save(&self.path, &*state, "the music folder list") {
            state.roots.insert(index, removed);
            return Err(err);
        }
        Ok(Some(removed))
    }

    /// Resolves a requested set of roots. An empty request means every root.
    pub fn select(&self, ids: &[String]) -> Result<Vec<LocalRoot>, ServiceError> {
        let roots = self.list();
        if ids.is_empty() {
            if roots.is_empty() {
                return Err(ServiceError::new("input", "no music folders are tracked"));
            }
            return Ok(roots);
        }
        let mut selected = Vec::with_capacity(ids.len());
        for id in ids {
            let root = roots
                .iter()
                .find(|root| &root.id == id)
                .cloned()
                .ok_or_else(|| ServiceError::new("not_found", "the music folder is not tracked"))?;
            if !selected.iter().any(|item: &LocalRoot| item.id == root.id) {
                selected.push(root);
            }
        }
        Ok(selected)
    }
}

fn sanitize(state: &mut RootsState) -> bool {
    let mut changed = state.version != ROOTS_VERSION;
    state.version = ROOTS_VERSION;
    if state.roots.len() > MAX_ROOTS {
        state.roots.truncate(MAX_ROOTS);
        changed = true;
    }
    let mut ids = std::collections::HashSet::new();
    let mut paths = std::collections::HashSet::new();
    state.roots.retain(|root| {
        let path = Path::new(&root.path);
        let keep = is_valid_track_id(&root.id)
            && path.is_absolute()
            && root.path.len() <= 32_767
            && ids.insert(root.id.clone())
            && paths.insert(normalized_key(path));
        if !keep {
            changed = true;
        }
        keep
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
        let root = std::env::temp_dir().join(format!("project-hub-roots-{name}-{stamp}"));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    #[test]
    fn folders_are_added_once_and_survive_a_restart() {
        let dir = temp_root("persist");
        let music = dir.join("music");
        std::fs::create_dir_all(&music).expect("music");
        let store = LocalRoots::open(dir.clone()).expect("roots");
        let (first, added) = store.add(&music).expect("add");
        assert!(added);
        let (again, added) = store.add(&music).expect("add again");
        assert!(!added);
        assert_eq!(again.id, first.id);
        drop(store);

        let reopened = LocalRoots::open(dir).expect("reopen");
        assert_eq!(reopened.list(), vec![first]);
    }

    #[test]
    fn removing_a_folder_keeps_the_rest_and_the_files_are_not_mentioned() {
        let dir = temp_root("remove");
        let first = dir.join("first");
        let second = dir.join("second");
        std::fs::create_dir_all(&first).expect("first");
        std::fs::create_dir_all(&second).expect("second");
        let store = LocalRoots::open(dir.clone()).expect("roots");
        let (a, _) = store.add(&first).expect("a");
        let (b, _) = store.add(&second).expect("b");
        assert_eq!(store.list().len(), 2);

        let removed = store.remove(&a.id).expect("remove").expect("known");
        assert_eq!(removed.id, a.id);
        assert_eq!(store.list(), vec![b]);
    }

    #[test]
    fn a_corrupt_store_does_not_block_startup() {
        let dir = temp_root("corrupt");
        std::fs::write(dir.join(ROOTS_FILE), b"{broken").expect("write");
        let store = LocalRoots::open(dir.clone()).expect("open");
        assert!(store.list().is_empty());
        assert!(dir.join("roots.corrupt.json").exists());
    }

    #[test]
    fn a_folder_that_is_not_a_directory_is_rejected() {
        let dir = temp_root("file");
        let file = dir.join("file.mp3");
        std::fs::write(&file, b"x").expect("file");
        let store = LocalRoots::open(dir).expect("roots");
        let error = store.add(&file).expect_err("file is not a folder");
        assert_eq!(error.code, "input");
    }

    #[test]
    fn a_non_hex_identifier_is_rejected() {
        let dir = temp_root("id");
        let store = LocalRoots::open(dir).expect("roots");
        let error = store.remove("../../music").expect_err("bad id");
        assert_eq!(error.code, "input");
    }
}
