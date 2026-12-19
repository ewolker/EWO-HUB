//! IPC surface of the unified music collection.
//!
//! The shell composes the collection from the local library and the Yandex
//! account. Modules never call these commands: they remain a host feature of
//! the collection view, so a sandboxed module cannot read local folder data.

use ewo_music_core::FavoriteArtist;
use tauri::State;

use crate::core::app::AppContext;
use crate::core::error::{AppError, AppResult};
use crate::plugin::services::artist::{ArtistAlbum, ArtistPage, ArtistTrack};
use crate::plugin::services::collection::{
    CollectionLikesPage, CollectionPlaylist, CollectionSnapshot, CollectionTrack,
};
use crate::plugin::services::hitmoz::SearchMode;
use crate::plugin::services::media::MediaState;
use crate::plugin::services::music::ServiceError;

/// How many rows of the external catalogue one search returns.
const HITMOZ_LIMIT: usize = 30;

#[tauri::command]
pub fn list_favorite_artists(context: State<'_, AppContext>) -> Vec<FavoriteArtist> {
    context.favorite_artists.list()
}

#[tauri::command]
pub async fn set_favorite_artist(
    context: State<'_, AppContext>,
    artist: FavoriteArtist,
    favorite: bool,
) -> AppResult<Vec<FavoriteArtist>> {
    let store = context.favorite_artists.clone();
    blocking(move || store.set(artist, favorite)).await
}

#[tauri::command]
pub async fn suggest_music_artists(
    context: State<'_, AppContext>,
    query: String,
) -> AppResult<Vec<String>> {
    let service = context.artists.clone();
    blocking(move || service.suggestions(&query).map_err(command_error)).await
}

#[tauri::command]
pub async fn music_releases(
    context: State<'_, AppContext>,
    artist: String,
) -> AppResult<Vec<ArtistAlbum>> {
    let service = context.artists.clone();
    blocking(move || service.releases(&artist).map_err(command_error)).await
}

#[tauri::command]
pub async fn music_search_library(
    context: State<'_, AppContext>,
) -> AppResult<Vec<CollectionTrack>> {
    let service = context.collection.clone();
    blocking(move || Ok(service.search_library())).await
}

#[tauri::command]
pub fn music_search_history(
    context: State<'_, AppContext>,
) -> Vec<crate::plugin::services::media::HistoryEntry> {
    let mut tracks = context.media.history_for("yandex.music");
    tracks.extend(context.media.history_for("ewo.collection"));
    tracks.extend(context.media.history_for("local.music"));
    tracks
}

#[tauri::command]
pub async fn search_audius(query: String) -> AppResult<Vec<CollectionTrack>> {
    blocking(move || crate::plugin::services::audius::search(&query).map_err(command_error)).await
}

#[tauri::command]
pub async fn search_external_catalog(
    context: State<'_, AppContext>,
    query: String,
    limit: usize,
    edition: Option<ewo_music_core::TrackSearchEdition>,
) -> AppResult<Vec<ArtistTrack>> {
    let service = context.artists.clone();
    blocking(move || {
        service
            .search_external_edition(
                &query,
                SearchMode::Title,
                limit.clamp(1, 50),
                edition.unwrap_or_default(),
            )
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn get_external_track_link(
    context: State<'_, AppContext>,
    source: String,
    id: String,
    download: bool,
) -> AppResult<String> {
    let service = context.artists.clone();
    blocking(move || {
        if download {
            service.external_download(&source, &id)
        } else {
            service.external_page(&source, &id)
        }
        .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn get_artist_page(
    context: State<'_, AppContext>,
    name: String,
    yandex_id: Option<String>,
    pages: usize,
    musicbrainz_id: Option<String>,
) -> AppResult<ArtistPage> {
    let service = context.artists.clone();
    blocking(move || {
        service
            .page(
                &name,
                yandex_id.as_deref(),
                musicbrainz_id.as_deref(),
                pages,
            )
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn get_artist_album_tracks(
    context: State<'_, AppContext>,
    source: String,
    id: String,
    genius_id: Option<String>,
    title: String,
    artist: String,
    year: Option<i64>,
) -> AppResult<Vec<ArtistTrack>> {
    let service = context.artists.clone();
    blocking(move || {
        service
            .album_tracks(&source, &id, genius_id.as_deref(), &title, &artist, year)
            .map_err(command_error)
    })
    .await
}

#[tauri::command]
pub async fn play_artist_rows(
    context: State<'_, AppContext>,
    rows: Vec<ArtistTrack>,
    index: usize,
) -> AppResult<MediaState> {
    let service = context.artists.clone();
    blocking(move || service.play_rows(rows, index).map_err(command_error)).await
}

#[tauri::command]
pub async fn resolve_artist_track(
    context: State<'_, AppContext>,
    row: ArtistTrack,
) -> AppResult<Option<CollectionTrack>> {
    let service = context.artists.clone();
    blocking(move || service.resolve(row).map_err(command_error)).await
}

/// The page of a track of the external catalogue.
///
/// The address is built from the identifier, so the page is known without
/// asking the site.
#[tauri::command]
pub async fn get_hitmoz_page(context: State<'_, AppContext>, id: String) -> AppResult<String> {
    let service = context.inner().hitmoz.clone();
    blocking(move || service.page_url(&id).map_err(command_error)).await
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

/// Searches the HitMoz catalogue for recordings outside the account.
///
/// The request runs in the core: the interface receives the rows of the
/// catalogue and never the markup of the site. The rows are candidates, the
/// file behind a row is confirmed as a whole recording when it is played.
#[tauri::command]
pub async fn search_hitmoz(
    context: State<'_, AppContext>,
    query: String,
    mode: Option<String>,
    limit: Option<usize>,
) -> AppResult<Vec<CollectionTrack>> {
    let service = context.inner().hitmoz.clone();
    let mode = SearchMode::parse(mode.as_deref().unwrap_or("title"));
    let limit = limit.unwrap_or(HITMOZ_LIMIT);
    blocking(move || {
        service
            .search(&query, mode, limit)
            .map(|tracks| {
                tracks
                    .into_iter()
                    .map(CollectionTrack::from_hitmoz)
                    .collect()
            })
            .map_err(command_error)
    })
    .await
}

/// The direct link to the file of a HitMoz track.
///
/// The file is confirmed as a whole recording before it leaves the core, so
/// a cut of the track is never handed out as a download.
#[tauri::command]
pub async fn get_hitmoz_download(context: State<'_, AppContext>, id: String) -> AppResult<String> {
    let service = context.inner().hitmoz.clone();
    blocking(move || service.download_link(&id).map_err(command_error)).await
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

#[tauri::command]
pub async fn set_collection_recording(
    context: State<'_, AppContext>,
    track: CollectionTrack,
    choice: Option<crate::plugin::services::track::TrackKey>,
) -> AppResult<CollectionTrack> {
    let service = context.inner().collection.clone();
    blocking(move || service.set_recording(track, choice).map_err(command_error)).await
}

#[tauri::command]
pub async fn automatic_collection_recording(
    context: State<'_, AppContext>,
    track: CollectionTrack,
) -> AppResult<crate::plugin::services::likes::SavedRecording> {
    let service = context.inner().collection.clone();
    blocking(move || service.automatic_recording(track).map_err(command_error)).await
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
