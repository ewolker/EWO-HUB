//! IPC surface of the shared audio player.
//!
//! The player itself lives in the core so playback survives a module switch.
//! The window only mirrors the state and forwards user commands.

use ewo_music_core::TrackSearchEdition;
use serde_json::{json, Value};
use tauri::State;

use crate::core::app::AppContext;
use crate::core::error::{AppError, AppResult};
use crate::plugin::services::media::{MediaState, MediaTrack, StepReason};
use crate::plugin::services::music::ServiceError;
use crate::plugin::services::track::TrackKey;

/// Serializable failure of a stream refresh.
///
/// The interface needs more than a text message: it decides whether a retry
/// may succeed, and how long a `429` asked it to wait. No URL or token is part
/// of this payload.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaStreamError {
    pub code: String,
    pub message: String,
    pub status: Option<u16>,
    pub retry_after_ms: Option<u64>,
    pub retryable: bool,
}

impl MediaStreamError {
    fn internal(message: impl Into<String>) -> Self {
        Self {
            code: "internal".to_string(),
            message: message.into(),
            status: None,
            retry_after_ms: None,
            retryable: false,
        }
    }
}

impl From<ServiceError> for MediaStreamError {
    fn from(error: ServiceError) -> Self {
        let retry_after_ms = error.retry_after_ms();
        Self {
            retryable: error.is_retryable(),
            code: error.code.to_string(),
            message: error.message,
            status: error.status,
            retry_after_ms,
        }
    }
}

/// Current state of the shared player.
#[tauri::command]
pub fn get_media_state(context: State<'_, AppContext>) -> MediaState {
    context.media.snapshot()
}

#[tauri::command]
pub fn get_music_edition(context: State<'_, AppContext>) -> TrackSearchEdition {
    context.config.music_edition()
}

#[tauri::command]
pub async fn set_music_edition(
    context: State<'_, AppContext>,
    edition: TrackSearchEdition,
) -> AppResult<TrackSearchEdition> {
    let config = context.config.clone();
    let media = context.media.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if config.set_music_edition(edition)? {
            media.maybe_prefetch_stream();
        }
        Ok(edition)
    })
    .await
    .map_err(|err| AppError::plugin(format!("music settings task failed: {err}")))?
}

#[tauri::command]
pub async fn start_track_wave(
    context: State<'_, AppContext>,
    track: MediaTrack,
) -> AppResult<MediaState> {
    if !track.can_seed_mix() {
        return Err(AppError::not_found("invalid track wave seed"));
    }
    let media = context.inner().media.clone();
    tauri::async_runtime::spawn_blocking(move || media.start_track_wave(track))
        .await
        .map_err(|err| AppError::plugin(format!("player task failed: {err}")))
}

#[tauri::command]
pub async fn start_artist_wave(
    context: State<'_, AppContext>,
    artist: ewo_music_core::FavoriteArtist,
) -> AppResult<MediaState> {
    if !artist.key.is_valid() || artist.name.trim().is_empty() || artist.name.len() > 512 {
        return Err(AppError::Config("invalid artist wave seed".into()));
    }
    let media = context.media.clone();
    tauri::async_runtime::spawn_blocking(move || media.start_artist_wave(artist))
        .await
        .map_err(|err| AppError::plugin(format!("player task failed: {err}")))
}

#[tauri::command]
pub async fn set_queue_dislike(
    context: State<'_, AppContext>,
    key: TrackKey,
    disliked: bool,
) -> AppResult<MediaState> {
    let media = context.inner().media.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if disliked {
            media.dislike_key(&key, None)
        } else {
            media.undo_dislike_key(Some(&key))
        }
    })
    .await
    .map_err(|err| AppError::plugin(format!("player task failed: {err}")))
}

/// Applies a transport command: play, pause, toggle, next, ended, previous, stop.
#[tauri::command]
pub async fn control_media(
    context: State<'_, AppContext>,
    action: String,
    played_seconds: Option<i64>,
    playback_id: Option<u64>,
) -> AppResult<MediaState> {
    let played_seconds = played_seconds.filter(|seconds| *seconds >= 0);
    let media = context.inner().media.clone();
    let current = media.snapshot();
    match action.as_str() {
        "autoMix:on" => Ok(media.set_auto_mix(true)),
        "autoMix:off" => Ok(media.set_auto_mix(false)),
        "play" => Ok(media.set_playing(true)),
        "pause" => Ok(media.set_playing(false)),
        "toggle" => Ok(media.set_playing(!current.playing)),
        "stop" => Ok(media.stop()),
        "next" => tauri::async_runtime::spawn_blocking(move || {
            media.step(1, StepReason::User, played_seconds)
        })
        .await
        .map_err(|err| AppError::plugin(format!("player task failed: {err}"))),
        // The element reached the end of the track: the station must receive
        // "trackFinished", not a deliberate "skip".
        "ended" | "finishSingle" => tauri::async_runtime::spawn_blocking(move || {
            media.step_for(1, StepReason::Finished, played_seconds, playback_id)
        })
        .await
        .map_err(|err| AppError::plugin(format!("player task failed: {err}"))),
        "unavailable" => tauri::async_runtime::spawn_blocking(move || {
            media.step_for(1, StepReason::Unavailable, None, playback_id)
        })
        .await
        .map_err(|err| AppError::plugin(format!("player task failed: {err}"))),
        "previous" => tauri::async_runtime::spawn_blocking(move || {
            media.step(-1, StepReason::User, played_seconds)
        })
        .await
        .map_err(|err| AppError::plugin(format!("player task failed: {err}"))),
        "like" => tauri::async_runtime::spawn_blocking(move || media.toggle_like())
            .await
            .map_err(|err| AppError::plugin(format!("player task failed: {err}"))),
        "dislike" => {
            tauri::async_runtime::spawn_blocking(move || media.feedback("dislike", played_seconds))
                .await
                .map_err(|err| AppError::plugin(format!("player task failed: {err}")))
        }
        "undoDislike" => tauri::async_runtime::spawn_blocking(move || media.undo_dislike())
            .await
            .map_err(|err| AppError::plugin(format!("player task failed: {err}"))),
        "shuffle" => Ok(media.set_shuffle(!current.shuffle)),
        "repeat" => Ok(media.cycle_repeat()),
        "clearQueue" => Ok(media.clear_queue()),
        other if other.starts_with("jump:") => {
            let index = parse_index(other, 1, None)?;
            tauri::async_runtime::spawn_blocking(move || media.jump(index))
                .await
                .map_err(|err| AppError::plugin(format!("player task failed: {err}")))
        }
        other if other.starts_with("remove:") => {
            let index = parse_index(other, 1, None)?;
            tauri::async_runtime::spawn_blocking(move || media.remove_at(index))
                .await
                .map_err(|err| AppError::plugin(format!("player task failed: {err}")))
        }
        other if other.starts_with("move:") => {
            let parts: Vec<&str> = other.split(':').collect();
            let from = parts
                .get(1)
                .and_then(|value| value.parse::<usize>().ok())
                .ok_or_else(|| AppError::not_found(format!("invalid player command '{other}'")))?;
            let to = parse_index(other, 2, None)?;
            tauri::async_runtime::spawn_blocking(move || media.move_track(from, to))
                .await
                .map_err(|err| AppError::plugin(format!("player task failed: {err}")))
        }
        other => Err(AppError::not_found(format!(
            "unknown player command '{other}'"
        ))),
    }
}

/// Resolves a fresh stream link for the current track.
///
/// Playback recovery calls this after a network error. The command is a thin
/// wrapper: the service checks that the track is still current, resolves one
/// forced link and never touches the queue or the index.
#[tauri::command]
pub async fn refresh_media_stream(
    context: State<'_, AppContext>,
    track_id: String,
    source: Option<String>,
) -> Result<MediaState, MediaStreamError> {
    let media = context.inner().media.clone();
    tauri::async_runtime::spawn_blocking(move || {
        media.refresh_current_stream(source.as_deref(), &track_id)
    })
    .await
    .map_err(|err| MediaStreamError::internal(format!("player task failed: {err}")))?
    .map_err(MediaStreamError::from)
}

fn parse_index(action: &str, part: usize, max: Option<usize>) -> AppResult<usize> {
    let value = action
        .split(':')
        .nth(part)
        .and_then(|item| item.parse::<usize>().ok())
        .ok_or_else(|| AppError::not_found(format!("invalid player command '{action}'")))?;
    if max.is_some_and(|limit| value > limit) {
        return Err(AppError::not_found(format!(
            "invalid player command '{action}'"
        )));
    }
    Ok(value)
}

/// Restores a queue snapshot after an undo in the shell.
#[tauri::command]
pub async fn restore_queue(context: State<'_, AppContext>, revision: u64) -> AppResult<MediaState> {
    let media = context.inner().media.clone();
    tauri::async_runtime::spawn_blocking(move || media.restore_queue(revision))
        .await
        .map_err(|err| AppError::plugin(format!("player task failed: {err}")))
}

/// Fetches lyrics for the track that is playing in the shared player.
///
/// The text is read by the core so the module sandbox and the window never
/// receive the account token. Yandex is tried first; the service falls back to
/// Genius when the track has no Yandex lyrics.
#[tauri::command]
pub async fn get_track_lyrics(
    context: State<'_, AppContext>,
    track_id: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    duration_ms: Option<i64>,
    source: Option<String>,
) -> AppResult<Value> {
    let music = context.inner().music.clone();
    tauri::async_runtime::spawn_blocking(move || {
        music
            .lyrics(&json!({
                "trackId": track_id,
                "title": title,
                "artist": artist,
                "album": album,
                "durationMs": duration_ms,
                "source": source,
            }))
            .map_err(|err| AppError::plugin(err.message))
    })
    .await
    .map_err(|err| AppError::plugin(format!("lyrics task failed: {err}")))?
}

/// Fetches time-coded lyrics for the karaoke mode. The window only receives
/// the text and its timings, never the account token or the stream URL.
#[tauri::command]
pub async fn get_track_timed_lyrics(
    context: State<'_, AppContext>,
    track_id: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    duration_ms: Option<i64>,
    source: Option<String>,
) -> AppResult<Value> {
    let music = context.inner().music.clone();
    tauri::async_runtime::spawn_blocking(move || {
        music
            .timed_lyrics(&json!({
                "trackId": track_id,
                "title": title,
                "artist": artist,
                "album": album,
                "durationMs": duration_ms,
                "source": source,
            }))
            .map_err(|err| AppError::plugin(err.message))
    })
    .await
    .map_err(|err| AppError::plugin(format!("lyrics task failed: {err}")))?
}
