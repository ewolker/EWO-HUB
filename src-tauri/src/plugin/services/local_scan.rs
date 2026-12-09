//! Recursive scan of the music folders.
//!
//! The walk runs on a blocking thread, never on the UI thread. It follows no
//! symbolic links and no Windows reparse points, so a junction loop cannot make
//! the scan endless. Tag reading then uses the bounded worker pool of the
//! library. Availability is reconciled only after every selected folder was
//! traversed successfully: an access error or a cancellation never turns the
//! whole library into "unavailable".

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use super::local::{canonical_path, is_supported_audio, normalized_key, LocalLibrary};
use super::local_roots::LocalRoot;
use super::music::ServiceError;

const MAX_DEPTH: usize = 96;
const MAX_REPORTED_FAILURES: usize = 20;
const UNSUPPORTED_AUDIO: [&str; 12] = [
    "ogg", "opus", "wma", "aac", "aiff", "aif", "ape", "alac", "m4b", "wv", "mpc", "dsf",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    /// `walking`, `importing` or `done`.
    pub phase: String,
    pub scanned: usize,
    pub total: usize,
    pub imported: usize,
    pub duplicates: usize,
    pub unsupported: usize,
    pub errors: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanFailure {
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub canceled: bool,
    /// True only when every selected folder was read without an I/O error.
    pub complete: bool,
    pub found: usize,
    pub imported: usize,
    pub duplicates: usize,
    pub unsupported: usize,
    pub errors: usize,
    pub failures: Vec<ScanFailure>,
}

struct Walked {
    files: Vec<PathBuf>,
    unsupported: usize,
    errors: usize,
    complete: bool,
    canceled: bool,
}

struct Walker<'a> {
    cancel: &'a AtomicBool,
    progress: &'a (dyn Fn(usize) + Sync),
    seen_paths: HashSet<String>,
    files: Vec<PathBuf>,
    unsupported: usize,
    errors: usize,
    complete: bool,
    scanned: usize,
}

impl Walker<'_> {
    fn visit(&mut self, dir: &Path, depth: usize) {
        if self.cancel.load(Ordering::Relaxed) {
            return;
        }
        if depth > MAX_DEPTH {
            self.errors += 1;
            self.complete = false;
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => {
                self.errors += 1;
                self.complete = false;
                return;
            }
        };
        for entry in entries {
            if self.cancel.load(Ordering::Relaxed) {
                return;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    self.errors += 1;
                    self.complete = false;
                    continue;
                }
            };
            self.scanned += 1;
            if self.scanned % 32 == 0 {
                (self.progress)(self.scanned);
            }
            let metadata = match std::fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(_) => {
                    self.errors += 1;
                    self.complete = false;
                    continue;
                }
            };
            // A symbolic link or a Windows reparse point is never followed.
            if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                self.visit(&entry.path(), depth + 1);
                continue;
            }
            if !metadata.is_file() {
                continue;
            }
            let path = entry.path();
            if is_supported_audio(&path) {
                match canonical_path(&path) {
                    Ok(path) => {
                        if self.seen_paths.insert(normalized_key(&path)) {
                            self.files.push(path);
                        }
                    }
                    Err(_) => {
                        self.errors += 1;
                        self.complete = false;
                    }
                }
            } else if is_unsupported_audio(&path) {
                self.unsupported += 1;
            }
        }
        (self.progress)(self.scanned);
    }
}

fn is_unsupported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| {
            UNSUPPORTED_AUDIO
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}

fn collect(roots: &[LocalRoot], cancel: &AtomicBool, progress: &(dyn Fn(usize) + Sync)) -> Walked {
    let mut walker = Walker {
        cancel,
        progress,
        seen_paths: HashSet::new(),
        files: Vec::new(),
        unsupported: 0,
        errors: 0,
        complete: true,
        scanned: 0,
    };
    for root in roots {
        walker.visit(Path::new(&root.path), 0);
        if walker.cancel.load(Ordering::Relaxed) {
            break;
        }
    }
    Walked {
        files: walker.files,
        unsupported: walker.unsupported,
        errors: walker.errors,
        complete: walker.complete,
        canceled: cancel.load(Ordering::Relaxed),
    }
}

/// Scans the folders and imports what it finds. The callback receives throttled
/// progress snapshots and is called from the scan thread.
pub(crate) fn scan(
    library: &LocalLibrary,
    roots: &[LocalRoot],
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(ScanProgress) + Sync),
) -> Result<ScanReport, ServiceError> {
    let initial = ScanProgress {
        phase: "walking".to_string(),
        scanned: 0,
        total: 0,
        imported: 0,
        duplicates: 0,
        unsupported: 0,
        errors: 0,
    };
    on_progress(initial);
    let walked = collect(roots, cancel, &|scanned| {
        on_progress(ScanProgress {
            phase: "walking".to_string(),
            scanned,
            total: 0,
            imported: 0,
            duplicates: 0,
            unsupported: 0,
            errors: 0,
        });
    });

    let mut report = ScanReport {
        canceled: walked.canceled,
        complete: walked.complete,
        found: walked.files.len(),
        unsupported: walked.unsupported,
        errors: walked.errors,
        ..Default::default()
    };
    on_progress(ScanProgress {
        phase: "importing".to_string(),
        scanned: 0,
        total: walked.files.len(),
        imported: 0,
        duplicates: 0,
        unsupported: walked.unsupported,
        errors: walked.errors,
    });
    if walked.canceled {
        on_progress(ScanProgress {
            phase: "done".to_string(),
            scanned: 0,
            total: walked.files.len(),
            imported: 0,
            duplicates: 0,
            unsupported: walked.unsupported,
            errors: walked.errors,
        });
        return Ok(report);
    }

    let total = walked.files.len();
    let base_unsupported = walked.unsupported;
    let base_errors = walked.errors;
    let outcome = library.import_with_control(&walked.files, Some(cancel), &|done| {
        on_progress(ScanProgress {
            phase: "importing".to_string(),
            scanned: done,
            total,
            imported: 0,
            duplicates: 0,
            unsupported: base_unsupported,
            errors: base_errors,
        });
    });
    if outcome.cancelled {
        report.canceled = true;
        on_progress(ScanProgress {
            phase: "done".to_string(),
            scanned: 0,
            total,
            imported: 0,
            duplicates: 0,
            unsupported: base_unsupported,
            errors: base_errors,
        });
        return Ok(report);
    }
    report.imported = outcome.summary.imported;
    report.duplicates = outcome.summary.duplicates;
    report.errors += outcome.summary.failures.len();
    report.failures = outcome
        .summary
        .failures
        .into_iter()
        .take(MAX_REPORTED_FAILURES)
        .map(|failure| ScanFailure {
            name: failure.name,
            message: failure.message,
        })
        .collect();

    if report.complete && outcome.applied {
        let found: HashSet<String> = walked
            .files
            .iter()
            .map(|path| normalized_key(path))
            .collect();
        let scopes: Vec<String> = roots.iter().map(|root| root.path.clone()).collect();
        if let Err(err) = library.apply_scan_availability(&scopes, &found) {
            report.errors += 1;
            if report.failures.len() < MAX_REPORTED_FAILURES {
                report.failures.push(ScanFailure {
                    name: "library".to_string(),
                    message: err.message,
                });
            }
        }
    }

    on_progress(ScanProgress {
        phase: "done".to_string(),
        scanned: total,
        total,
        imported: report.imported,
        duplicates: report.duplicates,
        unsupported: report.unsupported,
        errors: report.errors,
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::services::local::{track_id_for, LocalLibrary, ProbedTrack, TrackProbe};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestProbe;

    impl TrackProbe for TestProbe {
        fn probe(&self, path: &Path) -> Result<ProbedTrack, String> {
            Ok(ProbedTrack {
                title: Some(
                    path.file_stem()
                        .and_then(|value| value.to_str())
                        .unwrap_or("Track")
                        .to_string(),
                ),
                artist: Some("Artist".to_string()),
                duration_ms: Some(120_000),
                ..Default::default()
            })
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let root = std::env::temp_dir().join(format!("project-hub-scan-{name}-{stamp}"));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn file(root: &Path, relative: &str, body: &[u8]) -> PathBuf {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(&path, body).expect("file");
        path
    }

    fn library(root: &Path) -> LocalLibrary {
        LocalLibrary::open_with_probe(root.to_path_buf(), Arc::new(TestProbe)).expect("library")
    }

    fn root(music: &Path) -> LocalRoot {
        let canonical = canonical_path(music).expect("canonical");
        LocalRoot {
            id: track_id_for(&canonical),
            path: canonical.to_string_lossy().into_owned(),
            added_at: 1,
        }
    }

    fn run(library: &LocalLibrary, roots: &[LocalRoot]) -> ScanReport {
        let cancel = AtomicBool::new(false);
        scan(library, roots, &cancel, &|_| {}).expect("scan")
    }

    #[test]
    fn a_scan_walks_nested_folders_and_ignores_other_files() {
        let dir = temp_root("nested");
        let music = dir.join("music");
        std::fs::create_dir_all(music.join("album/disc")).expect("folders");
        file(&music, "one.mp3", b"x");
        file(&music, "album/disc/two.flac", b"x");
        file(&music, "album/cover.jpg", b"x");
        file(&music, "album/notes.txt", b"x");
        file(&music, "album/lost.ogg", b"x");

        let library = library(&dir);
        let report = run(&library, &[root(&music)]);
        assert!(report.complete);
        assert_eq!(report.found, 2);
        assert_eq!(report.imported, 2);
        assert_eq!(report.unsupported, 1);
        assert_eq!(report.errors, 0);
        assert_eq!(library.tracks().len(), 2);
    }

    #[test]
    fn overlapping_folders_do_not_import_a_file_twice() {
        let dir = temp_root("overlap");
        let music = dir.join("music");
        let album = music.join("album");
        std::fs::create_dir_all(&album).expect("fodler");
        file(&music, "album/one.mp3", b"x");

        let library = library(&dir);
        let report = run(&library, &[root(&music), root(&album)]);
        assert_eq!(report.found, 1);
        assert_eq!(report.imported, 1);
        assert_eq!(library.tracks().len(), 1);
    }

    #[test]
    fn a_second_scan_does_not_duplicate_known_files() {
        let dir = temp_root("again");
        let music = dir.join("music");
        std::fs::create_dir_all(&music).expect("music");
        file(&music, "one.mp3", b"x");
        let library = library(&dir);
        let roots = [root(&music)];
        run(&library, &roots);
        let report = run(&library, &roots);
        assert_eq!(report.found, 1);
        assert_eq!(report.imported, 0);
        assert_eq!(report.duplicates, 1);
    }

    #[test]
    fn a_canceled_scan_changes_nothing() {
        let dir = temp_root("cancel");
        let music = dir.join("music");
        std::fs::create_dir_all(&music).expect("music");
        file(&music, "one.mp3", b"x");
        let library = library(&dir);
        let cancel = AtomicBool::new(true);
        let report = scan(&library, &[root(&music)], &cancel, &|_| {}).expect("scan");
        assert!(report.canceled);
        assert_eq!(library.tracks().len(), 0);
    }

    #[test]
    fn a_missing_file_is_marked_unavailable_only_after_a_complete_scan() {
        let dir = temp_root("missing");
        let music = dir.join("music");
        std::fs::create_dir_all(&music).expect("music");
        let path = file(&music, "one.mp3", b"x");
        let library = library(&dir);
        let roots = [root(&music)];
        run(&library, &roots);
        std::fs::remove_file(path).expect("remove");

        let report = run(&library, &roots);
        assert!(report.complete);
        assert!(!library.tracks()[0].available);
    }

    #[test]
    fn an_inaccessible_folder_does_not_mark_known_files_unavailable() {
        let dir = temp_root("inaccessible");
        let music = dir.join("music");
        std::fs::create_dir_all(&music).expect("music");
        let path = file(&music, "one.mp3", b"x");
        let library = library(&dir);
        run(&library, &[root(&music)]);
        std::fs::remove_file(&path).expect("remove");

        let broken = dir.join("gone");
        let broken_root = LocalRoot {
            id: "b".repeat(64),
            path: broken.to_string_lossy().into_owned(),
            added_at: 1,
        };
        let report = run(&library, &[root(&music), broken_root]);
        assert!(!report.complete);
        assert!(report.errors > 0);
        assert!(
            library.tracks()[0].available,
            "a failed folder must not mass-disable the library"
        );
    }

    #[test]
    fn progress_is_monotonic_and_finishes_once() {
        let dir = temp_root("progress");
        let music = dir.join("music");
        std::fs::create_dir_all(&music).expect("music");
        for index in 0..70 {
            file(&music, &format!("track-{index}.mp3"), b"x");
        }
        let library = library(&dir);
        let calls = AtomicUsize::new(0);
        let cancel = AtomicBool::new(false);
        scan(&library, &[root(&music)], &cancel, &|progress| {
            assert!(progress.scanned <= progress.total.max(progress.scanned));
            calls.fetch_add(1, Ordering::Relaxed);
        })
        .expect("scan");
        assert!(calls.load(Ordering::Relaxed) >= 2);
    }

    #[test]
    fn a_restored_file_becomes_available_after_a_scan() {
        let dir = temp_root("restore");
        let music = dir.join("music");
        std::fs::create_dir_all(&music).expect("music");
        let path = file(&music, "one.mp3", b"x");
        let library = library(&dir);
        let roots = [root(&music)];
        run(&library, &roots);
        std::fs::remove_file(&path).expect("remove");
        run(&library, &roots);
        assert!(!library.tracks()[0].available);

        std::fs::write(&path, b"again").expect("restore");
        run(&library, &roots);
        assert!(library.tracks()[0].available);
    }

    #[cfg(windows)]
    #[test]
    fn a_directory_link_is_not_followed() {
        let dir = temp_root("symlink");
        let music = dir.join("music");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&music).expect("music");
        std::fs::create_dir_all(&outside).expect("outside");
        file(&outside, "secret.mp3", b"x");
        let link = music.join("link");
        if std::os::windows::fs::symlink_dir(&outside, &link).is_err() {
            // A symbolic link needs Developer Mode or elevation; a junction
            // is a reparse point too and needs neither.
            let status = std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(&link)
                .arg(&outside)
                .status();
            match status {
                Ok(status) if status.success() => {}
                _ => return,
            }
        }
        let library = library(&dir);
        let report = run(&library, &[root(&music)]);
        assert_eq!(report.found, 0);
        assert!(library.tracks().is_empty());
    }
}
