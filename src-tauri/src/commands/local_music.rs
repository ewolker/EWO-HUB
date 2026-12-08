//! IPC surface of the local music library.
//!
//! The shell, not a sandboxed module, opens the native picker and receives the
//! list. Absolute paths never cross this boundary: the list contains metadata
//! and cover URLs only, and playback resolves the file inside the host.

use std::path::PathBuf;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::core::app::AppContext;
use crate::core::error::{AppError, AppResult};
use crate::plugin::services::local::{ImportFailure, ImportSummary};
use crate::plugin::services::local_music::LocalTrackView;
use crate::plugin::services::media::MediaState;
use crate::plugin::services::music::ServiceError;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalImportFailureView {
    name: String,
    message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalImportReport {
    canceled: bool,
    imported: usize,
    duplicates: usize,
    failed: Vec<LocalImportFailureView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalImportResult {
    report: LocalImportReport,
    tracks: Vec<LocalTrackView>,
}

impl LocalImportReport {
    fn empty(canceled: bool) -> Self {
        Self {
            canceled,
            imported: 0,
            duplicates: 0,
            failed: Vec::new(),
        }
    }

    fn from_summary(summary: ImportSummary) -> Self {
        Self {
            canceled: false,
            imported: summary.imported,
            duplicates: summary.duplicates,
            failed: summary
                .failures
                .into_iter()
                .map(LocalImportFailureView::from)
                .collect(),
        }
    }
}

impl From<ImportFailure> for LocalImportFailureView {
    fn from(failure: ImportFailure) -> Self {
        Self {
            name: failure.name,
            message: failure.message,
        }
    }
}

fn command_error(error: ServiceError) -> AppError {
    match error.code {
        "not_found" | "unavailable" => AppError::not_found(error.message),
        "input" => AppError::Config(error.message),
        _ => AppError::plugin(error.message),
    }
}

/// Reads the list and re-checks availability of every stored path.
#[tauri::command]
pub async fn list_local_tracks(context: State<'_, AppContext>) -> AppResult<Vec<LocalTrackView>> {
    let service = context.inner().local_music.clone();
    tauri::async_runtime::spawn_blocking(move || service.list())
        .await
        .map_err(|err| AppError::plugin(format!("local music task failed: {err}")))
}

/// Opens the native multi-file picker and imports the selection in the
/// background. The dialog filter is repeated in the library, so a file typed
/// into the picker with a foreign extension is rejected there as well.
#[tauri::command]
pub async fn import_local_tracks(
    app: AppHandle,
    context: State<'_, AppContext>,
) -> AppResult<LocalImportResult> {
    let service = context.inner().local_music.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter(
                "Audio (mp3, flac, wav, m4a)",
                &["mp3", "flac", "wav", "m4a"],
            )
            .blocking_pick_files()
    })
    .await
    .map_err(|err| AppError::plugin(format!("file dialog failed: {err}")))?;

    let Some(files) = picked else {
        let tracks = tauri::async_runtime::spawn_blocking(move || service.list())
            .await
            .map_err(|err| AppError::plugin(format!("local music task failed: {err}")))?;
        return Ok(LocalImportResult {
            report: LocalImportReport::empty(true),
            tracks,
        });
    };

    let mut failed = Vec::new();
    let paths: Vec<PathBuf> = files
        .into_iter()
        .filter_map(|file| match file.into_path() {
            Ok(path) => Some(path),
            Err(_) => {
                failed.push(LocalImportFailureView {
                    name: "file".to_string(),
                    message: "the selected file path is not accessible".to_string(),
                });
                None
            }
        })
        .collect();

    let (summary, tracks) = tauri::async_runtime::spawn_blocking(move || service.import(paths))
        .await
        .map_err(|err| AppError::plugin(format!("local music task failed: {err}")))?;
    let mut report = LocalImportReport::from_summary(summary);
    report.failed.extend(failed);
    Ok(LocalImportResult { report, tracks })
}

/// Removes only the library record. The original file is untouched.
#[tauri::command]
pub async fn remove_local_track(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<Vec<LocalTrackView>> {
    let service = context.inner().local_music.clone();
    tauri::async_runtime::spawn_blocking(move || service.remove(&id).map_err(command_error))
        .await
        .map_err(|err| AppError::plugin(format!("local music task failed: {err}")))?
}

/// Starts a local track through the shared player.
#[tauri::command]
pub async fn play_local_track(context: State<'_, AppContext>, id: String) -> AppResult<MediaState> {
    let service = context.inner().local_music.clone();
    tauri::async_runtime::spawn_blocking(move || service.play(&id).map_err(command_error))
        .await
        .map_err(|err| AppError::plugin(format!("local music task failed: {err}")))?
}

/// Appends a local track to the current queue or starts a new session.
#[tauri::command]
pub async fn queue_local_track(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<MediaState> {
    let service = context.inner().local_music.clone();
    tauri::async_runtime::spawn_blocking(move || service.enqueue(&id).map_err(command_error))
        .await
        .map_err(|err| AppError::plugin(format!("local music task failed: {err}")))?
}
