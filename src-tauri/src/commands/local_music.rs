//! IPC surface of the local music library.
//!
//! The shell, not a sandboxed module, opens the native pickers and receives the
//! list. Absolute track paths never cross this boundary: the list contains
//! metadata and cover URLs only, and playback resolves the file inside the
//! host. Folder paths are visible because the listener manages the scan roots.

use std::path::PathBuf;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::core::app::AppContext;
use crate::core::error::{AppError, AppResult};
use crate::plugin::services::local::{ImportFailure, ImportSummary, TrackMetadata};
use crate::plugin::services::local_music::{
    LocalPlaylistView, LocalQueryResult, LocalTrackView, RelinkPreview, RelinkResult,
};
use crate::plugin::services::local_query::LocalQuery;
use crate::plugin::services::local_roots::LocalRoot;
use crate::plugin::services::local_scan::{ScanFailure, ScanReport};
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

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalRootsResult {
    canceled: bool,
    roots: Vec<LocalRoot>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalScanFailureView {
    name: String,
    message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalScanReportView {
    canceled: bool,
    complete: bool,
    found: usize,
    imported: usize,
    duplicates: usize,
    unsupported: usize,
    errors: usize,
    failures: Vec<LocalScanFailureView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalScanResult {
    report: LocalScanReportView,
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

impl From<ScanFailure> for LocalScanFailureView {
    fn from(failure: ScanFailure) -> Self {
        Self {
            name: failure.name,
            message: failure.message,
        }
    }
}

impl LocalScanReportView {
    fn from_report(report: ScanReport) -> Self {
        Self {
            canceled: report.canceled,
            complete: report.complete,
            found: report.found,
            imported: report.imported,
            duplicates: report.duplicates,
            unsupported: report.unsupported,
            errors: report.errors,
            failures: report
                .failures
                .into_iter()
                .map(LocalScanFailureView::from)
                .collect(),
        }
    }
}

fn command_error(error: ServiceError) -> AppError {
    match error.code {
        "not_found" | "unavailable" | "confirmation" => AppError::not_found(error.message),
        "input" => AppError::Config(error.message),
        _ => AppError::plugin(error.message),
    }
}

async fn blocking<T, F>(service: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> AppResult<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(service)
        .await
        .map_err(|err| AppError::plugin(format!("local music task failed: {err}")))?
}

/// Reads the list and re-checks availability of every stored path.
#[tauri::command]
pub async fn list_local_tracks(context: State<'_, AppContext>) -> AppResult<Vec<LocalTrackView>> {
    let service = context.inner().local_music.clone();
    blocking(move || Ok(service.list())).await
}

/// Reads one local row on demand, so opening a menu or editor never copies the
/// whole library into the interface.
#[tauri::command]
pub async fn get_local_track(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<LocalTrackView> {
    let service = context.inner().local_music.clone();
    blocking(move || {
        service
            .track_view(&id)
            .ok_or_else(|| AppError::not_found("local track not found"))
    })
    .await
}

/// Applies a local-only query. This never calls a network provider.
#[tauri::command]
pub async fn query_local_tracks(
    context: State<'_, AppContext>,
    query: LocalQuery,
) -> AppResult<LocalQueryResult> {
    let service = context.inner().local_music.clone();
    blocking(move || Ok(service.query(query))).await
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
        let tracks = blocking(move || Ok(service.list())).await?;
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

    let (summary, tracks) = blocking(move || Ok(service.import(paths))).await?;
    let mut report = LocalImportReport::from_summary(summary);
    report.failed.extend(failed);
    Ok(LocalImportResult { report, tracks })
}

#[tauri::command]
pub async fn export_local_track(context: State<'_, AppContext>, id: String) -> AppResult<bool> {
    let service = context.local_music.clone();
    blocking(move || {
        service
            .export_track(&id)
            .map_err(|error| AppError::plugin(error.message))
    })
    .await
}

/// Lists the folders the listener asked to scan.
#[tauri::command]
pub async fn list_local_roots(context: State<'_, AppContext>) -> AppResult<Vec<LocalRoot>> {
    let service = context.inner().local_music.clone();
    blocking(move || Ok(service.roots())).await
}

/// Opens the native folder picker. The scan itself stays an explicit action.
#[tauri::command]
pub async fn add_local_root(
    app: AppHandle,
    context: State<'_, AppContext>,
) -> AppResult<LocalRootsResult> {
    let service = context.inner().local_music.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Music folder")
            .blocking_pick_folder()
    })
    .await
    .map_err(|err| AppError::plugin(format!("folder dialog failed: {err}")))?;
    let Some(folder) = picked else {
        let roots = blocking(move || Ok(service.roots())).await?;
        return Ok(LocalRootsResult {
            canceled: true,
            roots,
        });
    };
    let path = folder
        .into_path()
        .map_err(|_| AppError::Config("the selected folder is not accessible".to_string()))?;
    let roots = blocking(move || service.add_root(&path).map_err(command_error)).await?;
    Ok(LocalRootsResult {
        canceled: false,
        roots,
    })
}

/// Stops scanning the folder. Already imported recordings stay in the library.
#[tauri::command]
pub async fn remove_local_root(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<Vec<LocalRoot>> {
    let service = context.inner().local_music.clone();
    blocking(move || service.remove_root(&id).map_err(command_error)).await
}

/// Scans all selected folders or every tracked folder when the list is empty.
#[tauri::command]
pub async fn scan_local_music(
    context: State<'_, AppContext>,
    roots: Vec<String>,
) -> AppResult<LocalScanResult> {
    let service = context.inner().local_music.clone();
    blocking(move || {
        service
            .scan(roots)
            .map(|(report, tracks)| LocalScanResult {
                report: LocalScanReportView::from_report(report),
                tracks,
            })
            .map_err(command_error)
    })
    .await
}

/// Requests cancellation of the active scan. Returns false when none runs.
#[tauri::command]
pub async fn cancel_local_scan(context: State<'_, AppContext>) -> AppResult<bool> {
    Ok(context.inner().local_music.cancel_scan())
}

#[tauri::command]
pub async fn update_local_metadata(
    context: State<'_, AppContext>,
    id: String,
    metadata: TrackMetadata,
) -> AppResult<LocalTrackView> {
    let service = context.inner().local_music.clone();
    let media = context.inner().media.clone();
    let sync = service.clone();
    let view = blocking(move || {
        service
            .update_metadata(&id, metadata)
            .map_err(command_error)
    })
    .await?;
    // The bar shows the effective metadata of the same recording; the stream
    // URL and the queue position are not touched.
    if let Some(track) = sync.media_track_by_id(&view.id) {
        media.update_track_metadata(&track);
    }
    Ok(view)
}

#[tauri::command]
pub async fn reset_local_metadata(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<LocalTrackView> {
    let service = context.inner().local_music.clone();
    let media = context.inner().media.clone();
    let sync = service.clone();
    let view = blocking(move || service.reset_metadata(&id).map_err(command_error)).await?;
    if let Some(track) = sync.media_track_by_id(&view.id) {
        media.update_track_metadata(&track);
    }
    Ok(view)
}

#[tauri::command]
pub async fn list_local_playlists(
    context: State<'_, AppContext>,
) -> AppResult<Vec<LocalPlaylistView>> {
    let service = context.inner().local_music.clone();
    blocking(move || Ok(service.playlists())).await
}

#[tauri::command]
pub async fn create_local_playlist(
    context: State<'_, AppContext>,
    name: String,
) -> AppResult<Vec<LocalPlaylistView>> {
    let service = context.inner().local_music.clone();
    blocking(move || service.create_playlist(&name).map_err(command_error)).await
}

#[tauri::command]
pub async fn rename_local_playlist(
    context: State<'_, AppContext>,
    id: String,
    name: String,
) -> AppResult<Vec<LocalPlaylistView>> {
    let service = context.inner().local_music.clone();
    blocking(move || service.rename_playlist(&id, &name).map_err(command_error)).await
}

#[tauri::command]
pub async fn delete_local_playlist(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<Vec<LocalPlaylistView>> {
    let service = context.inner().local_music.clone();
    blocking(move || service.delete_playlist(&id).map_err(command_error)).await
}

#[tauri::command]
pub async fn add_local_playlist_track(
    context: State<'_, AppContext>,
    playlist_id: String,
    track_id: String,
) -> AppResult<Vec<LocalPlaylistView>> {
    let service = context.inner().local_music.clone();
    blocking(move || {
        service
            .add_to_playlist(&playlist_id, &track_id)
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn remove_local_playlist_track(
    context: State<'_, AppContext>,
    playlist_id: String,
    index: usize,
) -> AppResult<Vec<LocalPlaylistView>> {
    let service = context.inner().local_music.clone();
    blocking(move || {
        service
            .remove_from_playlist(&playlist_id, index)
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn move_local_playlist_track(
    context: State<'_, AppContext>,
    playlist_id: String,
    from: usize,
    to: usize,
) -> AppResult<Vec<LocalPlaylistView>> {
    let service = context.inner().local_music.clone();
    blocking(move || {
        service
            .move_playlist_item(&playlist_id, from, to)
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn play_local_playlist(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<MediaState> {
    let service = context.inner().local_music.clone();
    blocking(move || service.play_playlist(&id).map_err(command_error)).await
}

#[tauri::command]
pub async fn queue_local_playlist(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<MediaState> {
    let service = context.inner().local_music.clone();
    blocking(move || service.enqueue_playlist(&id).map_err(command_error)).await
}

/// Opens a single-file picker and compares the candidate with the stored
/// record. Nothing changes until `confirm_local_relink`.
#[tauri::command]
pub async fn choose_local_replacement(
    app: AppHandle,
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<Option<RelinkPreview>> {
    let service = context.inner().local_music.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter(
                "Audio (mp3, flac, wav, m4a)",
                &["mp3", "flac", "wav", "m4a"],
            )
            .blocking_pick_file()
    })
    .await
    .map_err(|err| AppError::plugin(format!("file dialog failed: {err}")))?;
    let Some(file) = picked else {
        return Ok(None);
    };
    let path = file
        .into_path()
        .map_err(|_| AppError::Config("the selected file is not accessible".to_string()))?;
    blocking(move || {
        service
            .prepare_relink(&id, path)
            .map(Some)
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn confirm_local_relink(
    context: State<'_, AppContext>,
    id: String,
    accepted: bool,
) -> AppResult<RelinkResult> {
    let service = context.inner().local_music.clone();
    let media = context.inner().media.clone();
    let sync = service.clone();
    let result =
        blocking(move || service.confirm_relink(&id, accepted).map_err(command_error)).await?;
    if let Some(track) = sync.media_track_by_id(&result.track.id) {
        media.update_track_metadata(&track);
    }
    Ok(result)
}

#[tauri::command]
pub async fn cancel_local_relink(context: State<'_, AppContext>) -> AppResult<()> {
    context.inner().local_music.cancel_relink();
    Ok(())
}

/// Removes only the library record. The original file is untouched.
#[tauri::command]
pub async fn remove_local_track(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<Vec<LocalTrackView>> {
    let service = context.inner().local_music.clone();
    blocking(move || service.remove(&id).map_err(command_error)).await
}

/// Starts a local track through the shared player.
#[tauri::command]
pub async fn play_local_track(context: State<'_, AppContext>, id: String) -> AppResult<MediaState> {
    let service = context.inner().local_music.clone();
    blocking(move || service.play(&id).map_err(command_error)).await
}

/// Appends a local track to the current queue or starts a new session.
#[tauri::command]
pub async fn queue_local_track(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<MediaState> {
    let service = context.inner().local_music.clone();
    blocking(move || service.enqueue(&id).map_err(command_error)).await
}
