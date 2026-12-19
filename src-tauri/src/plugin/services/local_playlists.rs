//! User playlists of the local music library.
//!
//! A playlist stores [`TrackKey`] values, never a path or a file name. A
//! snapshot of the visible metadata is kept next to each key so an entry still
//! has a name while its recording is temporarily unavailable.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::error::{AppError, AppResult};

use super::local_store;
use super::music::ServiceError;
use super::source::SourceId;
use super::track::TrackKey;

const PLAYLISTS_FILE: &str = "playlists.json";
const PLAYLISTS_VERSION: u32 = 1;
const MAX_PLAYLISTS: usize = 500;
const MAX_ITEMS: usize = 10_000;
const MAX_NAME: usize = 120;
const MAX_TEXT: usize = 512;

static PLAYLIST_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Metadata kept with a playlist entry as a fallback while the library record
/// is missing. It is not identity: the [`TrackKey`] remains the identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSnapshot {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    /// Cover of the source at the time the entry was added.
    #[serde(default)]
    pub cover_url: Option<String>,
    /// Identifier of the album, used by the player to open the album page.
    #[serde(default)]
    pub album_id: Option<String>,
    /// Identifiers of the artists in the same order as their names.
    #[serde(default)]
    pub artist_ids: Vec<String>,
    /// Last known availability. A local entry is re-checked against the
    /// library on read; for a remote entry this keeps the snapshot honest.
    #[serde(default = "default_available")]
    pub available: bool,
}

fn default_available() -> bool {
    true
}

/// One ordered entry of a playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistItem {
    pub key: TrackKey,
    pub snapshot: PlaylistSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPlaylist {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub items: Vec<PlaylistItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlaylistState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    playlists: Vec<LocalPlaylist>,
}

impl Default for PlaylistState {
    fn default() -> Self {
        Self {
            version: PLAYLISTS_VERSION,
            playlists: Vec::new(),
        }
    }
}

/// Persistent playlists of the local library.
pub struct LocalPlaylists {
    path: PathBuf,
    state: Mutex<PlaylistState>,
}

impl LocalPlaylists {
    pub fn open(root: PathBuf) -> AppResult<Self> {
        let path = root.join(PLAYLISTS_FILE);
        let mut state: PlaylistState = local_store::load(&path)
            .map_err(AppError::Config)?
            .unwrap_or_default();
        let changed = sanitize(&mut state);
        let store = Self {
            path,
            state: Mutex::new(state),
        };
        if changed {
            let snapshot = store.lock().clone();
            local_store::save(&store.path, &snapshot, "the playlists")
                .map_err(|err| AppError::Config(err.message))?;
        }
        Ok(store)
    }

    fn lock(&self) -> MutexGuard<'_, PlaylistState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn list(&self) -> Vec<LocalPlaylist> {
        let mut playlists = self.lock().playlists.clone();
        playlists.sort_by_key(|playlist| playlist.created_at);
        playlists
    }

    pub fn get(&self, id: &str) -> Option<LocalPlaylist> {
        if !is_valid_playlist_id(id) {
            return None;
        }
        self.lock()
            .playlists
            .iter()
            .find(|playlist| playlist.id == id)
            .cloned()
    }

    pub fn create(&self, name: &str) -> Result<LocalPlaylist, ServiceError> {
        let name = clean_name(name)?;
        let mut state = self.lock();
        if state.playlists.len() >= MAX_PLAYLISTS {
            return Err(ServiceError::new(
                "input",
                format!("at most {MAX_PLAYLISTS} playlists are supported"),
            ));
        }
        let now = now_ms();
        let playlist = LocalPlaylist {
            id: next_id(&state),
            name,
            created_at: now,
            updated_at: now,
            items: Vec::new(),
        };
        let mut next = state.clone();
        next.playlists.push(playlist.clone());
        local_store::save(&self.path, &next, "the playlists")?;
        *state = next;
        Ok(playlist)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<LocalPlaylist, ServiceError> {
        let name = clean_name(name)?;
        let mut state = self.lock();
        let mut next = state.clone();
        let playlist = next
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == id)
            .ok_or_else(|| ServiceError::new("not_found", "local playlist is not found"))?;
        playlist.name = name;
        playlist.updated_at = now_ms();
        let updated = playlist.clone();
        local_store::save(&self.path, &next, "the playlists")?;
        *state = next;
        Ok(updated)
    }

    pub fn delete(&self, id: &str) -> Result<bool, ServiceError> {
        if !is_valid_playlist_id(id) {
            return Err(ServiceError::new("input", "invalid playlist identifier"));
        }
        let mut state = self.lock();
        let Some(index) = state
            .playlists
            .iter()
            .position(|playlist| playlist.id == id)
        else {
            return Ok(false);
        };
        let mut next = state.clone();
        next.playlists.remove(index);
        local_store::save(&self.path, &next, "the playlists")?;
        *state = next;
        Ok(true)
    }

    pub fn add_item(
        &self,
        id: &str,
        key: TrackKey,
        snapshot: PlaylistSnapshot,
    ) -> Result<LocalPlaylist, ServiceError> {
        validate_key(&key)?;
        let mut state = self.lock();
        let mut next = state.clone();
        let playlist = next
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == id)
            .ok_or_else(|| ServiceError::new("not_found", "local playlist is not found"))?;
        if playlist.items.len() >= MAX_ITEMS {
            return Err(ServiceError::new(
                "input",
                format!("at most {MAX_ITEMS} entries are supported in one playlist"),
            ));
        }
        playlist.items.push(PlaylistItem {
            key,
            snapshot: clean_snapshot(snapshot),
        });
        playlist.updated_at = now_ms();
        let updated = playlist.clone();
        local_store::save(&self.path, &next, "the playlists")?;
        *state = next;
        Ok(updated)
    }

    pub fn remove_item(&self, id: &str, index: usize) -> Result<LocalPlaylist, ServiceError> {
        let mut state = self.lock();
        let mut next = state.clone();
        let playlist = next
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == id)
            .ok_or_else(|| ServiceError::new("not_found", "local playlist is not found"))?;
        if index >= playlist.items.len() {
            return Err(ServiceError::new("input", "playlist entry is out of range"));
        }
        playlist.items.remove(index);
        playlist.updated_at = now_ms();
        let updated = playlist.clone();
        local_store::save(&self.path, &next, "the playlists")?;
        *state = next;
        Ok(updated)
    }

    pub fn move_item(
        &self,
        id: &str,
        from: usize,
        to: usize,
    ) -> Result<LocalPlaylist, ServiceError> {
        let mut state = self.lock();
        let mut next = state.clone();
        let playlist = next
            .playlists
            .iter_mut()
            .find(|playlist| playlist.id == id)
            .ok_or_else(|| ServiceError::new("not_found", "local playlist is not found"))?;
        if from >= playlist.items.len() || to >= playlist.items.len() {
            return Err(ServiceError::new("input", "playlist entry is out of range"));
        }
        if from == to {
            return Ok(playlist.clone());
        }
        let item = playlist.items.remove(from);
        playlist.items.insert(to, item);
        playlist.updated_at = now_ms();
        let updated = playlist.clone();
        local_store::save(&self.path, &next, "the playlists")?;
        *state = next;
        Ok(updated)
    }
}

/// Indices that can be played, in playlist order. A key from another source
/// with the same identifier is not considered available.
pub fn playable_indices(items: &[PlaylistItem], available: &HashSet<TrackKey>) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| available.contains(&item.key).then_some(index))
        .collect()
}

pub fn is_valid_playlist_id(value: &str) -> bool {
    value.len() == 35
        && value.starts_with("pl-")
        && value[3..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_key(key: &TrackKey) -> Result<(), ServiceError> {
    if SourceId::parse(key.source()).is_err() {
        return Err(ServiceError::new("input", "invalid playlist track source"));
    }
    let id = key.track_id();
    if id.is_empty() || id.len() > 128 || id.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(ServiceError::new(
            "input",
            "invalid playlist track identifier",
        ));
    }
    Ok(())
}

fn clean_name(name: &str) -> Result<String, ServiceError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(ServiceError::new("input", "a playlist needs a name"));
    }
    if name.chars().count() > MAX_NAME {
        return Err(ServiceError::new(
            "input",
            format!("a playlist name is limited to {MAX_NAME} characters"),
        ));
    }
    Ok(name)
}

fn clean_snapshot(mut snapshot: PlaylistSnapshot) -> PlaylistSnapshot {
    snapshot.title = clamp_text(&snapshot.title, MAX_TEXT);
    if snapshot.title.is_empty() {
        snapshot.title = "Untitled".to_string();
    }
    snapshot.version = snapshot
        .version
        .map(|s| clamp_text(&s, MAX_TEXT))
        .filter(|s| !s.is_empty());
    snapshot.artist = clamp_text(&snapshot.artist, MAX_TEXT);
    snapshot.album = snapshot
        .album
        .map(|value| clamp_text(&value, MAX_TEXT))
        .filter(|value| !value.is_empty());
    snapshot.cover_url = snapshot
        .cover_url
        .map(|value| clamp_text(&value, 2048))
        .filter(|value| !value.is_empty());
    snapshot.album_id = snapshot
        .album_id
        .map(|value| clamp_text(&value, 128))
        .filter(|value| !value.is_empty());
    snapshot.artist_ids = snapshot
        .artist_ids
        .iter()
        .map(|value| clamp_text(value, 128))
        .filter(|value| !value.is_empty())
        .take(8)
        .collect();
    if snapshot.duration_ms.is_some_and(|value| value <= 0) {
        snapshot.duration_ms = None;
    }
    snapshot
}

fn clamp_text(value: &str, max: usize) -> String {
    value.trim().chars().take(max).collect()
}

fn next_id(state: &PlaylistState) -> String {
    loop {
        let serial = PLAYLIST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let stamp = now_ms();
        let mut hasher = Sha256::new();
        hasher.update(format!("playlist\u{0}{stamp}\u{0}{serial}").as_bytes());
        let digest = format!("{:x}", hasher.finalize());
        let id = format!("pl-{}", &digest[..32]);
        if !state.playlists.iter().any(|playlist| playlist.id == id) {
            return id;
        }
    }
}

fn sanitize(state: &mut PlaylistState) -> bool {
    let mut changed = state.version != PLAYLISTS_VERSION;
    state.version = PLAYLISTS_VERSION;
    if state.playlists.len() > MAX_PLAYLISTS {
        state.playlists.truncate(MAX_PLAYLISTS);
        changed = true;
    }
    let mut ids = HashSet::new();
    state.playlists.retain_mut(|playlist| {
        if !is_valid_playlist_id(&playlist.id) || !ids.insert(playlist.id.clone()) {
            changed = true;
            return false;
        }
        let name = playlist
            .name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if name.is_empty() || name.chars().count() > MAX_NAME {
            changed = true;
            return false;
        }
        if playlist.name != name {
            playlist.name = name;
            changed = true;
        }
        if playlist.items.len() > MAX_ITEMS {
            playlist.items.truncate(MAX_ITEMS);
            changed = true;
        }
        playlist.items.retain_mut(|item| {
            if validate_key(&item.key).is_err() {
                changed = true;
                return false;
            }
            let snapshot = clean_snapshot(item.snapshot.clone());
            if snapshot != item.snapshot {
                item.snapshot = snapshot;
                changed = true;
            }
            true
        });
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
        let root = std::env::temp_dir().join(format!("project-hub-playlists-{name}-{stamp}"));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn snapshot(title: &str) -> PlaylistSnapshot {
        PlaylistSnapshot {
            title: title.to_string(),
            version: None,
            artist: "Artist".to_string(),
            album: None,
            duration_ms: Some(1000),
            cover_url: None,
            album_id: None,
            artist_ids: Vec::new(),
            available: true,
        }
    }

    fn local_key(id: &str) -> TrackKey {
        TrackKey::new("local", id)
    }

    #[test]
    fn a_playlist_can_be_created_renamed_and_deleted() {
        let dir = temp_root("crud");
        let store = LocalPlaylists::open(dir).expect("playlists");
        let created = store.create("Road trip").expect("create");
        assert_eq!(created.name, "Road trip");
        assert!(is_valid_playlist_id(&created.id));

        let renamed = store.rename(&created.id, "Night drive").expect("rename");
        assert_eq!(renamed.name, "Night drive");
        assert_eq!(store.list()[0].name, "Night drive");

        assert!(store.delete(&created.id).expect("delete"));
        assert!(store.list().is_empty());
    }

    #[test]
    fn items_are_added_removed_and_reordered() {
        let dir = temp_root("items");
        let store = LocalPlaylists::open(dir).expect("playlists");
        let playlist = store.create("Mix").expect("create");
        for (index, title) in ["one", "two", "three"].iter().enumerate() {
            store
                .add_item(
                    &playlist.id,
                    local_key(&format!("{:064x}", index + 1)),
                    snapshot(title),
                )
                .expect("add");
        }
        let current = store.get(&playlist.id).expect("playlist");
        assert_eq!(
            current
                .items
                .iter()
                .map(|item| item.snapshot.title.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "two", "three"]
        );

        let reordered = store.move_item(&playlist.id, 2, 0).expect("move");
        assert_eq!(reordered.items[0].snapshot.title, "three");
        let removed = store.remove_item(&playlist.id, 1).expect("remove");
        assert_eq!(
            removed
                .items
                .iter()
                .map(|item| item.snapshot.title.as_str())
                .collect::<Vec<_>>(),
            vec!["three", "two"]
        );
    }

    #[test]
    fn playlists_survive_a_restart() {
        let dir = temp_root("persist");
        let store = LocalPlaylists::open(dir.clone()).expect("playlists");
        let playlist = store.create("Saved").expect("create");
        store
            .add_item(&playlist.id, local_key(&"a".repeat(64)), snapshot("Track"))
            .expect("add");
        drop(store);

        let reopened = LocalPlaylists::open(dir).expect("reopen");
        let restored = reopened.get(&playlist.id).expect("playlist");
        assert_eq!(restored.name, "Saved");
        assert_eq!(restored.items.len(), 1);
        assert_eq!(restored.items[0].snapshot.title, "Track");
    }

    #[test]
    fn an_unavailable_track_stays_in_the_playlist_with_its_snapshot() {
        let dir = temp_root("unavailable");
        let store = LocalPlaylists::open(dir).expect("playlists");
        let playlist = store.create("Mix").expect("create");
        let added = store
            .add_item(
                &playlist.id,
                local_key(&"b".repeat(64)),
                snapshot("Missing file"),
            )
            .expect("add");
        assert_eq!(added.items[0].snapshot.title, "Missing file");
        // There is no availability flag in the playlist itself: the library
        // decides it on read, so the entry and its fallback are still there.
        assert_eq!(store.get(&playlist.id).expect("playlist").items.len(), 1);
    }

    #[test]
    fn playable_indices_follow_the_order_and_skip_missing_keys() {
        let items = vec![
            PlaylistItem {
                key: local_key("one"),
                snapshot: snapshot("one"),
            },
            PlaylistItem {
                key: local_key("missing"),
                snapshot: snapshot("missing"),
            },
            PlaylistItem {
                key: local_key("three"),
                snapshot: snapshot("three"),
            },
        ];
        let available = HashSet::from([local_key("one"), local_key("three")]);
        assert_eq!(playable_indices(&items, &available), vec![0, 2]);
    }

    #[test]
    fn the_same_identifier_from_another_source_is_not_the_same_entry() {
        let items = vec![PlaylistItem {
            key: local_key("same"),
            snapshot: snapshot("local"),
        }];
        let available = HashSet::from([TrackKey::new("yandex", "same")]);
        assert!(playable_indices(&items, &available).is_empty());
    }

    #[test]
    fn a_damaged_playlist_file_is_moved_aside() {
        let dir = temp_root("corrupt");
        std::fs::write(dir.join(PLAYLISTS_FILE), b"{oops").expect("write");
        let store = LocalPlaylists::open(dir.clone()).expect("open");
        assert!(store.list().is_empty());
        assert!(dir.join("playlists.corrupt.json").exists());
    }

    #[test]
    fn blank_names_and_invalid_keys_are_rejected() {
        let dir = temp_root("invalid");
        let store = LocalPlaylists::open(dir).expect("playlists");
        assert_eq!(store.create("   ").expect_err("blank").code, "input");
        let playlist = store.create("Mix").expect("create");
        let error = store
            .add_item(
                &playlist.id,
                TrackKey::new("Bad Source", "x"),
                snapshot("x"),
            )
            .expect_err("bad source");
        assert_eq!(error.code, "input");
    }
}
