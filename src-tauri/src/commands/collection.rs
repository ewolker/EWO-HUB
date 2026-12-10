//! IPC surface of the unified music collection.
//!
//! The shell composes the collection from the local library and the Yandex
//! account. Modules never call these commands: they remain a host feature of
//! the collection view, so a sandboxed module cannot read local folder data.

use tauri::State;

use crate::core::app::AppContext;
use crate::core::error::{AppError, AppResult};
use crate::plugin::services::collection::{
    CollectionLikesPage, CollectionPlaylist, CollectionSnapshot, CollectionTrack,
};
use crate::plugin::services::media::MediaState;
use crate::plugin::services::music::ServiceError;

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
        .map_err(|err| AppError::plugin(format!("collection task failed: {err}")))?
}

/// Reads every list of the collection once, on an explicit request.
#[tauri::command]
pub async fn get_music_collection(context: State<'_, AppContext>) -> AppResult<CollectionSnapshot> {
    let service = context.inner().collection.clone();
    blocking(move || service.snapshot().map_err(command_error)).await
}

/// Loads a cursor page of Yandex likes for the unified collection.
#[tauri::command]
pub async fn get_music_collection_liked_page(
    context: State<'_, AppContext>,
    cursor: String,
    limit: usize,
) -> AppResult<CollectionLikesPage> {
    let service = context.inner().collection.clone();
    blocking(move || service.liked_page(&cursor, limit).map_err(command_error)).await
}

/// Toggles a like. Yandex stays account state, other sources are stored here.
#[tauri::command]
pub async fn set_collection_like(
    context: State<'_, AppContext>,
    track: CollectionTrack,
    liked: bool,
) -> AppResult<CollectionTrack> {
    let service = context.inner().collection.clone();
    blocking(move || service.set_like(track, liked).map_err(command_error)).await
}

/// Replaces the queue with a collection list and starts at a row.
#[tauri::command]
pub async fn play_collection_tracks(
    context: State<'_, AppContext>,
    tracks: Vec<CollectionTrack>,
    index: usize,
) -> AppResult<MediaState> {
    let service = context.inner().collection.clone();
    blocking(move || service.play(tracks, index).map_err(command_error)).await
}

/// Appends a collection list to the current session.
#[tauri::command]
pub async fn enqueue_collection_tracks(
    context: State<'_, AppContext>,
    tracks: Vec<CollectionTrack>,
) -> AppResult<MediaState> {
    let service = context.inner().collection.clone();
    blocking(move || service.enqueue(tracks).map_err(command_error)).await
}

#[tauri::command]
pub async fn create_collection_playlist(
    context: State<'_, AppContext>,
    name: String,
) -> AppResult<Vec<CollectionPlaylist>> {
    let service = context.inner().collection.clone();
    blocking(move || service.create_playlist(&name).map_err(command_error)).await
}

#[tauri::command]
pub async fn rename_collection_playlist(
    context: State<'_, AppContext>,
    id: String,
    name: String,
) -> AppResult<Vec<CollectionPlaylist>> {
    let service = context.inner().collection.clone();
    blocking(move || service.rename_playlist(&id, &name).map_err(command_error)).await
}

#[tauri::command]
pub async fn delete_collection_playlist(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<Vec<CollectionPlaylist>> {
    let service = context.inner().collection.clone();
    blocking(move || service.delete_playlist(&id).map_err(command_error)).await
}

#[tauri::command]
pub async fn add_collection_playlist_track(
    context: State<'_, AppContext>,
    playlist_id: String,
    track: CollectionTrack,
) -> AppResult<Vec<CollectionPlaylist>> {
    let service = context.inner().collection.clone();
    blocking(move || service.add_item(&playlist_id, track).map_err(command_error)).await
}

#[tauri::command]
pub async fn remove_collection_playlist_track(
    context: State<'_, AppContext>,
    playlist_id: String,
    index: usize,
) -> AppResult<Vec<CollectionPlaylist>> {
    let service = context.inner().collection.clone();
    blocking(move || {
        service
            .remove_item(&playlist_id, index)
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn move_collection_playlist_track(
    context: State<'_, AppContext>,
    playlist_id: String,
    from: usize,
    to: usize,
) -> AppResult<Vec<CollectionPlaylist>> {
    let service = context.inner().collection.clone();
    blocking(move || {
        service
            .move_item(&playlist_id, from, to)
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn play_collection_playlist(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<MediaState> {
    let service = context.inner().collection.clone();
    blocking(move || service.play_playlist(&id).map_err(command_error)).await
}

#[tauri::command]
pub async fn enqueue_collection_playlist(
    context: State<'_, AppContext>,
    id: String,
) -> AppResult<MediaState> {
    let service = context.inner().collection.clone();
    blocking(move || service.enqueue_playlist(&id).map_err(command_error)).await
}
