//! Host-side pagination for the music and media services.
//!
//! A module never builds a cursor itself: the host keeps a short-lived
//! snapshot of the ordered identifiers and returns a signed opaque cursor.
//! The signature makes a hand-edited cursor fail validation instead of
//! silently skipping or repeating items. The snapshot also keeps the order
//! stable when the account or the listening history changes between pages.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Page size used when a module does not ask for a specific one.
pub const DEFAULT_PAGE_LIMIT: usize = 50;
/// Upper bound of one page. Together with the default it keeps a page well
/// below the 256 KiB host call buffer.
pub const MAX_PAGE_LIMIT: usize = 100;
/// Snapshots older than this are not accepted. A page session is a short
/// interaction, not a cache.
const PAGE_TTL: Duration = Duration::from_secs(600);
/// A module normally has one active pagination session; keep a little room
/// for a second window or a race between two views.
const MAX_PAGES: usize = 32;

/// Why a cursor could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorError {
    /// The cursor is malformed, tampered with, or belongs to another owner.
    Invalid,
    /// The snapshot expired or was evicted.
    Expired,
}

impl CursorError {
    pub fn message(self) -> &'static str {
        match self {
            CursorError::Invalid => "the pagination cursor is invalid",
            CursorError::Expired => "the pagination cursor has expired",
        }
    }
}

/// One page returned to a caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
    pub total: usize,
}

struct Snapshot<T> {
    owner: String,
    kind: &'static str,
    items: Vec<T>,
    created: Instant,
}

/// Bounded, signed cursor store.
pub struct PageStore<T> {
    key: [u8; 32],
    pages: Mutex<HashMap<String, Snapshot<T>>>,
}

impl<T: Clone> PageStore<T> {
    pub fn new() -> Self {
        Self {
            key: new_key(),
            pages: Mutex::new(HashMap::new()),
        }
    }

    /// Starts a page session and returns its first page.
    pub fn first(&self, owner: &str, kind: &'static str, items: Vec<T>, limit: usize) -> Page<T> {
        let limit = limit.clamp(1, MAX_PAGE_LIMIT);
        if items.is_empty() {
            return Page {
                items: Vec::new(),
                next_cursor: None,
                total: 0,
            };
        }
        // A collection that fits one page needs no snapshot at all.
        if items.len() <= limit {
            let total = items.len();
            return Page {
                items,
                next_cursor: None,
                total,
            };
        }
        let id = new_id();
        {
            let mut pages = self
                .pages
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            prune(&mut pages);
            pages.insert(
                id.clone(),
                Snapshot {
                    owner: owner.to_string(),
                    kind,
                    items,
                    created: Instant::now(),
                },
            );
        }
        self.slice(&id, owner, kind, 0, limit)
            .unwrap_or_else(|_| Page {
                items: Vec::new(),
                next_cursor: None,
                total: 0,
            })
    }

    /// Returns the page addressed by `cursor`.
    pub fn next(
        &self,
        owner: &str,
        kind: &'static str,
        cursor: &str,
        limit: usize,
    ) -> Result<Page<T>, CursorError> {
        let (id, offset) = self.parse(cursor).ok_or(CursorError::Invalid)?;
        self.slice(&id, owner, kind, offset, limit.clamp(1, MAX_PAGE_LIMIT))
    }

    fn slice(
        &self,
        id: &str,
        owner: &str,
        kind: &'static str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<T>, CursorError> {
        let mut pages = self
            .pages
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune(&mut pages);
        let snapshot = pages.get(id).ok_or(CursorError::Expired)?;
        if snapshot.owner != owner || snapshot.kind != kind {
            return Err(CursorError::Invalid);
        }
        let total = snapshot.items.len();
        if offset > total {
            return Err(CursorError::Invalid);
        }
        let end = offset.saturating_add(limit).min(total);
        let items = snapshot.items[offset..end].to_vec();
        let next_cursor = (end < total).then(|| self.make_cursor(id, end));
        Ok(Page {
            items,
            next_cursor,
            total,
        })
    }

    fn make_cursor(&self, id: &str, offset: usize) -> String {
        let payload = format!("v1.{id}.{offset}");
        let signature = hmac_sha256(&self.key, payload.as_bytes());
        format!("{payload}.{}", hex(&signature[..16]))
    }

    fn parse(&self, cursor: &str) -> Option<(String, usize)> {
        let mut parts = cursor.split('.');
        if parts.next()? != "v1" {
            return None;
        }
        let id = parts.next()?;
        if id.is_empty() || id.len() > 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let offset = parts.next()?.parse::<usize>().ok()?;
        let signature = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let payload = format!("v1.{id}.{offset}");
        let expected = hex(&hmac_sha256(&self.key, payload.as_bytes())[..16]);
        if !constant_time_eq(expected.as_bytes(), signature.as_bytes()) {
            return None;
        }
        Some((id.to_string(), offset))
    }
}

impl<T: Clone> Default for PageStore<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads and validates the optional `limit` argument.
pub fn limit_from_args(args: &Value, default: usize) -> Result<usize, &'static str> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(default.clamp(1, MAX_PAGE_LIMIT)),
        Some(value) => value
            .as_u64()
            .map(|value| value as usize)
            .filter(|value| *value > 0 && *value <= MAX_PAGE_LIMIT)
            .ok_or("'limit' must be between 1 and 100"),
    }
}

/// Reads the optional `cursor` argument. An empty string means "start over".
pub fn cursor_from_args(args: &Value) -> Result<Option<&str>, &'static str> {
    match args.get("cursor") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if value.is_empty() => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err("'cursor' must be a string"),
    }
}

fn prune<T>(pages: &mut HashMap<String, Snapshot<T>>) {
    let now = Instant::now();
    pages.retain(|_, page| now.duration_since(page.created) < PAGE_TTL);
    while pages.len() >= MAX_PAGES {
        let oldest = pages
            .iter()
            .min_by_key(|(_, page)| page.created)
            .map(|(id, _)| id.clone());
        let Some(oldest) = oldest else {
            break;
        };
        pages.remove(&oldest);
    }
}

fn new_key() -> [u8; 32] {
    let mut seed = Vec::with_capacity(32);
    for round in 0..4u64 {
        seed.extend_from_slice(&RandomState::new().hash_one(round).to_le_bytes());
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&Sha256::digest(&seed));
    key
}

/// Short random identifier of one snapshot. It is not a secret: the cursor is
/// protected by the signature, and an identifier that is not in the store is
/// simply unknown.
fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut seed = [0u8; 32];
    seed[..8].copy_from_slice(&u64::from(std::process::id()).to_le_bytes());
    seed[8..16].copy_from_slice(&NEXT.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    seed[16..24].copy_from_slice(&RandomState::new().hash_one(0u64).to_le_bytes());
    seed[24..32].copy_from_slice(&RandomState::new().hash_one(1u64).to_le_bytes());
    hex(&Sha256::digest(seed)[..8])
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Compares two byte strings without returning early on the first mismatch.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in left.iter().zip(right) {
        diff |= left ^ right;
    }
    diff == 0
}

/// Minimal HMAC-SHA256 so the service does not pull in another dependency.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        key_block[..digest.len()].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; BLOCK];
    let mut outer_pad = [0x5cu8; BLOCK];
    for index in 0..BLOCK {
        inner_pad[index] ^= key_block[index];
        outer_pad[index] ^= key_block[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(data);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner);
    let digest = outer.finalize();
    let mut result = [0u8; 32];
    result.copy_from_slice(&digest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use serde_json::json;

    #[test]
    fn pages_follow_the_original_order_without_duplicates() {
        let store = PageStore::new();
        let items: Vec<String> = (0..120).map(|index| format!("item-{index}")).collect();
        let first = store.first("module", "liked", items.clone(), 50);
        assert_eq!(first.items, items[..50]);
        assert_eq!(first.total, 120);
        let cursor = first.next_cursor.expect("next page exists");

        let second = store
            .next("module", "liked", &cursor, 50)
            .expect("second page");
        assert_eq!(second.items, items[50..100]);
        let cursor = second.next_cursor.expect("next page exists");

        let third = store
            .next("module", "liked", &cursor, 50)
            .expect("third page");
        assert_eq!(third.items, items[100..]);
        assert!(third.next_cursor.is_none());

        let mut seen = first.items;
        seen.extend(second.items);
        seen.extend(third.items);
        assert_eq!(seen, items);
        let unique: std::collections::HashSet<_> = seen.iter().collect();
        assert_eq!(unique.len(), items.len());
    }

    #[test]
    fn an_empty_list_has_no_cursor() {
        let store: PageStore<String> = PageStore::new();
        let page = store.first("module", "history", Vec::new(), 50);
        assert!(page.items.is_empty());
        assert!(page.next_cursor.is_none());
        assert_eq!(page.total, 0);
    }

    #[test]
    fn a_list_that_fits_one_page_needs_no_snapshot() {
        let store: PageStore<String> = PageStore::new();
        let items = vec!["a".to_string(), "b".to_string()];
        let page = store.first("module", "liked", items.clone(), 50);
        assert_eq!(page.items, items);
        assert_eq!(page.total, 2);
        assert!(page.next_cursor.is_none());
    }

    #[test]
    fn a_tampered_cursor_is_rejected() {
        let store = PageStore::new();
        let page = store.first("module", "liked", vec!["a", "b", "c"], 2);
        let cursor = page.next_cursor.expect("next page exists");
        let mut parts: Vec<&str> = cursor.split('.').collect();
        assert_eq!(parts.len(), 4);
        parts[2] = "0";
        let tampered = parts.join(".");
        assert_eq!(
            store.next("module", "liked", &tampered, 2),
            Err(CursorError::Invalid)
        );
    }

    #[test]
    fn a_cursor_belongs_to_one_owner_and_kind() {
        let store = PageStore::new();
        let page = store.first("module-a", "liked", vec!["a", "b", "c"], 2);
        let cursor = page.next_cursor.expect("next page exists");
        assert_eq!(
            store.next("module-b", "liked", &cursor, 2),
            Err(CursorError::Invalid)
        );
        assert_eq!(
            store.next("module-a", "history", &cursor, 2),
            Err(CursorError::Invalid)
        );
    }

    #[test]
    fn an_expired_snapshot_is_rejected() {
        let store: PageStore<&str> = PageStore::new();
        let page = store.first("module", "history", vec!["a", "b"], 1);
        let cursor = page.next_cursor.expect("next page exists");
        // The test constructor uses the normal TTL; evicting is equivalent to
        // expiry and is deterministic, so it is used here instead of sleeping.
        store
            .pages
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        assert_eq!(
            store.next("module", "history", &cursor, 1),
            Err(CursorError::Expired)
        );
    }

    #[test]
    fn limits_are_range_checked() {
        assert_eq!(limit_from_args(&json!({}), 50), Ok(50));
        assert_eq!(limit_from_args(&json!({ "limit": 1 }), 50), Ok(1));
        assert_eq!(limit_from_args(&json!({ "limit": 100 }), 50), Ok(100));
        assert!(limit_from_args(&json!({ "limit": 0 }), 50).is_err());
        assert!(limit_from_args(&json!({ "limit": 101 }), 50).is_err());
        assert!(limit_from_args(&json!({ "limit": "50" }), 50).is_err());
        assert!(limit_from_args(&json!({ "limit": -1 }), 50).is_err());
    }

    #[test]
    fn cursors_are_optional_strings() {
        assert_eq!(cursor_from_args(&json!({})), Ok(None));
        assert_eq!(cursor_from_args(&json!({ "cursor": null })), Ok(None));
        assert_eq!(cursor_from_args(&json!({ "cursor": "" })), Ok(None));
        assert_eq!(
            cursor_from_args(&json!({ "cursor": "v1.abc.50.def" })),
            Ok(Some("v1.abc.50.def"))
        );
        assert!(cursor_from_args(&json!({ "cursor": 7 })).is_err());
    }

    #[test]
    fn signatures_are_compared_byte_for_byte() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn hmac_sha256_matches_the_rfc_vector() {
        // RFC 4231, test case 1.
        let key = [0x0b_u8; 20];
        let digest = hmac_sha256(&key, b"Hi There");
        assert_eq!(
            base64::engine::general_purpose::STANDARD.encode(digest),
            "sDRMYdjbOFNcqK/OrwvxK4gdwgDJgz2nJuk3bC4yz/c="
        );
    }
}
