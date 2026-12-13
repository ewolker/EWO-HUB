//! Persistent cache of track lyrics.
//!
//! A text is fetched from an external provider once and then shown from the
//! cache of the shell. The answer is tied to the track and to the metadata
//! that was used for the lookup: an edited local title or a different duration
//! invalidates the entry instead of showing the text of another version.
//!
//! A found text is kept until the cache is full. A negative answer is kept for
//! a short time only: a provider that was temporarily unreachable must get
//! another chance, while reopening the same panel must not repeat the search.
//!
//! The document is read on the first lyrics request, not at startup, and it is
//! written atomically through [`local_store`]. A damaged file is moved aside by
//! the shared store and the cache starts empty.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::local_store;
use super::music::TimedLine;

/// The version of the document on disk.
const CACHE_VERSION: u32 = 1;
/// How many tracks are remembered. One entry is several kilobytes at most.
const MAX_ENTRIES: usize = 512;
/// The upper bound of the whole document after serialization.
const MAX_BYTES: usize = 24 * 1024 * 1024;
/// How long a "no lyrics" answer is trusted. A found text has no such limit.
const NEGATIVE_TTL: Duration = Duration::from_secs(60 * 60);
/// Text and metadata are bounded so a damaged file cannot grow a row forever.
const MAX_TITLE_CHARS: usize = 512;
const MAX_SOURCE_CHARS: usize = 64;
const MAX_TEXT_CHARS: usize = 200_000;
const MAX_NOTE_CHARS: usize = 2_048;
const MAX_TIMED_LINES: usize = 10_000;
const MAX_LINE_CHARS: usize = 2_000;
const MAX_WORDS_PER_LINE: usize = 500;
const MAX_WORD_CHARS: usize = 200;

/// The metadata a lyrics lookup was made for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsBasis {
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
}

impl LyricsBasis {
    pub fn new(
        title: impl Into<String>,
        artist: impl Into<String>,
        album: Option<String>,
        duration_ms: Option<i64>,
    ) -> Self {
        Self {
            title: title.into(),
            artist: artist.into(),
            album,
            duration_ms,
        }
    }
}

/// A cached plain text answer. An empty text with no source is a negative
/// answer: the providers were asked and found nothing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlainLyrics {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    pub fetched_at: i64,
}

/// A cached time-coded answer. Empty lines with no source is a negative answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimedLyrics {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub lines: Vec<TimedLine>,
    pub fetched_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LyricsEntry {
    basis: LyricsBasis,
    #[serde(default)]
    plain: Option<PlainLyrics>,
    #[serde(default)]
    timed: Option<TimedLyrics>,
    #[serde(default)]
    stored_at: i64,
}

impl LyricsEntry {
    fn new(basis: LyricsBasis, stored_at: i64) -> Self {
        Self {
            basis,
            plain: None,
            timed: None,
            stored_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    entries: HashMap<String, LyricsEntry>,
}

impl Default for CacheState {
    fn default() -> Self {
        Self {
            version: CACHE_VERSION,
            entries: HashMap::new(),
        }
    }
}

/// Persistent lyrics cache of the shell.
pub struct LyricsCache {
    path: PathBuf,
    /// `None` means the file has not been read yet. Loading on the first
    /// request keeps a large document out of the startup path.
    state: Mutex<Option<CacheState>>,
}

impl LyricsCache {
    pub fn open(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::new(None),
        }
    }

    /// Builds the key of one track. The unit separator cannot appear in a
    /// source identifier, so a source and an identifier can never collide.
    pub fn key(source: &str, track_id: &str) -> String {
        format!("{source}\u{1f}{track_id}")
    }

    /// Returns a plain text answer. A positive answer has no expiry; a
    /// negative one is trusted only for [`NEGATIVE_TTL`].
    ///
    /// A hit counts as a use: a track that is opened again is evicted after
    /// the tracks that were not opened, even though all of them were stored
    /// at about the same time.
    pub fn plain(&self, key: &str, basis: &LyricsBasis) -> Option<PlainLyrics> {
        let mut slot = self.lock();
        let state = self.state(&mut slot);
        let entry = state.entries.get_mut(key)?;
        if &entry.basis != basis {
            return None;
        }
        let plain = entry.plain.clone()?;
        let answer = if positive_plain(&plain) {
            Some(plain)
        } else {
            fresh(plain.fetched_at).then_some(plain)
        };
        if answer.is_some() {
            entry.stored_at = now_ms();
        }
        answer
    }

    /// Returns a time-coded answer with the same expiry rules as [`plain`].
    pub fn timed(&self, key: &str, basis: &LyricsBasis) -> Option<TimedLyrics> {
        let mut slot = self.lock();
        let state = self.state(&mut slot);
        let entry = state.entries.get_mut(key)?;
        if &entry.basis != basis {
            return None;
        }
        let timed = entry.timed.clone()?;
        let answer = if positive_timed(&timed) {
            Some(timed)
        } else {
            fresh(timed.fetched_at).then_some(timed)
        };
        if answer.is_some() {
            entry.stored_at = now_ms();
        }
        answer
    }

    /// Remembers one plain text result. An empty text is stored as a negative
    /// answer with the current time.
    pub fn store_plain(
        &self,
        key: &str,
        basis: &LyricsBasis,
        source: Option<&str>,
        text: Option<&str>,
        note: Option<&str>,
    ) {
        let mut slot = self.lock();
        let state = self.state(&mut slot);
        let entry = entry(state, key, basis);
        let source = clean_source(source);
        let text = text
            .map(|value| clamp(value, MAX_TEXT_CHARS))
            .filter(|value| !value.is_empty());
        let (source, text) = match (source, text) {
            (Some(source), Some(text)) => (Some(source), Some(text)),
            _ => (None, None),
        };
        let note = note
            .map(|value| clamp(value, MAX_NOTE_CHARS))
            .filter(|value| !value.is_empty());
        entry.plain = Some(PlainLyrics {
            source,
            text,
            note,
            fetched_at: now_ms(),
        });
        entry.stored_at = now_ms();
        trim(&mut state.entries);
        self.save(state);
    }

    /// Remembers one time-coded result. Empty lines are stored as a negative
    /// answer with the current time.
    pub fn store_timed(
        &self,
        key: &str,
        basis: &LyricsBasis,
        source: Option<&str>,
        lines: &[TimedLine],
    ) {
        let mut slot = self.lock();
        let state = self.state(&mut slot);
        let entry = entry(state, key, basis);
        let source = clean_source(source);
        let mut lines = clean_lines(lines);
        if source.is_none() || lines.is_empty() {
            lines.clear();
        }
        let source = if lines.is_empty() { None } else { source };
        entry.timed = Some(TimedLyrics {
            source,
            lines,
            fetched_at: now_ms(),
        });
        entry.stored_at = now_ms();
        trim(&mut state.entries);
        self.save(state);
    }

    fn lock(&self) -> MutexGuard<'_, Option<CacheState>> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Reads the document once. A damaged or unreadable file yields an empty
    /// cache: the lyrics themselves still come from the providers.
    fn state<'a>(&self, slot: &'a mut Option<CacheState>) -> &'a mut CacheState {
        if slot.is_none() {
            let mut loaded: CacheState = local_store::load(&self.path)
                .ok()
                .flatten()
                .unwrap_or_default();
            let changed = sanitize(&mut loaded);
            *slot = Some(loaded);
            if changed {
                if let Some(state) = slot.as_ref() {
                    self.save(state);
                }
            }
        }
        slot.as_mut()
            .expect("the lyrics cache is loaded before it is read")
    }

    /// Writes the current document while the caller still holds the state
    /// lock, so two answers that arrive together cannot overwrite each other.
    fn save(&self, state: &CacheState) {
        // The cache is an optimization: a read-only profile must not break the
        // lyrics panel, and the next run simply asks the providers again.
        let _ = local_store::save(&self.path, state, "the lyrics cache");
    }
}

fn entry<'a>(state: &'a mut CacheState, key: &str, basis: &LyricsBasis) -> &'a mut LyricsEntry {
    let entry = state
        .entries
        .entry(key.to_string())
        .or_insert_with(|| LyricsEntry::new(basis.clone(), now_ms()));
    if &entry.basis != basis {
        *entry = LyricsEntry::new(basis.clone(), now_ms());
    }
    entry
}

fn positive_plain(plain: &PlainLyrics) -> bool {
    plain.source.is_some() && plain.text.as_deref().is_some_and(|text| !text.is_empty())
}

fn positive_timed(timed: &TimedLyrics) -> bool {
    timed.source.is_some() && !timed.lines.is_empty()
}

fn fresh(fetched_at: i64) -> bool {
    now_ms().saturating_sub(fetched_at) < NEGATIVE_TTL.as_millis() as i64
}

fn clean_source(source: Option<&str>) -> Option<String> {
    source
        .map(|value| clamp(value.trim(), MAX_SOURCE_CHARS))
        .filter(|value| !value.is_empty())
}

fn clean_lines(lines: &[TimedLine]) -> Vec<TimedLine> {
    lines
        .iter()
        .take(MAX_TIMED_LINES)
        .filter(|line| !line.text.trim().is_empty())
        .map(|line| {
            let mut line = line.clone();
            line.text = clamp(&line.text, MAX_LINE_CHARS);
            line.words.truncate(MAX_WORDS_PER_LINE);
            for word in &mut line.words {
                word.text = clamp(&word.text, MAX_WORD_CHARS);
            }
            line
        })
        .filter(|line| !line.text.is_empty())
        .collect()
}

fn trim(entries: &mut HashMap<String, LyricsEntry>) {
    while entries.len() > MAX_ENTRIES {
        remove_oldest(entries);
    }
    let mut total: usize = entries.values().map(entry_size).sum();
    while total > MAX_BYTES && entries.len() > 1 {
        if let Some(removed) = remove_oldest(entries) {
            total = total.saturating_sub(removed);
        } else {
            break;
        }
    }
}

/// Removes the oldest entry and returns the size it occupied.
fn remove_oldest(entries: &mut HashMap<String, LyricsEntry>) -> Option<usize> {
    let oldest = entries
        .iter()
        .min_by_key(|(_, entry)| entry.stored_at)
        .map(|(key, _)| key.clone())?;
    entries.remove(&oldest).map(|entry| entry_size(&entry))
}

fn entry_size(entry: &LyricsEntry) -> usize {
    serde_json::to_vec(entry)
        .map(|value| value.len())
        .unwrap_or_default()
}

fn sanitize(state: &mut CacheState) -> bool {
    let mut changed = state.version != CACHE_VERSION;
    state.version = CACHE_VERSION;
    let before = state.entries.len();
    state.entries.retain(|key, _| valid_key(key));
    for entry in state.entries.values_mut() {
        changed |= clean_entry(entry);
    }
    trim(&mut state.entries);
    changed || state.entries.len() != before
}

fn valid_key(key: &str) -> bool {
    let Some((source, track_id)) = key.split_once('\u{1f}') else {
        return false;
    };
    !source.is_empty()
        && source.len() <= MAX_SOURCE_CHARS
        && !source.chars().any(char::is_control)
        && !track_id.is_empty()
        && track_id.len() <= 256
        && !track_id.chars().any(char::is_control)
}

/// Cleans one entry and reports whether its stored form changed.
fn clean_entry(entry: &mut LyricsEntry) -> bool {
    let mut changed = false;
    changed |= clean_text(&mut entry.basis.title, MAX_TITLE_CHARS);
    changed |= clean_text(&mut entry.basis.artist, MAX_TITLE_CHARS);
    changed |= clean_optional(&mut entry.basis.album, MAX_TITLE_CHARS);
    if entry.basis.duration_ms.is_some_and(|value| value <= 0) {
        entry.basis.duration_ms = None;
        changed = true;
    }
    if entry.stored_at < 0 {
        entry.stored_at = 0;
        changed = true;
    }
    if let Some(plain) = &mut entry.plain {
        changed |= clean_optional(&mut plain.source, MAX_SOURCE_CHARS);
        changed |= clean_optional(&mut plain.text, MAX_TEXT_CHARS);
        changed |= clean_optional(&mut plain.note, MAX_NOTE_CHARS);
        if plain.text.is_none() || plain.source.is_none() {
            if plain.text.is_some() {
                plain.text = None;
                changed = true;
            }
            if plain.source.is_some() {
                plain.source = None;
                changed = true;
            }
        }
    }
    if let Some(timed) = &mut entry.timed {
        changed |= clean_optional(&mut timed.source, MAX_SOURCE_CHARS);
        let lines = clean_lines(&timed.lines);
        if lines != timed.lines {
            timed.lines = lines;
            changed = true;
        }
        if timed.lines.is_empty() || timed.source.is_none() {
            if !timed.lines.is_empty() {
                timed.lines.clear();
                changed = true;
            }
            if timed.source.is_some() {
                timed.source = None;
                changed = true;
            }
        }
    }
    changed
}

fn clean_text(value: &mut String, max: usize) -> bool {
    let cleaned = clamp(value, max);
    if *value == cleaned {
        return false;
    }
    *value = cleaned;
    true
}

fn clean_optional(value: &mut Option<String>, max: usize) -> bool {
    let Some(current) = value.as_ref() else {
        return false;
    };
    let cleaned = clamp(current.trim(), max);
    if cleaned.is_empty() {
        *value = None;
        return true;
    }
    if *current == cleaned {
        return false;
    }
    *value = Some(cleaned);
    true
}

fn clamp(value: &str, max: usize) -> String {
    value.trim().chars().take(max).collect()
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

    fn temp_file(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-lyrics-{name}-{stamp}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("lyrics.json")
    }

    fn basis(title: &str) -> LyricsBasis {
        LyricsBasis::new(title, "Artist", Some("Album".to_string()), Some(180_000))
    }

    fn line(text: &str, start: i64) -> TimedLine {
        TimedLine {
            text: text.to_string(),
            start_ms: start,
            end_ms: start + 1_000,
            words: Vec::new(),
        }
    }

    #[test]
    fn a_plain_text_survives_a_restart() {
        let path = temp_file("plain");
        let key = LyricsCache::key("yandex", "123");
        {
            let cache = LyricsCache::open(path.clone());
            cache.store_plain(
                &key,
                &basis("Song"),
                Some("genius"),
                Some("First line\nSecond line"),
                None,
            );
        }
        let cache = LyricsCache::open(path);
        let cached = cache.plain(&key, &basis("Song")).expect("cached text");
        assert_eq!(cached.source.as_deref(), Some("genius"));
        assert_eq!(cached.text.as_deref(), Some("First line\nSecond line"));
    }

    #[test]
    fn time_coded_lines_survive_a_restart() {
        let path = temp_file("timed");
        let key = LyricsCache::key("hitmoz", "42");
        {
            let cache = LyricsCache::open(path.clone());
            cache.store_timed(
                &key,
                &basis("Song"),
                Some("lrclib"),
                &[line("One", 0), line("Two", 1_000)],
            );
        }
        let cache = LyricsCache::open(path);
        let cached = cache.timed(&key, &basis("Song")).expect("cached lines");
        assert_eq!(cached.source.as_deref(), Some("lrclib"));
        assert_eq!(cached.lines.len(), 2);
        assert_eq!(cached.lines[1].text, "Two");
    }

    #[test]
    fn changed_metadata_is_a_miss() {
        let path = temp_file("basis");
        let key = LyricsCache::key("local", "abc");
        let cache = LyricsCache::open(path);
        cache.store_plain(&key, &basis("Song"), Some("genius"), Some("Text"), None);
        assert!(cache.plain(&key, &basis("Song")).is_some());
        assert!(cache.plain(&key, &basis("Another song")).is_none());
    }

    #[test]
    fn a_negative_answer_expires_but_a_found_text_does_not() {
        let path = temp_file("negative");
        let key = LyricsCache::key("yandex", "1");
        let cache = LyricsCache::open(path);
        cache.store_plain(&key, &basis("Song"), None, None, None);
        assert!(cache.plain(&key, &basis("Song")).is_some());
        {
            let mut slot = cache.lock();
            let state = slot.as_mut().expect("loaded");
            let plain = state
                .entries
                .get_mut(&key)
                .and_then(|entry| entry.plain.as_mut())
                .expect("entry");
            plain.fetched_at = now_ms() - NEGATIVE_TTL.as_millis() as i64 - 1;
        }
        assert!(cache.plain(&key, &basis("Song")).is_none());

        cache.store_plain(&key, &basis("Song"), Some("genius"), Some("Text"), None);
        {
            let mut slot = cache.lock();
            let state = slot.as_mut().expect("loaded");
            let plain = state
                .entries
                .get_mut(&key)
                .and_then(|entry| entry.plain.as_mut())
                .expect("entry");
            plain.fetched_at = 0;
        }
        assert!(cache.plain(&key, &basis("Song")).is_some());
    }

    #[test]
    fn a_damaged_file_is_moved_aside() {
        let path = temp_file("corrupt");
        std::fs::write(&path, b"{oops").expect("write");
        let cache = LyricsCache::open(path.clone());
        let key = LyricsCache::key("yandex", "1");
        assert!(cache.plain(&key, &basis("Song")).is_none());
        assert!(path.with_extension("corrupt.json").exists());
    }

    #[test]
    fn the_oldest_entries_are_evicted_first() {
        let mut entries = HashMap::new();
        for index in 0..MAX_ENTRIES + 5 {
            entries.insert(
                format!("yandex\u{1f}{index}"),
                LyricsEntry::new(basis("Song"), index as i64),
            );
        }
        trim(&mut entries);
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert!(!entries.contains_key("yandex\u{1f}0"));
        assert!(entries.contains_key(&format!("yandex\u{1f}{}", MAX_ENTRIES + 4)));
    }

    #[test]
    fn a_used_entry_is_evicted_after_the_unused_ones() {
        let cache = LyricsCache::open(temp_file("touch"));
        let basis = basis("Song");
        let used = LyricsCache::key("yandex", "used");
        cache.store_plain(&used, &basis, Some("genius"), Some("Text"), None);
        {
            let mut slot = cache.lock();
            let state = slot.as_mut().expect("loaded");
            state.entries.get_mut(&used).expect("used").stored_at = 0;
            for index in 0..MAX_ENTRIES - 1 {
                state.entries.insert(
                    LyricsCache::key("yandex", &format!("other{index}")),
                    LyricsEntry::new(basis.clone(), index as i64 + 1),
                );
            }
        }
        assert!(cache.plain(&used, &basis).is_some());
        cache.store_plain(
            &LyricsCache::key("yandex", "new"),
            &basis,
            Some("genius"),
            Some("New"),
            None,
        );
        let mut slot = cache.lock();
        let state = slot.as_mut().expect("loaded");
        assert!(state.entries.contains_key(&used));
        assert!(!state
            .entries
            .contains_key(&LyricsCache::key("yandex", "other0")));
        assert!(state
            .entries
            .contains_key(&LyricsCache::key("yandex", "new")));
    }

    #[test]
    fn a_key_without_a_source_is_rejected() {
        let mut state = CacheState::default();
        state
            .entries
            .insert("bad-key".to_string(), LyricsEntry::new(basis("Song"), 1));
        assert!(sanitize(&mut state));
        assert!(state.entries.is_empty());
    }
}
