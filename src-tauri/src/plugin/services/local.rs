//! Local audio library owned by the host.
//!
//! The library keeps metadata of files the user explicitly selected in the
//! native dialog. It never scans directories and never watches the file
//! system: a file appears here only after an import, and a missing file stays
//! in the list with `available = false` so the listener can see what happened.
//!
//! The JSON store is written atomically. A new record derives its identifier
//! from a hash of the normalized canonical path: stable across restarts,
//! independent of the path text and never exposed as a file-system location to
//! the interface. Older records keep their stored identifier and a relink
//! never changes it, so a playlist entry survives a moved file. Cover art is
//! copied into a content-addressed cache next to the library; original files
//! are only ever read.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use lofty::picture::PictureType;
use lofty::prelude::{Accessor, AudioFile, ItemKey, TaggedFileExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::local_store;
use super::music::ServiceError;
use super::stream_cache::PreparedStream;

const LIBRARY_FILE: &str = "library.json";
const COVERS_DIR: &str = "covers";
const AUDIO_EXTENSIONS: [&str; 4] = ["mp3", "flac", "wav", "m4a"];
const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRACKS: usize = 100_000;
const MAX_TEXT: usize = 512;
const LIBRARY_VERSION: u32 = 1;
const IMPORT_WORKERS: usize = 4;

static COVER_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One imported file. The absolute path is host-only and is never serialized
/// into a module view or an IPC list entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalTrack {
    /// Stable identifier. New records derive it from the normalized canonical
    /// path; old records keep the identifier they were stored with, so a relink
    /// never changes the key of an existing playlist entry.
    pub id: String,
    pub path: String,
    /// Tag values read from the file. They are never changed by an edit.
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub album_artist: Option<String>,
    #[serde(default)]
    pub track_number: Option<u32>,
    #[serde(default)]
    pub year: Option<u32>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    /// File name inside the cover cache, never a full path.
    #[serde(default)]
    pub cover: Option<String>,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub added_at: i64,
    /// User edits. Only the fields the listener changed are present.
    #[serde(default)]
    pub overrides: Option<TrackMetadata>,
}

/// Editable metadata of a local recording. Every field is optional because the
/// same shape is used for a sparse override set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrackMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
}

impl TrackMetadata {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.artist.is_none()
            && self.album.is_none()
            && self.album_artist.is_none()
            && self.track_number.is_none()
            && self.year.is_none()
            && self.genre.is_none()
    }
}

/// Effective values: the original tag unless the listener overrode a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveMetadata {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
}

impl LocalTrack {
    pub fn original_metadata(&self) -> TrackMetadata {
        TrackMetadata {
            title: Some(self.title.clone()),
            artist: non_empty(&self.artist),
            album: self.album.clone(),
            album_artist: self.album_artist.clone(),
            track_number: self.track_number,
            year: self.year,
            genre: self.genre.clone(),
        }
    }

    pub fn effective_metadata(&self) -> EffectiveMetadata {
        let overrides = self.overrides.as_ref();
        EffectiveMetadata {
            title: overrides
                .and_then(|value| value.title.clone())
                .unwrap_or_else(|| self.title.clone()),
            artist: overrides
                .and_then(|value| value.artist.clone())
                .unwrap_or_else(|| self.artist.clone()),
            album: overrides
                .and_then(|value| value.album.clone())
                .or_else(|| self.album.clone()),
            album_artist: overrides
                .and_then(|value| value.album_artist.clone())
                .or_else(|| self.album_artist.clone()),
            track_number: overrides
                .and_then(|value| value.track_number)
                .or(self.track_number),
            year: overrides.and_then(|value| value.year).or(self.year),
            genre: overrides
                .and_then(|value| value.genre.clone())
                .or_else(|| self.genre.clone()),
        }
    }
}

/// Metadata read from one file.
#[derive(Debug, Clone, Default)]
pub struct ProbedTrack {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_ms: Option<i64>,
    pub cover: Option<ProbedCover>,
}

/// Embedded artwork before it is written into the cache.
#[derive(Debug, Clone)]
pub struct ProbedCover {
    pub data: Vec<u8>,
    pub mime: String,
}

/// Reads tags from one file. The trait is the test seam: the library itself
/// has no dependency on an audio decoder, and a test can supply deterministic
/// metadata without a real recording.
pub trait TrackProbe: Send + Sync {
    fn probe(&self, path: &Path) -> Result<ProbedTrack, String>;
}

/// Production probe based on Lofty. Only tags and stream properties are read;
/// audio data is never decoded.
pub struct LoftyProbe;

impl TrackProbe for LoftyProbe {
    fn probe(&self, path: &Path) -> Result<ProbedTrack, String> {
        let tagged = lofty::read_from_path(path)
            .map_err(|err| format!("cannot read audio metadata: {err}"))?;
        let duration_ms = {
            let millis = tagged.properties().duration().as_millis();
            (millis > 0 && millis <= u128::from(i64::MAX as u64)).then_some(millis as i64)
        };
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
        let mut probed = ProbedTrack {
            duration_ms,
            ..Default::default()
        };
        let Some(tag) = tag else {
            return Ok(probed);
        };
        probed.title = clean(tag.title().as_deref());
        probed.artist = clean(tag.artist().as_deref());
        probed.album = clean(tag.album().as_deref());
        probed.album_artist = clean(tag.get_string(&ItemKey::AlbumArtist));
        probed.track_number = tag.track();
        probed.year = tag.year();
        probed.genre = clean(tag.genre().as_deref());
        let pictures = tag.pictures();
        let picture = pictures
            .iter()
            .find(|picture| picture.pic_type() == PictureType::CoverFront)
            .or_else(|| pictures.first());
        if let Some(picture) = picture {
            if !picture.data().is_empty() && picture.data().len() <= MAX_COVER_BYTES {
                probed.cover = Some(ProbedCover {
                    data: picture.data().to_vec(),
                    mime: picture
                        .mime_type()
                        .map(|mime| mime.as_str().to_string())
                        .unwrap_or_default(),
                });
            }
        }
        Ok(probed)
    }
}

/// Resolves a local track identifier into a playable link. Implemented by the
/// host service that owns the Tauri asset scope.
pub trait LocalStreamProvider: Send + Sync {
    fn prepare_stream(&self, track_id: &str) -> Result<PreparedStream, ServiceError>;
}

/// Result of an import of one or more selected files.
#[derive(Debug, Default)]
pub struct ImportSummary {
    pub imported: usize,
    pub duplicates: usize,
    pub failures: Vec<ImportFailure>,
}

#[derive(Debug, Clone)]
pub struct ImportFailure {
    /// File name only: an absolute path never leaves the host.
    pub name: String,
    pub message: String,
}

/// One changed field of a relink candidate. Field names are stable keys for
/// the interface, not sentences.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelinkDifference {
    pub field: String,
    pub before: String,
    pub after: String,
}

/// A replacement file that has been inspected but not applied yet. It stays
/// inside the host; the shell receives only the preview.
#[derive(Debug, Clone)]
pub struct RelinkPlan {
    pub track_id: String,
    pub path: PathBuf,
    pub probed: ProbedTrack,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_ms: Option<i64>,
    pub differences: Vec<RelinkDifference>,
    pub requires_confirmation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    tracks: Vec<LocalTrack>,
}

impl Default for LibraryState {
    fn default() -> Self {
        Self {
            version: LIBRARY_VERSION,
            tracks: Vec::new(),
        }
    }
}

enum PreparedImport {
    Duplicate(String),
    Track(Box<LocalTrack>),
}

/// Result of an import run. `applied` is false when the batch was canceled or
/// could not be persisted, so a scan must not reconcile availability then.
pub(crate) struct IngestOutcome {
    pub summary: ImportSummary,
    pub cancelled: bool,
    pub applied: bool,
}

/// Persistent local library and its cover cache.
pub struct LocalLibrary {
    path: PathBuf,
    covers_dir: PathBuf,
    probe: Arc<dyn TrackProbe>,
    state: Mutex<LibraryState>,
}

impl LocalLibrary {
    pub fn open(root: PathBuf) -> crate::core::error::AppResult<Self> {
        Self::open_with_probe(root, Arc::new(LoftyProbe))
    }

    /// Opens the library, tolerating a damaged JSON file: the broken store is
    /// moved aside and the library starts empty instead of blocking startup.
    pub fn open_with_probe(
        root: PathBuf,
        probe: Arc<dyn TrackProbe>,
    ) -> crate::core::error::AppResult<Self> {
        let covers_dir = root.join(COVERS_DIR);
        std::fs::create_dir_all(&covers_dir)?;
        let path = root.join(LIBRARY_FILE);
        let mut state: LibraryState = local_store::load(&path)
            .map_err(crate::core::error::AppError::Config)?
            .unwrap_or_default();
        let changed = sanitize(&mut state);
        let library = Self {
            path,
            covers_dir,
            probe,
            state: Mutex::new(state),
        };
        if changed {
            let state = library.lock().clone();
            library
                .save_locked(&state)
                .map_err(|err| crate::core::error::AppError::Config(err.message))?;
        }
        Ok(library)
    }

    fn lock(&self) -> MutexGuard<'_, LibraryState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn covers_dir(&self) -> &Path {
        &self.covers_dir
    }

    /// Snapshot in import order.
    pub fn tracks(&self) -> Vec<LocalTrack> {
        self.lock().tracks.clone()
    }

    pub fn get(&self, id: &str) -> Option<LocalTrack> {
        if !is_valid_track_id(id) {
            return None;
        }
        self.lock()
            .tracks
            .iter()
            .find(|track| track.id == id)
            .cloned()
    }

    /// Re-checks every stored path. A missing file keeps its record and is
    /// marked unavailable; a restored file becomes playable again.
    pub fn refresh_availability(&self) -> bool {
        // File checks happen before the lock: a slow or disconnected drive
        // must not block playback or a metadata edit.
        let checks: HashMap<String, bool> = self
            .tracks()
            .into_iter()
            .map(|track| {
                let available = Path::new(&track.path).is_file();
                (track.id, available)
            })
            .collect();
        let mut state = self.lock();
        let mut changed = false;
        for track in &mut state.tracks {
            let Some(available) = checks.get(&track.id).copied() else {
                continue;
            };
            if track.available != available {
                track.available = available;
                changed = true;
            }
        }
        if changed {
            let _ = self.save_locked(&state);
        }
        changed
    }

    /// Validates that the track still has a readable file and marks it
    /// unavailable otherwise. The returned path is host-only.
    pub fn require_playable(&self, id: &str) -> Result<(LocalTrack, PathBuf), ServiceError> {
        let track = self
            .get(id)
            .ok_or_else(|| ServiceError::new("not_found", "local track is not in the library"))?;
        let path = PathBuf::from(&track.path);
        if path.is_file() {
            return Ok((track, path));
        }
        self.mark_unavailable(&track.id);
        Err(unavailable_error(&track.title))
    }

    fn mark_unavailable(&self, id: &str) {
        let mut state = self.lock();
        let Some(track) = state.tracks.iter_mut().find(|track| track.id == id) else {
            return;
        };
        if !track.available {
            return;
        }
        track.available = false;
        let _ = self.save_locked(&state);
    }

    /// Imports files selected by the user. Tag reading runs on a small bounded
    /// worker pool; the library itself is updated once, under one lock.
    pub fn import(&self, paths: &[PathBuf]) -> ImportSummary {
        self.import_with_control(paths, None, &|_| {}).summary
    }

    /// Imports a batch and reports whether it was committed. The optional
    /// cancellation flag stops the workers before the state is changed.
    pub(crate) fn import_with_control(
        &self,
        paths: &[PathBuf],
        cancel: Option<&AtomicBool>,
        on_progress: &(dyn Fn(usize) + Sync),
    ) -> IngestOutcome {
        if paths.is_empty() {
            return IngestOutcome {
                summary: ImportSummary::default(),
                cancelled: false,
                applied: true,
            };
        }
        let existing: HashMap<String, String> = self
            .tracks()
            .into_iter()
            .map(|track| (normalized_key(Path::new(&track.path)), track.id))
            .collect();
        let workers = paths.len().clamp(1, IMPORT_WORKERS);
        let next = AtomicUsize::new(0);
        let done = AtomicUsize::new(0);
        let results: Mutex<Vec<(usize, Result<PreparedImport, ImportFailure>)>> =
            Mutex::new(Vec::with_capacity(paths.len()));

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = paths.get(index) else {
                        break;
                    };
                    let outcome = self.prepare(path, &existing);
                    results
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push((index, outcome));
                    let completed = done.fetch_add(1, Ordering::Relaxed) + 1;
                    on_progress(completed);
                });
            }
        });

        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return IngestOutcome {
                summary: ImportSummary::default(),
                cancelled: true,
                applied: false,
            };
        }

        let mut results = results
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        results.sort_by_key(|(index, _)| *index);

        let mut summary = ImportSummary::default();
        let mut guard = self.lock();
        let mut next_state = guard.clone();
        let mut additions = Vec::new();
        let mut restored = Vec::new();
        let mut skipped = 0usize;
        for (_, outcome) in results {
            match outcome {
                Ok(PreparedImport::Duplicate(id)) => {
                    if let Some(track) = next_state.tracks.iter_mut().find(|track| track.id == id) {
                        if !track.available {
                            track.available = true;
                            restored.push(id);
                        }
                    }
                    summary.duplicates += 1;
                }
                Ok(PreparedImport::Track(track)) => {
                    let track = *track;
                    let duplicate = next_state.tracks.iter().any(|item| {
                        item.id == track.id
                            || normalized_key(Path::new(&item.path))
                                == normalized_key(Path::new(&track.path))
                    });
                    if duplicate {
                        summary.duplicates += 1;
                    } else if next_state.tracks.len() >= MAX_TRACKS {
                        skipped += 1;
                    } else {
                        additions.push(track.id.clone());
                        next_state.tracks.push(track);
                        summary.imported += 1;
                    }
                }
                Err(failure) => summary.failures.push(failure),
            }
        }
        if skipped > 0 {
            summary.failures.push(ImportFailure {
                name: "library".to_string(),
                message: format!(
                    "{skipped} recordings were not added: the library is limited to {MAX_TRACKS}"
                ),
            });
        }

        if !additions.is_empty() || !restored.is_empty() {
            if let Err(err) = self.save_locked(&next_state) {
                // The in-memory list and the disk must not diverge: the batch
                // is rolled back and reported as one failure.
                summary.imported = 0;
                summary.duplicates = 0;
                summary.failures.push(ImportFailure {
                    name: "library".to_string(),
                    message: err.message,
                });
                return IngestOutcome {
                    summary,
                    cancelled: false,
                    applied: false,
                };
            }
        }
        *guard = next_state;
        IngestOutcome {
            summary,
            cancelled: false,
            applied: true,
        }
    }

    fn prepare(
        &self,
        input: &Path,
        existing: &HashMap<String, String>,
    ) -> Result<PreparedImport, ImportFailure> {
        let name = display_name(input);
        if !is_supported_audio(input) {
            return Err(ImportFailure {
                name,
                message: "unsupported audio format".to_string(),
            });
        }
        let path = canonical_path(input).map_err(|message| ImportFailure {
            name: name.clone(),
            message,
        })?;
        let key = normalized_key(&path);
        if let Some(id) = existing.get(&key) {
            return Ok(PreparedImport::Duplicate(id.clone()));
        }
        let probed = self.probe.probe(&path).map_err(|message| ImportFailure {
            name: name.clone(),
            message,
        })?;
        Ok(PreparedImport::Track(Box::new(self.track_from_probe(
            &path,
            &probed,
            track_id_for(&path),
            now_ms(),
        ))))
    }

    fn track_from_probe(
        &self,
        path: &Path,
        probed: &ProbedTrack,
        id: String,
        added_at: i64,
    ) -> LocalTrack {
        let title = clean_bounded(probed.title.as_deref(), MAX_TEXT)
            .or_else(|| {
                file_stem_title(path).map(|title| title.chars().take(MAX_TEXT).collect::<String>())
            })
            .unwrap_or_else(|| "Untitled".to_string());
        let cover = probed
            .cover
            .as_ref()
            .and_then(|cover| self.store_cover(cover));
        LocalTrack {
            id,
            path: path.to_string_lossy().into_owned(),
            title,
            artist: clean_bounded(probed.artist.as_deref(), MAX_TEXT).unwrap_or_default(),
            album: clean_bounded(probed.album.as_deref(), MAX_TEXT),
            album_artist: clean_bounded(probed.album_artist.as_deref(), MAX_TEXT),
            track_number: probed.track_number,
            year: probed.year,
            genre: clean_bounded(probed.genre.as_deref(), 128),
            duration_ms: probed.duration_ms.filter(|millis| *millis > 0),
            cover,
            available: true,
            added_at,
            overrides: None,
        }
    }

    /// Applies a completed scan to availability. Only the recordings under the
    /// scanned folders are touched, and only when the caller guarantees that
    /// every folder was traversed successfully.
    pub(crate) fn apply_scan_availability(
        &self,
        roots: &[String],
        found: &HashSet<String>,
    ) -> Result<bool, ServiceError> {
        let scopes: Vec<String> = roots
            .iter()
            .map(|root| normalized_key(Path::new(root)))
            .collect();
        let mut state = self.lock();
        let mut next = state.clone();
        let mut changed = false;
        for track in &mut next.tracks {
            let path = normalized_key(Path::new(&track.path));
            if !scopes.iter().any(|scope| path_is_within(&path, scope)) {
                continue;
            }
            let available = found.contains(&path);
            if track.available != available {
                track.available = available;
                changed = true;
            }
        }
        if !changed {
            return Ok(false);
        }
        self.save_locked(&next)?;
        *state = next;
        Ok(true)
    }

    /// Replaces every user override for one record. The audio file is untouched.
    pub fn update_metadata(
        &self,
        id: &str,
        metadata: TrackMetadata,
    ) -> Result<LocalTrack, ServiceError> {
        let metadata = clean_metadata(metadata);
        let mut state = self.lock();
        let mut next = state.clone();
        let track = next
            .tracks
            .iter_mut()
            .find(|track| track.id == id)
            .ok_or_else(|| ServiceError::new("not_found", "local track is not in the library"))?;
        track.overrides = if metadata.is_empty() {
            None
        } else {
            Some(metadata)
        };
        let updated = track.clone();
        self.save_locked(&next)?;
        *state = next;
        Ok(updated)
    }

    pub fn reset_metadata(&self, id: &str) -> Result<LocalTrack, ServiceError> {
        self.update_metadata(id, TrackMetadata::default())
    }

    /// Inspects a candidate file for relink without changing the record.
    pub fn plan_relink(&self, id: &str, input: &Path) -> Result<RelinkPlan, ServiceError> {
        let track = self
            .get(id)
            .ok_or_else(|| ServiceError::new("not_found", "local track is not in the library"))?;
        if !is_supported_audio(input) {
            return Err(ServiceError::new(
                "input",
                "the replacement has an unsupported audio format",
            ));
        }
        let path = canonical_path(input).map_err(|message| ServiceError::new("input", message))?;
        if !path.is_file() {
            return Err(ServiceError::new(
                "input",
                "the replacement file is not accessible",
            ));
        }
        let probed = self
            .probe
            .probe(&path)
            .map_err(|message| ServiceError::new("input", message))?;
        let candidate = self.track_from_probe(&path, &probed, track.id.clone(), track.added_at);
        let current = track.effective_metadata();
        let replacement = candidate.effective_metadata();
        let mut differences = Vec::new();
        push_difference(
            &mut differences,
            "title",
            &current.title,
            &replacement.title,
        );
        push_difference(
            &mut differences,
            "artist",
            &current.artist,
            &replacement.artist,
        );
        push_difference(
            &mut differences,
            "album",
            current.album.as_deref().unwrap_or_default(),
            replacement.album.as_deref().unwrap_or_default(),
        );
        push_difference(
            &mut differences,
            "albumArtist",
            current.album_artist.as_deref().unwrap_or_default(),
            replacement.album_artist.as_deref().unwrap_or_default(),
        );
        push_difference(
            &mut differences,
            "duration",
            &duration_text(track.duration_ms),
            &duration_text(candidate.duration_ms),
        );
        let title_changed = normalize_text(&current.title) != normalize_text(&replacement.title);
        let artist_changed = normalize_text(&current.artist) != normalize_text(&replacement.artist);
        let duration_changed = match (track.duration_ms, candidate.duration_ms) {
            (Some(before), Some(after)) => (before - after).abs() > 15_000,
            _ => false,
        };
        Ok(RelinkPlan {
            track_id: track.id.clone(),
            path,
            probed,
            title: candidate.title,
            artist: candidate.artist,
            album: candidate.album,
            album_artist: candidate.album_artist,
            track_number: candidate.track_number,
            year: candidate.year,
            genre: candidate.genre,
            duration_ms: candidate.duration_ms,
            differences,
            requires_confirmation: title_changed || artist_changed || duration_changed,
        })
    }

    /// Applies a plan after the previous state was written successfully. The
    /// identifier and user overrides are preserved; only the file location and
    /// the tags read from the new file change.
    pub fn apply_relink(&self, plan: &RelinkPlan) -> Result<LocalTrack, ServiceError> {
        let mut state = self.lock();
        let mut next = state.clone();
        let index = next
            .tracks
            .iter()
            .position(|track| track.id == plan.track_id)
            .ok_or_else(|| ServiceError::new("not_found", "local track is not in the library"))?;
        if !plan.path.is_file() {
            return Err(ServiceError::new(
                "unavailable",
                "the replacement file is not accessible",
            ));
        }
        let key = normalized_key(&plan.path);
        if next
            .tracks
            .iter()
            .enumerate()
            .any(|(other, track)| other != index && normalized_key(Path::new(&track.path)) == key)
        {
            return Err(ServiceError::new(
                "input",
                "the replacement file is already in the library",
            ));
        }
        let previous_cover = next.tracks[index].cover.clone();
        let cover = plan
            .probed
            .cover
            .as_ref()
            .and_then(|cover| self.store_cover(cover));
        let track = &mut next.tracks[index];
        track.path = plan.path.to_string_lossy().into_owned();
        track.title = plan.title.clone();
        track.artist = plan.artist.clone();
        track.album = plan.album.clone();
        track.album_artist = plan.album_artist.clone();
        track.track_number = plan.track_number;
        track.year = plan.year;
        track.genre = plan.genre.clone();
        track.duration_ms = plan.duration_ms;
        track.cover = cover;
        track.available = true;
        let updated = track.clone();
        self.save_locked(&next)?;
        *state = next;
        drop(state);
        if previous_cover.as_deref() != updated.cover.as_deref() {
            if let Some(cover) = previous_cover {
                if !self.cover_in_use(&cover) {
                    if let Some(path) = self.cover_path(&cover) {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
        Ok(updated)
    }

    fn cover_in_use(&self, cover: &str) -> bool {
        self.tracks()
            .iter()
            .any(|track| track.cover.as_deref() == Some(cover))
    }

    /// Stores artwork under a content hash. Two files with the same picture
    /// share one cache file; the original tag is left untouched.
    fn store_cover(&self, cover: &ProbedCover) -> Option<String> {
        if cover.data.is_empty() || cover.data.len() > MAX_COVER_BYTES {
            return None;
        }
        let extension = cover_extension(&cover.mime, &cover.data)?;
        let mut hasher = Sha256::new();
        hasher.update(&cover.data);
        let digest = format!("{:x}", hasher.finalize());
        let name = format!("{digest}.{extension}");
        let target = self.covers_dir.join(&name);
        if target.is_file() {
            return Some(name);
        }
        let serial = COVER_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = self.covers_dir.join(format!(".{digest}.{serial}.tmp"));
        if std::fs::write(&temp, &cover.data).is_err() {
            let _ = std::fs::remove_file(&temp);
            return None;
        }
        if std::fs::rename(&temp, &target).is_err() {
            let _ = std::fs::remove_file(&temp);
            if target.is_file() {
                return Some(name);
            }
            return None;
        }
        Some(name)
    }

    pub fn cover_path(&self, name: &str) -> Option<PathBuf> {
        if name.is_empty() || name.starts_with('.') || name.contains('/') || name.contains('\\') {
            return None;
        }
        let path = self.covers_dir.join(name);
        path.is_file().then_some(path)
    }

    /// Removes a record. The original audio file is never touched; a cover is
    /// deleted only when no other record still references it.
    pub fn remove(&self, id: &str) -> Result<Option<LocalTrack>, ServiceError> {
        if !is_valid_track_id(id) {
            return Err(ServiceError::new("input", "invalid local track identifier"));
        }
        let mut state = self.lock();
        let Some(index) = state.tracks.iter().position(|track| track.id == id) else {
            return Ok(None);
        };
        let removed = state.tracks.remove(index);
        if let Err(err) = self.save_locked(&state) {
            state.tracks.insert(index, removed);
            return Err(err);
        }
        let still_used = removed.cover.as_deref().is_some_and(|cover| {
            state
                .tracks
                .iter()
                .any(|track| track.cover.as_deref() == Some(cover))
        });
        if !still_used {
            if let Some(cover) = removed
                .cover
                .as_deref()
                .and_then(|cover| self.cover_path(cover))
            {
                let _ = std::fs::remove_file(cover);
            }
        }
        Ok(Some(removed))
    }

    fn save_locked(&self, state: &LibraryState) -> Result<(), ServiceError> {
        local_store::save(&self.path, state, "the local library")
    }
}

/// Builds the asset-protocol URL for a host file. The encoding matches the
/// `encodeURIComponent` algorithm Tauri uses for `convertFileSrc`.
pub fn asset_url(path: &Path) -> Result<String, ServiceError> {
    let text = path
        .to_str()
        .ok_or_else(|| ServiceError::new("input", "the local path is not valid unicode"))?;
    let origin = if cfg!(windows) {
        "http://asset.localhost"
    } else {
        "asset://localhost"
    };
    Ok(format!("{origin}/{}", encode_uri_component(text)))
}

fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        let character = byte as char;
        if character.is_ascii_alphanumeric()
            || matches!(
                character,
                '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')'
            )
        {
            encoded.push(character);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// A canonical path without the Windows extended-length prefix. Keeping the
/// simplified form matches the paths used by the dialog and the asset scope.
pub(crate) fn canonical_path(path: &Path) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| "the file cannot be opened or does not exist".to_string())?;
    let simplified = simplify(&canonical);
    if simplified.to_str().is_none() {
        return Err("the file path is not valid unicode".to_string());
    }
    Ok(simplified)
}

pub(crate) fn simplify(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

pub(crate) fn track_id_for(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(normalized_key(path).as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Canonical paths are compared case-insensitively on Windows and with one
/// separator style, so the same file cannot be imported twice.
pub(crate) fn normalized_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

pub fn is_valid_track_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
}

fn sanitize(state: &mut LibraryState) -> bool {
    let mut changed = state.version != LIBRARY_VERSION;
    state.version = LIBRARY_VERSION;
    if state.tracks.len() > MAX_TRACKS {
        state.tracks.truncate(MAX_TRACKS);
        changed = true;
    }
    let mut ids = HashSet::new();
    let mut paths = HashSet::new();
    state.tracks.retain_mut(|track| {
        let path = Path::new(&track.path);
        // Older builds derived the identifier from the path, but a relink
        // legitimately leaves it at the previous value. The identifier only has
        // to be opaque and unique; the path still has to be local and safe.
        let keep = is_valid_track_id(&track.id)
            && path.is_absolute()
            && track.path.len() <= 32_767
            && is_supported_audio(path)
            && ids.insert(track.id.clone())
            && paths.insert(normalized_key(path));
        if !keep {
            changed = true;
            return false;
        }
        if normalize_track(track) {
            changed = true;
        }
        true
    });
    changed
}

fn normalize_track(track: &mut LocalTrack) -> bool {
    let mut changed = false;
    let title =
        clean_bounded(Some(&track.title), MAX_TEXT).unwrap_or_else(|| "Untitled".to_string());
    if title != track.title {
        track.title = title;
        changed = true;
    }
    let artist = clean_bounded(Some(&track.artist), MAX_TEXT).unwrap_or_default();
    if artist != track.artist {
        track.artist = artist;
        changed = true;
    }
    for (value, max) in [
        (&mut track.album, MAX_TEXT),
        (&mut track.album_artist, MAX_TEXT),
        (&mut track.genre, 128),
    ] {
        let cleaned = value
            .as_deref()
            .and_then(|text| clean_bounded(Some(text), max));
        if *value != cleaned {
            *value = cleaned;
            changed = true;
        }
    }
    if track.duration_ms.is_some_and(|value| value <= 0) {
        track.duration_ms = None;
        changed = true;
    }
    if track
        .overrides
        .as_ref()
        .is_some_and(|value| value.is_empty())
    {
        track.overrides = None;
        changed = true;
    }
    if let Some(metadata) = track.overrides.clone() {
        let cleaned = clean_metadata(metadata.clone());
        if cleaned != metadata {
            changed = true;
        }
        track.overrides = if cleaned.is_empty() {
            None
        } else {
            Some(cleaned)
        };
    }
    changed
}

fn clean_metadata(mut metadata: TrackMetadata) -> TrackMetadata {
    metadata.title = clean_owned(metadata.title, MAX_TEXT);
    metadata.artist = clean_owned(metadata.artist, MAX_TEXT);
    metadata.album = clean_owned(metadata.album, MAX_TEXT);
    metadata.album_artist = clean_owned(metadata.album_artist, MAX_TEXT);
    metadata.genre = clean_owned(metadata.genre, 128);
    metadata.track_number = metadata
        .track_number
        .filter(|value| *value > 0 && *value <= 9_999);
    metadata.year = metadata
        .year
        .filter(|value| (1_000..=9_999).contains(value));
    metadata
}

fn clean_owned(value: Option<String>, max: usize) -> Option<String> {
    value
        .map(|text| text.trim().chars().take(max).collect::<String>())
        .filter(|text| !text.is_empty())
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn file_stem_title(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(OsStr::to_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn normalize_text(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn duration_text(value: Option<i64>) -> String {
    value
        .filter(|value| *value > 0)
        .map(|value| {
            let seconds = value / 1_000;
            format!("{}:{:02}", seconds / 60, seconds % 60)
        })
        .unwrap_or_default()
}

fn push_difference(out: &mut Vec<RelinkDifference>, field: &str, before: &str, after: &str) {
    if normalize_text(before) == normalize_text(after) {
        return;
    }
    out.push(RelinkDifference {
        field: field.to_string(),
        before: before.trim().to_string(),
        after: after.trim().to_string(),
    });
}

fn path_is_within(path: &str, scope: &str) -> bool {
    path == scope
        || path
            .strip_prefix(scope)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn clean_bounded(value: Option<&str>, max: usize) -> Option<String> {
    clean(value).map(|value| value.chars().take(max).collect())
}

fn cover_extension(mime: &str, data: &[u8]) -> Option<&'static str> {
    // The bytes decide the extension, so the same artwork always lands in one
    // cache file even when two files label the same picture differently.
    sniff_image(data).or_else(|| match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/bmp" => Some("bmp"),
        "image/webp" => Some("webp"),
        _ => None,
    })
}

fn sniff_image(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return Some("jpg");
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if data.starts_with(b"BM") {
        return Some("bmp");
    }
    if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        return Some("webp");
    }
    None
}

fn unavailable_error(title: &str) -> ServiceError {
    ServiceError::new(
        "unavailable",
        format!("local file '{title}' is unavailable; it may have been moved or deleted"),
    )
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string())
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

    #[derive(Clone)]
    struct FakeProbe {
        title: Option<String>,
        artist: Option<String>,
        album: Option<String>,
        album_artist: Option<String>,
        track_number: Option<u32>,
        year: Option<u32>,
        genre: Option<String>,
        duration_ms: Option<i64>,
        cover: Option<ProbedCover>,
        fail: bool,
    }

    impl Default for FakeProbe {
        fn default() -> Self {
            Self {
                title: Some("Tagged title".to_string()),
                artist: Some("Tagged artist".to_string()),
                album: None,
                album_artist: None,
                track_number: None,
                year: None,
                genre: None,
                duration_ms: Some(183_000),
                cover: None,
                fail: false,
            }
        }
    }

    impl TrackProbe for FakeProbe {
        fn probe(&self, _path: &Path) -> Result<ProbedTrack, String> {
            if self.fail {
                return Err("cannot read audio metadata".to_string());
            }
            Ok(ProbedTrack {
                title: self.title.clone(),
                artist: self.artist.clone(),
                album: self.album.clone(),
                album_artist: self.album_artist.clone(),
                track_number: self.track_number,
                year: self.year,
                genre: self.genre.clone(),
                duration_ms: self.duration_ms,
                cover: self.cover.clone(),
            })
        }
    }

    struct NameProbe;

    impl TrackProbe for NameProbe {
        fn probe(&self, path: &Path) -> Result<ProbedTrack, String> {
            Ok(ProbedTrack {
                title: path.file_stem().and_then(OsStr::to_str).map(str::to_string),
                artist: Some("Artist".to_string()),
                duration_ms: Some(120_000),
                ..Default::default()
            })
        }
    }

    /// Returns the same tags for every file and a duration that depends on the
    /// parent folder, so a relink can differ only by length.
    struct DurationProbe;

    impl TrackProbe for DurationProbe {
        fn probe(&self, path: &Path) -> Result<ProbedTrack, String> {
            let long = path
                .parent()
                .and_then(Path::file_name)
                .and_then(OsStr::to_str)
                == Some("long");
            Ok(ProbedTrack {
                title: path.file_stem().and_then(OsStr::to_str).map(str::to_string),
                artist: Some("Artist".to_string()),
                duration_ms: Some(if long { 200_000 } else { 120_000 }),
                ..Default::default()
            })
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let root = std::env::temp_dir().join(format!("project-hub-local-{name}-{stamp}"));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn write_file(root: &Path, relative: &str) -> PathBuf {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(&path, b"not decoded by the test probe").expect("file");
        path
    }

    /// A minimal mono 8-bit PCM wave: enough for Lofty to read the stream
    /// properties without an audio decoder.
    fn write_wav(root: &Path, relative: &str, milliseconds: u32) -> PathBuf {
        let path = root.join(relative);
        let sample_rate = 8_000u32;
        let data_len = sample_rate * milliseconds / 1000;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&8u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 128);
        std::fs::write(&path, bytes).expect("wav");
        path
    }

    fn open(root: &Path, probe: FakeProbe) -> LocalLibrary {
        LocalLibrary::open_with_probe(root.to_path_buf(), Arc::new(probe)).expect("library")
    }

    fn png() -> ProbedCover {
        ProbedCover {
            data: b"\x89PNG\r\n\x1a\ncover".to_vec(),
            mime: "image/png".to_string(),
        }
    }

    #[test]
    fn a_track_id_is_stable_across_reloads() {
        let root = temp_root("stable-id");
        let path = write_file(&root, "song.mp3");
        let library = open(&root, FakeProbe::default());
        assert_eq!(library.import(&[path]).imported, 1);
        let id = library.tracks()[0].id.clone();
        drop(library);

        let reopened = open(&root, FakeProbe::default());
        let tracks = reopened.tracks();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, id);
        assert_eq!(tracks[0].title, "Tagged title");
    }

    #[test]
    fn a_track_id_is_a_hash_not_a_path() {
        let root = temp_root("hashed-id");
        let path = write_file(&root, "private folder/song.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(std::slice::from_ref(&path));

        let id = &library.tracks()[0].id;
        assert!(is_valid_track_id(id));
        assert_eq!(id.len(), 64);
        assert!(!id.contains('\\'));
        assert!(!id.contains(':'));
        assert!(!id.contains("song"));
        assert_ne!(id, &path.to_string_lossy().to_string());
    }

    #[test]
    fn import_reads_the_common_tags() {
        let root = temp_root("tags");
        let path = write_file(&root, "song.flac");
        let probe = FakeProbe {
            title: Some("  Title  ".to_string()),
            artist: Some("Artist".to_string()),
            album: Some("Album".to_string()),
            album_artist: Some("Album artist".to_string()),
            track_number: Some(4),
            year: Some(1999),
            genre: Some("Electronic".to_string()),
            duration_ms: Some(245_000),
            ..Default::default()
        };
        let library = open(&root, probe);
        assert_eq!(library.import(&[path]).imported, 1);

        let track = &library.tracks()[0];
        assert_eq!(track.title, "Title");
        assert_eq!(track.artist, "Artist");
        assert_eq!(track.album.as_deref(), Some("Album"));
        assert_eq!(track.album_artist.as_deref(), Some("Album artist"));
        assert_eq!(track.track_number, Some(4));
        assert_eq!(track.year, Some(1999));
        assert_eq!(track.genre.as_deref(), Some("Electronic"));
        assert_eq!(track.duration_ms, Some(245_000));
        assert!(track.available);
        assert!(track.cover.is_none(), "the file has no embedded artwork");
        assert!(
            std::fs::read_dir(library.covers_dir())
                .expect("covers")
                .next()
                .is_none(),
            "a track without artwork must not create a cache file"
        );
    }

    #[test]
    fn a_missing_title_falls_back_to_the_file_name() {
        let root = temp_root("title-fallback");
        let path = write_file(&root, "My Long Song.mp3");
        let library = open(
            &root,
            FakeProbe {
                title: None,
                ..Default::default()
            },
        );
        library.import(&[path]);

        assert_eq!(library.tracks()[0].title, "My Long Song");
    }

    #[test]
    fn the_production_probe_reads_a_real_wav_file() {
        let root = temp_root("real-wav");
        let path = write_wav(&root, "Mono Take.wav", 1_500);
        let probed = LoftyProbe.probe(&path).expect("wave metadata");

        let duration = probed.duration_ms.expect("duration");
        assert!(
            (1_400..=1_600).contains(&duration),
            "duration was {duration}"
        );
        assert!(probed.title.is_none(), "the file has no title tag");
        assert!(probed.cover.is_none(), "the file has no artwork");

        let library = LocalLibrary::open(root.clone()).expect("library");
        assert_eq!(library.import(&[path]).imported, 1);
        assert_eq!(library.tracks()[0].title, "Mono Take");
    }

    #[test]
    fn exported_copy_keeps_audio_and_receives_edited_tags() {
        let root = temp_root("export-tags");
        let source = write_wav(&root, "Original.wav", 1_500);
        let destination = root.join("Copy.wav");
        std::fs::copy(&source, &destination).expect("copy");
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&destination)
            .expect("open copy");
        let metadata = TrackMetadata {
            title: Some("Edited title".into()),
            artist: Some("Edited artist".into()),
            ..Default::default()
        };
        super::super::local_export::write_tags(&mut file, &metadata).expect("write tags");
        let original = LoftyProbe.probe(&source).expect("original");
        let exported = LoftyProbe.probe(&destination).expect("exported");
        assert_eq!(exported.title.as_deref(), Some("Edited title"));
        assert_eq!(exported.artist.as_deref(), Some("Edited artist"));
        assert_eq!(exported.duration_ms, original.duration_ms);
        assert_ne!(exported.title, original.title);
    }

    #[test]
    fn the_same_canonical_path_is_not_imported_twice() {
        let root = temp_root("duplicate");
        let path = write_file(&root, "song.mp3");
        let library = open(&root, FakeProbe::default());

        assert_eq!(library.import(std::slice::from_ref(&path)).imported, 1);
        let second = library.import(&[path]);
        assert_eq!(second.imported, 0);
        assert_eq!(second.duplicates, 1);
        assert_eq!(library.tracks().len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_case_variants_of_one_path_are_duplicates() {
        let root = temp_root("duplicate-case");
        let path = write_file(&root, "Song.MP3");
        let variant = root.join("song.mp3");
        assert!(variant.is_file(), "the file system is case-insensitive");

        let library = open(&root, FakeProbe::default());
        library.import(&[path]);
        let second = library.import(&[variant]);
        assert_eq!(second.duplicates, 1);
        assert_eq!(library.tracks().len(), 1);
    }

    #[test]
    fn files_with_the_same_title_are_different_tracks() {
        let root = temp_root("same-title");
        let first = write_file(&root, "one.mp3");
        let second = write_file(&root, "two.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(&[first, second]);

        let tracks = library.tracks();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, tracks[1].title);
        assert_ne!(tracks[0].id, tracks[1].id);
    }

    #[test]
    fn a_missing_file_is_marked_unavailable_but_kept() {
        let root = temp_root("missing");
        let path = write_file(&root, "gone.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(std::slice::from_ref(&path));
        std::fs::remove_file(&path).expect("remove");

        assert!(library.refresh_availability());
        let tracks = library.tracks();
        assert_eq!(tracks.len(), 1);
        assert!(!tracks[0].available);
        drop(library);

        let reopened = open(&root, FakeProbe::default());
        assert_eq!(reopened.tracks().len(), 1);
        assert!(!reopened.tracks()[0].available);
    }

    #[test]
    fn an_unavailable_track_cannot_be_streamed() {
        let root = temp_root("unavailable");
        let path = write_file(&root, "gone.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(std::slice::from_ref(&path));
        std::fs::remove_file(&path).expect("remove");

        let id = library.tracks()[0].id.clone();
        let error = library.require_playable(&id).expect_err("unavailable");
        assert_eq!(error.code, "unavailable");
        assert!(error.message.contains("moved or deleted"));
        assert_eq!(library.tracks().len(), 1);
        assert!(!library.tracks()[0].available);
    }

    #[test]
    fn removing_a_record_keeps_the_original_file() {
        let root = temp_root("remove-record");
        let path = write_file(&root, "keep.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(std::slice::from_ref(&path));
        let id = library.tracks()[0].id.clone();

        assert!(library.remove(&id).expect("remove").is_some());
        assert!(path.is_file());
        assert!(library.tracks().is_empty());
    }

    #[test]
    fn embedded_cover_is_deduplicated_by_content() {
        let root = temp_root("cover-dedup");
        let first = write_file(&root, "one.mp3");
        let second = write_file(&root, "two.mp3");
        let library = open(
            &root,
            FakeProbe {
                cover: Some(png()),
                ..Default::default()
            },
        );
        library.import(&[first, second]);

        let tracks = library.tracks();
        assert_eq!(tracks.len(), 2);
        let cover = tracks[0].cover.clone().expect("cover");
        assert_eq!(tracks[1].cover.as_deref(), Some(cover.as_str()));
        assert!(cover.ends_with(".png"));
        assert!(library.cover_path(&cover).is_some());
        let files: Vec<_> = std::fs::read_dir(library.covers_dir())
            .expect("covers")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(files.len(), 1, "the same artwork is stored once");
    }

    #[test]
    fn the_last_record_removes_its_cover_from_the_cache() {
        let root = temp_root("cover-cleanup");
        let first = write_file(&root, "one.mp3");
        let second = write_file(&root, "two.mp3");
        let library = open(
            &root,
            FakeProbe {
                cover: Some(png()),
                ..Default::default()
            },
        );
        library.import(&[first, second]);
        let tracks = library.tracks();
        let cover = tracks[0].cover.clone().expect("cover");
        let cover_path = library.cover_path(&cover).expect("cover file");

        library.remove(&tracks[0].id).expect("first");
        assert!(cover_path.is_file(), "the second record still uses it");
        library.remove(&tracks[1].id).expect("second");
        assert!(!cover_path.exists());
    }

    #[test]
    fn the_library_file_is_written_atomically_and_is_valid_json() {
        let root = temp_root("atomic");
        let path = write_file(&root, "song.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(&[path]);

        let store = root.join("library.json");
        let temp = root.join("library.json.tmp");
        assert!(store.is_file());
        assert!(!temp.exists());
        let raw = std::fs::read(store).expect("read");
        let value: serde_json::Value = serde_json::from_slice(&raw).expect("valid json");
        assert_eq!(
            value
                .get("tracks")
                .and_then(|tracks| tracks.as_array())
                .map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn a_corrupt_store_is_moved_aside_instead_of_blocking_startup() {
        let root = temp_root("corrupt");
        std::fs::write(root.join("library.json"), b"{not json").expect("write");
        let library = open(&root, FakeProbe::default());

        assert!(library.tracks().is_empty());
        assert!(root.join("library.corrupt.json").is_file());
    }

    #[test]
    fn an_old_opaque_identifier_survives_a_restart_even_when_it_is_not_a_path_hash() {
        let root = temp_root("old-id");
        let path = write_file(&root, "song.mp3");
        let canonical = canonical_path(&path).expect("canonical");
        let state = serde_json::json!({
            "tracks": [{
                "id": "a".repeat(64),
                "path": canonical.to_string_lossy(),
                "title": "Tampered",
                "available": true
            }]
        });
        std::fs::write(
            root.join("library.json"),
            serde_json::to_vec_pretty(&state).expect("json"),
        )
        .expect("write");

        let library = open(&root, FakeProbe::default());
        let tracks = library.tracks();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "a".repeat(64));
        assert_eq!(tracks[0].title, "Tampered");
    }

    #[test]
    fn a_store_entry_with_a_relative_or_foreign_path_is_dropped() {
        let root = temp_root("foreign-path");
        write_file(&root, "song.mp3");
        let state = serde_json::json!({
            "version": 1,
            "tracks": [
                {
                    "id": "b".repeat(64),
                    "path": "song.mp3",
                    "title": "Relative",
                    "available": true
                },
                {
                    "id": "c".repeat(64),
                    "path": "C:\\Windows\\System32\\drivers\\etc\\hosts",
                    "title": "Foreign",
                    "available": true
                }
            ]
        });
        std::fs::write(
            root.join("library.json"),
            serde_json::to_vec_pretty(&state).expect("json"),
        )
        .expect("write");

        let library = open(&root, FakeProbe::default());
        assert!(library.tracks().is_empty());
    }

    #[test]
    fn an_artwork_url_encodes_the_host_path() {
        let path = Path::new(r"C:\Music\Björk\Jóga #1 100%.mp3");
        let url = asset_url(path).expect("url");

        let origin = if cfg!(windows) {
            "http://asset.localhost"
        } else {
            "asset://localhost"
        };
        assert!(url.starts_with(origin));
        assert!(url.contains("C%3A%5CMusic"));
        assert!(url.contains("Bj%C3%B6rk"));
        assert!(url.contains("%23"));
        assert!(url.contains("%25"));
        assert!(!url.contains('\\'));
    }

    #[cfg(windows)]
    #[test]
    fn the_artwork_url_matches_the_tauri_encoder() {
        let url = asset_url(Path::new(r"C:\Users\me\my-file (1).mp4")).expect("url");
        assert_eq!(
            url,
            "http://asset.localhost/C%3A%5CUsers%5Cme%5Cmy-file%20(1).mp4"
        );
    }

    #[test]
    fn a_tampered_track_id_never_reaches_the_file_system() {
        let root = temp_root("tampered");
        let library = open(&root, FakeProbe::default());

        let error = library
            .require_playable("../../Windows/System32/config")
            .expect_err("invalid id");
        assert_eq!(error.code, "not_found");
        assert!(!error.message.contains("Windows"));

        let error = library
            .require_playable(&"A".repeat(64))
            .expect_err("uppercase is not a generated id");
        assert_eq!(error.code, "not_found");
    }

    #[test]
    fn a_foreign_extension_is_rejected_before_tag_reading() {
        let root = temp_root("extension");
        let path = write_file(&root, "notes.txt");
        let library = open(&root, FakeProbe::default());

        let summary = library.import(&[path]);
        assert_eq!(summary.imported, 0);
        assert_eq!(summary.failures.len(), 1);
        assert_eq!(summary.failures[0].name, "notes.txt");
        assert!(library.tracks().is_empty());
    }

    #[test]
    fn a_tag_failure_reports_the_file_name_without_its_folder() {
        let root = temp_root("probe-failure");
        let path = write_file(&root, "broken.mp3");
        let library = open(
            &root,
            FakeProbe {
                fail: true,
                ..Default::default()
            },
        );

        let summary = library.import(&[path]);
        assert_eq!(summary.imported, 0);
        assert_eq!(summary.failures.len(), 1);
        assert_eq!(summary.failures[0].name, "broken.mp3");
        assert!(!summary.failures[0]
            .message
            .contains(&root.to_string_lossy().to_string()));
        assert!(library.tracks().is_empty());
    }

    #[test]
    fn a_restored_file_becomes_available_again() {
        let root = temp_root("restored");
        let path = write_file(&root, "song.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(std::slice::from_ref(&path));
        std::fs::remove_file(&path).expect("remove");
        assert!(library.refresh_availability());
        assert!(!library.tracks()[0].available);

        std::fs::write(&path, b"restored").expect("restore");
        assert!(library.refresh_availability());
        assert!(library.tracks()[0].available);
    }

    #[test]
    fn import_keeps_the_selection_order() {
        let root = temp_root("order");
        let second = write_file(&root, "a.mp3");
        let first = write_file(&root, "b.flac");
        let library = open(&root, FakeProbe::default());

        library.import(&[first.clone(), second.clone()]);
        let tracks = library.tracks();
        assert_eq!(tracks.len(), 2);
        assert_eq!(Path::new(&tracks[0].path), first.as_path());
        assert_eq!(Path::new(&tracks[1].path), second.as_path());
    }

    #[test]
    fn an_override_changes_the_effective_values_and_keeps_the_originals() {
        let root = temp_root("override");
        let path = write_file(&root, "song.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(&[path]);
        let id = library.tracks()[0].id.clone();

        let updated = library
            .update_metadata(
                &id,
                TrackMetadata {
                    title: Some("  New title  ".to_string()),
                    artist: Some("New artist".to_string()),
                    album: Some("New album".to_string()),
                    year: Some(2001),
                    ..Default::default()
                },
            )
            .expect("update");
        let metadata = updated.effective_metadata();
        assert_eq!(metadata.title, "New title");
        assert_eq!(metadata.artist, "New artist");
        assert_eq!(metadata.album.as_deref(), Some("New album"));
        assert_eq!(metadata.year, Some(2001));
        assert_eq!(
            updated.original_metadata().title.as_deref(),
            Some("Tagged title")
        );
        assert_eq!(
            updated.original_metadata().artist.as_deref(),
            Some("Tagged artist")
        );

        drop(library);
        let reopened = open(&root, FakeProbe::default());
        let restored = &reopened.tracks()[0];
        assert_eq!(restored.effective_metadata().title, "New title");
        assert_eq!(
            restored
                .overrides
                .as_ref()
                .and_then(|value| value.title.as_deref()),
            Some("New title")
        );
    }

    #[test]
    fn a_metadata_edit_does_not_touch_the_audio_file() {
        let root = temp_root("metadata-file");
        let path = write_file(&root, "song.mp3");
        let original = std::fs::read(&path).expect("read");
        let library = open(&root, FakeProbe::default());
        library.import(std::slice::from_ref(&path));
        let id = library.tracks()[0].id.clone();
        library
            .update_metadata(
                &id,
                TrackMetadata {
                    title: Some("Edited".to_string()),
                    ..Default::default()
                },
            )
            .expect("edit");
        assert_eq!(std::fs::read(&path).expect("read again"), original);
        assert_eq!(library.tracks()[0].title, "Tagged title");
    }

    #[test]
    fn resetting_metadata_restores_the_original_fields() {
        let root = temp_root("reset");
        let path = write_file(&root, "song.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(&[path]);
        let id = library.tracks()[0].id.clone();
        library
            .update_metadata(
                &id,
                TrackMetadata {
                    title: Some("Edited".to_string()),
                    ..Default::default()
                },
            )
            .expect("edit");
        assert_eq!(library.tracks()[0].effective_metadata().title, "Edited");
        library.reset_metadata(&id).expect("reset");
        let track = &library.tracks()[0];
        assert!(track.overrides.is_none());
        assert_eq!(track.effective_metadata().title, "Tagged title");
    }

    #[test]
    fn an_override_is_bounded_and_empty_values_clear_the_field() {
        let root = temp_root("bounded");
        let path = write_file(&root, "song.mp3");
        let library = open(&root, FakeProbe::default());
        library.import(&[path]);
        let id = library.tracks()[0].id.clone();
        let long = "x".repeat(MAX_TEXT + 100);
        let updated = library
            .update_metadata(
                &id,
                TrackMetadata {
                    title: Some(long),
                    artist: Some("   ".to_string()),
                    track_number: Some(0),
                    year: Some(12),
                    ..Default::default()
                },
            )
            .expect("edit");
        assert_eq!(
            updated
                .overrides
                .as_ref()
                .and_then(|value| value.title.as_ref())
                .map(|value| value.chars().count()),
            Some(MAX_TEXT)
        );
        assert!(updated
            .overrides
            .as_ref()
            .is_some_and(|value| value.artist.is_none()));
        assert!(updated
            .overrides
            .as_ref()
            .is_some_and(|value| value.track_number.is_none()));
        assert!(updated
            .overrides
            .as_ref()
            .is_some_and(|value| value.year.is_none()));
    }

    #[test]
    fn a_relink_preserves_the_identifier_and_the_user_override() {
        let root = temp_root("relink");
        let old = write_file(&root, "old.mp3");
        let replacement = write_file(&root, "new.mp3");
        let library =
            LocalLibrary::open_with_probe(root.clone(), Arc::new(NameProbe)).expect("library");
        library.import(std::slice::from_ref(&old));
        let track = library.tracks()[0].clone();
        library
            .update_metadata(
                &track.id,
                TrackMetadata {
                    album: Some("Manual album".to_string()),
                    ..Default::default()
                },
            )
            .expect("edit");
        std::fs::remove_file(&old).expect("remove old");
        library.refresh_availability();
        assert!(!library.tracks()[0].available);

        let plan = library.plan_relink(&track.id, &replacement).expect("plan");
        assert!(plan.requires_confirmation, "the title changed");
        assert!(plan
            .differences
            .iter()
            .any(|difference| difference.field == "title"));
        let relinked = library.apply_relink(&plan).expect("relink");
        assert_eq!(relinked.id, track.id);
        assert_eq!(Path::new(&relinked.path), replacement.as_path());
        assert!(relinked.available);
        assert_eq!(
            relinked
                .overrides
                .as_ref()
                .and_then(|value| value.album.as_deref()),
            Some("Manual album")
        );
        assert_eq!(relinked.effective_metadata().title, "new");
        assert_eq!(library.tracks().len(), 1);
    }

    #[test]
    fn a_relink_to_a_path_already_in_the_library_is_rejected_before_saving() {
        let root = temp_root("relink-duplicate");
        let old = write_file(&root, "old.mp3");
        let used = write_file(&root, "used.mp3");
        let library =
            LocalLibrary::open_with_probe(root.clone(), Arc::new(NameProbe)).expect("library");
        library.import(&[old.clone(), used.clone()]);
        let tracks = library.tracks();
        let id = tracks[0].id.clone();
        let before = serde_json::to_string(&library.tracks()).expect("snapshot");
        let plan = library.plan_relink(&id, &used).expect("plan");
        let error = library.apply_relink(&plan).expect_err("duplicate");
        assert_eq!(error.code, "input");
        assert_eq!(
            serde_json::to_string(&library.tracks()).expect("after"),
            before
        );
    }

    #[test]
    fn a_relink_rejects_an_unsupported_extension_and_a_missing_file() {
        let root = temp_root("relink-input");
        let music = root.join("music");
        std::fs::create_dir_all(&music).expect("music");
        let old = write_file(&music, "old.mp3");
        let library =
            LocalLibrary::open_with_probe(root.clone(), Arc::new(NameProbe)).expect("library");
        library.import(std::slice::from_ref(&old));
        let id = library.tracks()[0].id.clone();

        let text = write_file(&root, "notes.txt");
        assert_eq!(
            library.plan_relink(&id, &text).expect_err("extension").code,
            "input"
        );
        let missing = root.join("missing.mp3");
        assert_eq!(
            library
                .plan_relink(&id, &missing)
                .expect_err("missing")
                .code,
            "input"
        );
        assert!(library.tracks()[0].available);
        assert_eq!(library.tracks()[0].path, old.to_string_lossy());
    }

    #[test]
    fn a_relink_with_only_a_long_duration_mismatch_requires_confirmation() {
        let root = temp_root("relink-duration");
        let short = root.join("short");
        let long = root.join("long");
        std::fs::create_dir_all(&short).expect("short");
        std::fs::create_dir_all(&long).expect("long");
        let old = write_file(&short, "song.mp3");
        let replacement = write_file(&long, "song.mp3");
        let library =
            LocalLibrary::open_with_probe(root.clone(), Arc::new(DurationProbe)).expect("library");
        library.import(std::slice::from_ref(&old));
        let track = library.tracks()[0].clone();
        assert_eq!(track.duration_ms, Some(120_000));

        let plan = library.plan_relink(&track.id, &replacement).expect("plan");
        assert!(plan.requires_confirmation);
        assert!(plan
            .differences
            .iter()
            .any(|difference| difference.field == "duration"));
        assert!(plan
            .differences
            .iter()
            .all(|difference| difference.field == "duration"));
        let relinked = library.apply_relink(&plan).expect("relink");
        assert_eq!(relinked.duration_ms, Some(200_000));
        assert_eq!(relinked.id, track.id);
    }

    #[test]
    fn an_old_library_is_migrated_to_the_versioned_schema() {
        let root = temp_root("migration");
        let path = write_file(&root, "song.mp3");
        let canonical = canonical_path(&path).expect("canonical");
        let state = serde_json::json!({
            "tracks": [{
                "id": track_id_for(&canonical),
                "path": canonical.to_string_lossy(),
                "title": "Old title",
                "artist": "Old artist",
                "available": true,
                "addedAt": 1
            }]
        });
        std::fs::write(
            root.join("library.json"),
            serde_json::to_vec_pretty(&state).expect("json"),
        )
        .expect("write");

        let library = open(&root, FakeProbe::default());
        assert_eq!(library.tracks().len(), 1);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("library.json")).expect("read"))
                .expect("json");
        assert_eq!(
            saved.get("version").and_then(|value| value.as_u64()),
            Some(u64::from(LIBRARY_VERSION))
        );
        assert!(library.tracks()[0].overrides.is_none());
    }

    #[test]
    fn a_relinked_record_with_a_new_path_is_not_imported_again() {
        let root = temp_root("relink-scan-duplicate");
        let old = write_file(&root, "old.mp3");
        let replacement = write_file(&root, "new.mp3");
        let library =
            LocalLibrary::open_with_probe(root.clone(), Arc::new(NameProbe)).expect("library");
        library.import(std::slice::from_ref(&old));
        let id = library.tracks()[0].id.clone();
        let plan = library.plan_relink(&id, &replacement).expect("plan");
        library.apply_relink(&plan).expect("relink");
        let summary = library.import(&[replacement]);
        assert_eq!(summary.imported, 0);
        assert_eq!(summary.duplicates, 1);
        assert_eq!(library.tracks().len(), 1);
    }
}
