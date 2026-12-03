//! Yandex Music for EWO HUB.
//!
//! The module owns only the interface logic. Every privileged operation goes
//! through the host: `music:yandex` for the account and the catalog, and
//! `audio:play` for the single shared player. The module never sees the
//! account token, never opens a socket and never writes a file.
//!
//! The Yandex endpoints behind the host service are community documented and
//! are not an official public API. The interface says so, and the module
//! degrades to a readable error when a call stops working.

use hub_sdk::{alloc, free, host_call, log, pack, read_request, HostError, Request};
use serde_json::{json, Map, Value};

const MUSIC: &str = "music:yandex";
const AUDIO: &str = "audio:play";
const SEARCH_TRACKS: usize = 25;
const LIKED_LIMIT: usize = 100;
const DETAIL_LIMIT: usize = 200;
const HOME_CARDS: usize = 12;
const WAVE_STATION: &str = "user:onyourwave";

/// Entry point required by the host: hands the request to the module logic.
#[no_mangle]
pub extern "C" fn hub_call(req_ptr: i32, req_len: i32) -> i64 {
    let Some(request) = read_request(req_ptr, req_len) else {
        return 0;
    };

    let response = handle(&request);
    let data = serde_json::to_vec(&response).unwrap_or_default();
    if data.is_empty() {
        return 0;
    }

    let ptr = alloc(data.len() as i32);
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
    }
    pack(ptr, data.len() as i32)
}

/// Allocates a buffer inside the module's linear memory.
#[no_mangle]
pub extern "C" fn hub_alloc(len: i32) -> i32 {
    alloc(len)
}

/// Releases a buffer previously allocated by the module.
#[no_mangle]
pub extern "C" fn hub_free(ptr: i32, len: i32) {
    free(ptr, len)
}

fn handle(request: &Request) -> Value {
    let mut state = request.state.clone();

    if request.op == "describe" {
        if request.can(MUSIC) {
            refresh_status(request, &mut state);
            if bool_of(&state, "connected") && text_of(&state, "view") == "wave" {
                sync_wave_cache(request, &mut state);
            }
        }
    } else if request.event_type() == Some("action") {
        apply_action(request, &mut state);
    } else if request.event_type() == Some("input") && request.event_id() == Some("query") {
        let value = request
            .event
            .as_ref()
            .and_then(|event| event.get("value"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        state.insert("query".to_string(), json!(value));
    }

    json!({ "ui": build_ui(request, &state), "state": state })
}

/* ------------------------------------------------------------------ *
 * Host services
 * ------------------------------------------------------------------ */

fn call_service(service: &str, op: &str, args: Value) -> Result<Value, String> {
    let request = json!({ "service": service, "op": op, "args": args });
    let payload = serde_json::to_string(&request).unwrap_or_default();
    let mut out = vec![0u8; 256 * 1024];
    match host_call(&payload, &mut out) {
        Ok(value) => {
            if value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                Ok(value.get("data").cloned().unwrap_or(Value::Null))
            } else {
                Err(value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("the request failed")
                    .to_string())
            }
        }
        Err(HostError::PermissionDenied) => {
            Err("the module is missing a permission for this operation".to_string())
        }
        Err(err) => Err(format!("host service error: {err}")),
    }
}

fn music(op: &str, args: Value) -> Result<Value, String> {
    call_service("music", op, args)
}

fn media(op: &str, args: Value) -> Result<Value, String> {
    call_service("media", op, args)
}

/* ------------------------------------------------------------------ *
 * State helpers
 * ------------------------------------------------------------------ */

fn text_of<'a>(state: &'a Map<String, Value>, key: &str) -> &'a str {
    state.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn bool_of(state: &Map<String, Value>, key: &str) -> bool {
    state.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn number_of(state: &Map<String, Value>, key: &str) -> u64 {
    state.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn cache(state: &Map<String, Value>) -> &Map<String, Value> {
    match state.get("cache").and_then(Value::as_object) {
        Some(cache) => cache,
        None => empty_map(),
    }
}

fn cache_mut(state: &mut Map<String, Value>) -> &mut Map<String, Value> {
    if !state.get("cache").map(Value::is_object).unwrap_or(false) {
        state.insert("cache".to_string(), json!({}));
    }
    state
        .get_mut("cache")
        .and_then(Value::as_object_mut)
        .expect("cache was just created")
}

fn empty_map() -> &'static Map<String, Value> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(Map::new)
}

fn set_error(state: &mut Map<String, Value>, message: impl Into<String>) {
    state.insert("error".to_string(), json!(message.into()));
}

fn clear_error(state: &mut Map<String, Value>) {
    state.insert("error".to_string(), Value::Null);
}

fn set_view(state: &mut Map<String, Value>, view: &str) {
    state.insert("view".to_string(), json!(view));
}

fn is_liked(state: &Map<String, Value>, id: &str) -> bool {
    cache(state)
        .get("likedIds")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().any(|value| value.as_str() == Some(id)))
        .unwrap_or(false)
}

/* ------------------------------------------------------------------ *
 * Account
 * ------------------------------------------------------------------ */

fn refresh_status(request: &Request, state: &mut Map<String, Value>) {
    match music("status", json!({})) {
        Ok(data) => {
            let connected = data
                .get("connected")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            state.insert("connected".to_string(), json!(connected));
            state.insert(
                "login".to_string(),
                data.get("login").cloned().unwrap_or(Value::Null),
            );
            state.insert(
                "warning".to_string(),
                data.get("warning").cloned().unwrap_or(Value::Null),
            );
            if connected {
                if text_of(state, "view").is_empty() || text_of(state, "view") == "auth" {
                    set_view(state, "home");
                    load_liked(state);
                    load_playlists(state);
                }
                state.insert("auth".to_string(), Value::Null);
            } else {
                set_view(state, "auth");
                state.insert("auth".to_string(), Value::Null);
            }
        }
        Err(err) => {
            if !bool_of(state, "connected") {
                set_view(state, "auth");
            }
            set_error(state, err);
        }
    }
    let _ = request;
}

fn start_auth(state: &mut Map<String, Value>) {
    match music("authStart", json!({})) {
        Ok(data) => {
            state.insert("auth".to_string(), data);
            set_view(state, "auth");
        }
        Err(err) => set_error(state, err),
    }
}

fn poll_auth(state: &mut Map<String, Value>) {
    match music("authPoll", json!({})) {
        Ok(data) => {
            let status = data
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("error");
            match status {
                "success" => {
                    state.insert("auth".to_string(), Value::Null);
                    state.insert("connected".to_string(), json!(true));
                    set_view(state, "home");
                    refresh_status(&Request::default(), state);
                }
                "pending" => {
                    state.insert("auth".to_string(), data);
                    state.insert("auth_note".to_string(), json!("waiting for confirmation"));
                }
                "expired" => {
                    state.insert("auth".to_string(), Value::Null);
                    set_error(state, "the authorization code expired, start again");
                }
                "denied" => {
                    state.insert("auth".to_string(), Value::Null);
                    set_error(state, "the authorization request was denied");
                }
                "idle" => {
                    state.insert("auth".to_string(), Value::Null);
                    set_error(state, "the authorization session was lost, start again");
                }
                _ => {
                    state.insert("auth".to_string(), Value::Null);
                    set_error(state, "authorization failed");
                }
            }
        }
        Err(err) => set_error(state, err),
    }
}

fn logout(state: &mut Map<String, Value>) {
    if let Err(err) = music("logout", json!({})) {
        set_error(state, err);
        return;
    }
    state.insert("connected".to_string(), json!(false));
    state.insert("login".to_string(), Value::Null);
    state.insert("auth".to_string(), Value::Null);
    state.insert("cache".to_string(), json!({}));
    set_view(state, "auth");
}

/* ------------------------------------------------------------------ *
 * Catalog
 * ------------------------------------------------------------------ */

fn take(value: Option<&Value>, limit: usize) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().take(limit).cloned().collect())
        .unwrap_or_default()
}

fn take_tracks(mut value: Value) -> Value {
    if let Some(tracks) = value.get_mut("tracks").and_then(Value::as_array_mut) {
        tracks.truncate(DETAIL_LIMIT);
    }
    value
}

fn run_search(state: &mut Map<String, Value>) {
    let query = text_of(state, "query").trim().to_string();
    if query.is_empty() {
        set_error(state, "enter a search query");
        return;
    }
    state.insert("searched".to_string(), json!(true));
    state.insert("last_query".to_string(), json!(query.clone()));
    let kind = {
        let kind = text_of(state, "search_type");
        if kind.is_empty() {
            "all".to_string()
        } else {
            kind.to_string()
        }
    };
    let page = number_of(state, "page");
    match music(
        "search",
        json!({ "query": query, "type": kind, "page": page }),
    ) {
        Ok(data) => {
            let tracks = take(data.get("tracks"), SEARCH_TRACKS);
            let artists = take(data.get("artists"), 12);
            let albums = take(data.get("albums"), 12);
            let playlists = take(data.get("playlists"), 12);
            let cache = cache_mut(state);
            cache.insert("tracks".to_string(), json!(tracks));
            cache.insert("artists".to_string(), json!(artists));
            cache.insert("albums".to_string(), json!(albums));
            cache.insert("playlists".to_string(), json!(playlists));
            set_view(state, "search");
        }
        Err(err) => set_error(state, err),
    }
}

fn load_liked(state: &mut Map<String, Value>) {
    match music("liked", json!({})) {
        Ok(data) => {
            let tracks = take(data.get("tracks"), LIKED_LIMIT);
            let ids = take(data.get("ids"), 4000);
            let total = data
                .get("ids")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            let cache = cache_mut(state);
            cache.insert("likedTracks".to_string(), json!(tracks));
            cache.insert("likedIds".to_string(), json!(ids));
            state.insert("liked_total".to_string(), json!(total));
        }
        Err(err) => set_error(state, err),
    }
}

fn load_playlists(state: &mut Map<String, Value>) {
    match music("playlists", json!({})) {
        Ok(data) => {
            let playlists = take(data.get("playlists"), 100);
            cache_mut(state).insert("playlists".to_string(), json!(playlists));
        }
        Err(err) => set_error(state, err),
    }
}

/// Loads the shelves of the home and library views once per session.
fn ensure_library(state: &mut Map<String, Value>) {
    if cache(state).get("likedIds").is_none() {
        load_liked(state);
    }
    if cache(state).get("playlists").is_none() {
        load_playlists(state);
    }
}

fn open_album(state: &mut Map<String, Value>, id: &str) {
    match music("album", json!({ "id": id })) {
        Ok(data) => {
            state.insert(
                "back".to_string(),
                json!(text_of(state, "view").to_string()),
            );
            cache_mut(state).insert("album".to_string(), take_tracks(data));
            set_view(state, "album");
        }
        Err(err) => set_error(state, err),
    }
}

fn open_artist(state: &mut Map<String, Value>, id: &str) {
    match music("artist", json!({ "id": id })) {
        Ok(data) => {
            let mut data = data;
            if let Some(tracks) = data.get_mut("tracks").and_then(Value::as_array_mut) {
                tracks.truncate(DETAIL_LIMIT);
            }
            if let Some(albums) = data.get_mut("albums").and_then(Value::as_array_mut) {
                albums.truncate(60);
            }
            state.insert(
                "back".to_string(),
                json!(text_of(state, "view").to_string()),
            );
            cache_mut(state).insert("artist".to_string(), data);
            set_view(state, "artist");
        }
        Err(err) => set_error(state, err),
    }
}

fn open_playlist(state: &mut Map<String, Value>, uid: &str, kind: &str) {
    match music("playlist", json!({ "uid": uid, "kind": kind })) {
        Ok(data) => {
            state.insert(
                "back".to_string(),
                json!(text_of(state, "view").to_string()),
            );
            cache_mut(state).insert("playlist".to_string(), take_tracks(data));
            set_view(state, "playlist");
        }
        Err(err) => set_error(state, err),
    }
}

fn toggle_like(state: &mut Map<String, Value>, id: &str, liked: bool) {
    match music("like", json!({ "trackId": id, "liked": liked })) {
        Ok(_) => {
            let mut ids: Vec<String> = cache(state)
                .get("likedIds")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            ids.retain(|item| item != id);
            if liked {
                ids.insert(0, id.to_string());
            }
            cache_mut(state).insert("likedIds".to_string(), json!(ids));
            if !liked {
                // The "liked" view drops a track as soon as it is unliked, so
                // the list on screen matches the account.
                if let Some(tracks) = cache_mut(state)
                    .get_mut("likedTracks")
                    .and_then(Value::as_array_mut)
                {
                    tracks.retain(|track| track.get("id").and_then(Value::as_str) != Some(id));
                }
            }
        }
        Err(err) => set_error(state, err),
    }
}

fn play_track(request: &Request, state: &mut Map<String, Value>, source: Option<&str>, id: &str) {
    if !request.can(AUDIO) {
        set_error(
            state,
            format!("permission '{AUDIO}' is required to play audio"),
        );
        return;
    }
    let source = source.unwrap_or_else(|| current_source(state)).to_string();
    let tracks = source_tracks(state, &source);
    let index = tracks
        .iter()
        .position(|track| track.get("id").and_then(Value::as_str) == Some(id))
        .unwrap_or(0);
    if tracks.is_empty() {
        set_error(state, "the track is no longer in the current list");
        return;
    }
    if source == "wave" {
        let (station, batch) = wave_session(state);
        start_session(state, &tracks, index, station.as_deref(), batch.as_deref());
    } else {
        start_session(state, &tracks, index, None, None);
    }
}

/// Starts the shared player on one track of a known list and mirrors the
/// result into the module state.
fn start_session(
    state: &mut Map<String, Value>,
    tracks: &[Value],
    index: usize,
    station: Option<&str>,
    batch_id: Option<&str>,
) {
    let queue: Vec<Value> = tracks.iter().map(media_track).collect();
    let Some(track) = queue.get(index).cloned() else {
        set_error(state, "the track is no longer in the current list");
        return;
    };
    let id = track
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let mut args = json!({
        "track": track,
        "queue": queue,
        "index": index,
    });
    if let Some(station) = station {
        args["station"] = json!(station);
    }
    if let Some(batch_id) = batch_id {
        args["batchId"] = json!(batch_id);
    }

    match media("play", args) {
        Ok(media_state) => {
            if let Some(err) = media_state.get("error").and_then(Value::as_str) {
                set_error(state, err);
                return;
            }
            state.insert("now_playing".to_string(), json!(id));
            if media_state
                .get("preview")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                set_error(
                    state,
                    "Yandex returned a 30 second preview for this track. A full stream needs an active Yandex Music subscription.",
                );
            }
        }
        Err(err) => set_error(state, err),
    }
}

/// Fetches a fresh batch of the personal radio and starts it.
fn start_wave(request: &Request, state: &mut Map<String, Value>) {
    if !request.can(AUDIO) {
        set_error(
            state,
            format!("permission '{AUDIO}' is required to play audio"),
        );
        return;
    }
    let data = match music("wave", json!({ "station": WAVE_STATION })) {
        Ok(data) => data,
        Err(err) => {
            set_error(state, err);
            return;
        }
    };
    let tracks = data
        .get("tracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if tracks.is_empty() {
        set_error(state, "the wave returned no tracks");
        return;
    }
    let station = data
        .get("station")
        .and_then(Value::as_str)
        .unwrap_or(WAVE_STATION)
        .to_string();
    let batch = data.get("batchId").cloned().unwrap_or(Value::Null);

    cache_mut(state).insert(
        "wave".to_string(),
        json!({
            "station": station,
            "batchId": batch,
            "tracks": tracks,
        }),
    );
    set_view(state, "wave");
    start_session(state, &tracks, 0, Some(&station), batch.as_str());
}

/// Current station and batch marker of the wave session, if a batch is cached.
fn wave_session(state: &Map<String, Value>) -> (Option<String>, Option<String>) {
    let wave = cache(state).get("wave");
    let station = wave
        .and_then(|value| value.get("station"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let batch = wave
        .and_then(|value| value.get("batchId"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    (station, batch)
}

fn wave_next(request: &Request, state: &mut Map<String, Value>) {
    if !request.can(AUDIO) {
        set_error(
            state,
            format!("permission '{AUDIO}' is required to play audio"),
        );
        return;
    }
    match media("next", json!({ "reason": "user" })) {
        Ok(snapshot) => sync_media(state, &snapshot),
        Err(err) => set_error(state, err),
    }
}

fn wave_toggle(request: &Request, state: &mut Map<String, Value>) {
    if !request.can(AUDIO) {
        set_error(
            state,
            format!("permission '{AUDIO}' is required to play audio"),
        );
        return;
    }
    let playing = media_state(request)
        .and_then(|snapshot| snapshot.get("playing").and_then(Value::as_bool))
        .unwrap_or(false);
    match media("setPlaying", json!({ "playing": !playing })) {
        Ok(snapshot) => sync_media(state, &snapshot),
        Err(err) => set_error(state, err),
    }
}

fn wave_feedback(request: &Request, state: &mut Map<String, Value>, kind: &str) {
    if !request.can(AUDIO) {
        set_error(
            state,
            format!("permission '{AUDIO}' is required to play audio"),
        );
        return;
    }
    let Some(track_id) = media_state(request)
        .and_then(|snapshot| snapshot.get("track").cloned())
        .and_then(|track| track.get("id").and_then(Value::as_str).map(str::to_string))
    else {
        set_error(state, "start the wave first");
        return;
    };
    if kind == "like" && is_liked(state, &track_id) {
        toggle_like(state, &track_id, false);
        // Rotor knows the unlike event, but the shared player only reports
        // likes and dislikes, so the module sends this one directly.
        let (station, batch) = wave_session(state);
        let _ = music(
            "waveFeedback",
            json!({
                "station": station.unwrap_or_else(|| WAVE_STATION.to_string()),
                "type": "unlike",
                "trackId": track_id,
                "batchId": batch,
            }),
        );
        return;
    }
    match media("feedback", json!({ "kind": kind })) {
        Ok(snapshot) => {
            if kind == "like" {
                toggle_like(state, &track_id, true);
            }
            sync_media(state, &snapshot);
        }
        Err(err) => set_error(state, err),
    }
}

fn sync_media(state: &mut Map<String, Value>, snapshot: &Value) {
    if let Some(err) = snapshot.get("error").and_then(Value::as_str) {
        set_error(state, err);
        return;
    }
    if let Some(id) = snapshot
        .get("track")
        .and_then(|track| track.get("id"))
        .and_then(Value::as_str)
    {
        state.insert("now_playing".to_string(), json!(id));
    }
    if snapshot
        .get("preview")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        set_error(
            state,
            "Yandex returned a 30 second preview for this track. A full stream needs an active Yandex Music subscription.",
        );
    }
    sync_wave_from_snapshot(state, snapshot);
}

/// Keeps the wave list in step with the queue the host is actually playing.
///
/// The host continues a radio session on its own, so when the interface is
/// rebuilt after a track change the cached batch may already be old. The queue
/// from the player is the authoritative list of the current batch.
fn sync_wave_from_snapshot(state: &mut Map<String, Value>, snapshot: &Value) {
    let Some(station) = snapshot
        .get("station")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let queue = snapshot
        .get("queue")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if queue.is_empty() {
        return;
    }
    let now = snapshot
        .get("track")
        .and_then(|track| track.get("id"))
        .and_then(Value::as_str);
    let known = cache(state)
        .get("wave")
        .and_then(|wave| wave.get("tracks"))
        .and_then(Value::as_array)
        .map(|tracks| {
            tracks
                .iter()
                .any(|track| track.get("id").and_then(Value::as_str) == now)
        })
        .unwrap_or(false);
    if known {
        return;
    }
    cache_mut(state).insert(
        "wave".to_string(),
        json!({
            "station": station,
            "batchId": Value::Null,
            "tracks": queue,
        }),
    );
}

fn sync_wave_cache(request: &Request, state: &mut Map<String, Value>) {
    if let Some(snapshot) = media_state(request) {
        sync_wave_from_snapshot(state, &snapshot);
    }
}

fn current_source(state: &Map<String, Value>) -> &'static str {
    match text_of(state, "view") {
        "liked" => "liked",
        "wave" => "wave",
        "album" => "album",
        "artist" => "artist",
        "playlist" => "playlist",
        _ => "tracks",
    }
}

fn source_tracks(state: &Map<String, Value>, source: &str) -> Vec<Value> {
    let cache = cache(state);
    let node = match source {
        "liked" => cache.get("likedTracks").cloned().unwrap_or(Value::Null),
        "wave" => cache
            .get("wave")
            .and_then(|wave| wave.get("tracks"))
            .cloned()
            .unwrap_or(Value::Null),
        "album" | "artist" | "playlist" => cache
            .get(source)
            .and_then(|value| value.get("tracks"))
            .cloned()
            .unwrap_or(Value::Null),
        _ => cache.get("tracks").cloned().unwrap_or(Value::Null),
    };
    node.as_array().cloned().unwrap_or_default()
}

fn media_track(track: &Value) -> Value {
    let artists: Vec<String> = track
        .get("artists")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": track.get("id").cloned().unwrap_or(Value::Null),
        "title": track.get("title").cloned().unwrap_or(Value::Null),
        "artists": artists,
        "album": track.get("albumTitle").cloned().unwrap_or(Value::Null),
        "coverUrl": track.get("coverUrl").cloned().unwrap_or(Value::Null),
        "durationMs": track.get("durationMs").cloned().unwrap_or(Value::Null),
    })
}

/* ------------------------------------------------------------------ *
 * Actions
 * ------------------------------------------------------------------ */

fn apply_action(request: &Request, state: &mut Map<String, Value>) {
    let action = request
        .event
        .as_ref()
        .and_then(|event| event.get("action"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    clear_error(state);
    state.insert("auth_note".to_string(), Value::Null);

    if !request.can(MUSIC) {
        set_error(state, "grant 'music:yandex' to use this module");
        return;
    }

    if action == "auth:start" {
        start_auth(state);
        return;
    }
    if action == "auth:poll" {
        poll_auth(state);
        return;
    }
    if action == "auth:logout" {
        logout(state);
        return;
    }
    if action == "refresh" {
        refresh_status(request, state);
        if bool_of(state, "connected") {
            load_liked(state);
            load_playlists(state);
        }
        return;
    }

    if !bool_of(state, "connected") {
        refresh_status(request, state);
        if !bool_of(state, "connected") {
            return;
        }
    }

    if let Some(kind) = action.strip_prefix("type:") {
        state.insert("search_type".to_string(), json!(kind));
        state.insert("page".to_string(), json!(0));
        if !text_of(state, "query").trim().is_empty() {
            run_search(state);
        } else {
            set_view(state, "search");
        }
        return;
    }

    if action == "search" {
        state.insert("page".to_string(), json!(0));
        run_search(state);
        return;
    }
    if action == "page:next" {
        let page = number_of(state, "page");
        state.insert("page".to_string(), json!(page + 1));
        run_search(state);
        return;
    }
    if action == "page:prev" {
        let page = number_of(state, "page");
        state.insert("page".to_string(), json!(page.saturating_sub(1)));
        run_search(state);
        return;
    }
    if action == "tab:home" {
        set_view(state, "home");
        ensure_library(state);
        return;
    }
    if action == "tab:search" {
        set_view(state, "search");
        return;
    }
    if action == "tab:wave" {
        set_view(state, "wave");
        sync_wave_cache(request, state);
        return;
    }
    if action == "tab:library" {
        set_view(state, "library");
        ensure_library(state);
        return;
    }
    if action == "tab:liked" {
        set_view(state, "liked");
        if cache(state).get("likedIds").is_none() {
            load_liked(state);
        }
        return;
    }
    if action == "tab:playlists" {
        set_view(state, "playlists");
        if cache(state).get("playlists").is_none() {
            load_playlists(state);
        }
        return;
    }
    if action == "wave:play" {
        start_wave(request, state);
        return;
    }
    if action == "wave:next" {
        wave_next(request, state);
        return;
    }
    if action == "wave:toggle" {
        wave_toggle(request, state);
        return;
    }
    if action == "wave:like" {
        wave_feedback(request, state, "like");
        return;
    }
    if action == "wave:dislike" {
        wave_feedback(request, state, "dislike");
        return;
    }
    if action == "back" {
        let back = text_of(state, "back").to_string();
        set_view(state, if back.is_empty() { "home" } else { &back });
        return;
    }
    if let Some(id) = action.strip_prefix("open:album:") {
        open_album(state, id);
        return;
    }
    if let Some(id) = action.strip_prefix("open:artist:") {
        open_artist(state, id);
        return;
    }
    if let Some(rest) = action.strip_prefix("open:playlist:") {
        let mut parts = rest.splitn(2, ':');
        let uid = parts.next().unwrap_or("0");
        let kind = parts.next().unwrap_or_default();
        if !kind.is_empty() {
            open_playlist(state, uid, kind);
        }
        return;
    }
    if let Some(rest) = action.strip_prefix("play:") {
        match rest.split_once(':') {
            Some((source, id))
                if !id.is_empty()
                    && matches!(
                        source,
                        "tracks" | "liked" | "wave" | "album" | "artist" | "playlist"
                    ) =>
            {
                play_track(request, state, Some(source), id);
            }
            _ => play_track(request, state, None, rest),
        }
        return;
    }
    if let Some(rest) = action.strip_prefix("like:") {
        let mut parts = rest.splitn(2, ':');
        let id = parts.next().unwrap_or_default();
        let liked = parts.next().unwrap_or("1") == "1";
        if !id.is_empty() {
            toggle_like(state, id, liked);
        }
        return;
    }

    log(format!("unknown action '{action}'"));
}

/* ------------------------------------------------------------------ *
 * Interface
 * ------------------------------------------------------------------ */

fn tr<'a>(lang: &str, en: &'a str, ru: &'a str) -> &'a str {
    if lang == "ru" {
        ru
    } else {
        en
    }
}

fn build_ui(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let mut children: Vec<Value> = Vec::new();

    if !request.can(MUSIC) {
        children.push(json!({
            "type": "permission",
            "permission": MUSIC,
            "title": tr(lang, "Yandex Music access is not granted", "Доступ к Яндекс Музыке не выдан"),
            "description": tr(lang,
                "The module needs the account and catalog permission. The token is stored by the host with Windows DPAPI and is never visible to the module.",
                "Модулю нужно разрешение на аккаунт и каталог. Токен хранит ядро через Windows DPAPI, модуль его не видит."),
        }));
        children.push(json!({
            "type": "permission",
            "permission": AUDIO,
            "title": tr(lang, "Audio playback is not granted", "Воспроизведение не разрешено"),
            "description": tr(lang,
                "Without this permission the module can browse but cannot start the shared player.",
                "Без этого разрешения модуль может только просматривать каталог."),
        }));
        return vertical(children);
    }

    children.push(header(request, state));
    if !request.can(AUDIO) {
        children.push(json!({
            "type": "permission",
            "permission": AUDIO,
            "title": tr(lang, "Audio playback is not granted", "Воспроизведение не разрешено"),
            "description": tr(lang,
                "Grant this permission to start tracks; the catalog can be browsed without it.",
                "Выдайте разрешение, чтобы запускать треки; каталог доступен и без него."),
        }));
    }
    if let Some(message) = state.get("error").and_then(Value::as_str) {
        children.push(json!({ "type": "text", "tone": "err", "size": "sm", "value": message }));
    }
    if let Some(warning) = state.get("warning").and_then(Value::as_str) {
        children.push(json!({ "type": "text", "tone": "warn", "size": "sm", "value": warning }));
    }

    if !bool_of(state, "connected") || text_of(state, "view") == "auth" {
        children.push(auth_panel(request, state));
        return vertical(children);
    }

    match text_of(state, "view") {
        "home" => children.push(home_panel(request, state)),
        "wave" => children.push(wave_panel(request, state)),
        "library" => children.push(library_panel(request, state)),
        "liked" => children.push(liked_panel(request, state)),
        "playlists" => children.push(playlists_panel(request, state)),
        "album" => children.push(detail_panel(request, state, "album")),
        "artist" => children.push(detail_panel(request, state, "artist")),
        "playlist" => children.push(detail_panel(request, state, "playlist")),
        _ => {
            children.push(search_panel(request, state));
            children.push(results_panel(request, state));
        }
    }

    vertical(children)
}

fn header(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let view = text_of(state, "view");
    let login = state.get("login").and_then(Value::as_str).unwrap_or(tr(
        lang,
        "not connected",
        "не подключено",
    ));
    let connected = bool_of(state, "connected");
    let library_view = matches!(
        view,
        "library" | "liked" | "playlists" | "album" | "artist" | "playlist"
    );

    let tabs = json!({
        "type": "tabs",
        "grow": true,
        "items": [
            tab_item(tr(lang, "home", "главная"), "tab:home", view == "home"),
            tab_item(tr(lang, "search", "поиск"), "tab:search", view == "search"),
            tab_item(tr(lang, "my wave", "моя волна"), "tab:wave", view == "wave"),
            tab_item(tr(lang, "library", "коллекция"), "tab:library", library_view),
        ],
    });

    let mut row = vec![tabs];
    if connected {
        row.push(
            json!({ "type": "badge", "value": tr(lang, "connected", "подключено"), "tone": "ok" }),
        );
        row.push(json!({ "type": "text", "size": "sm", "tone": "muted", "value": login }));
        row.push(button(
            "refresh",
            "refresh",
            tr(lang, "refresh", "обновить"),
            "default",
        ));
        row.push(button(
            "auth:logout",
            "auth:logout",
            tr(lang, "disconnect", "отключить"),
            "default",
        ));
    }

    json!({
        "type": "stack",
        "dir": "horizontal",
        "gap": 8,
        "children": row,
    })
}

fn tab_item(label: &str, action: &str, active: bool) -> Value {
    json!({ "label": label, "action": action, "active": active })
}

fn home_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let liked = cache(state)
        .get("likedTracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let playlists = cache(state)
        .get("playlists")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut children = vec![wave_hero(
        lang,
        vec![
            button(
                "wave:play",
                "wave:play",
                tr(lang, "start the wave", "включить волну"),
                "accent",
            ),
            button(
                "tab:wave",
                "tab:wave",
                tr(lang, "open the station", "открыть станцию"),
                "default",
            ),
        ],
    )];

    if liked.is_empty() && playlists.is_empty() {
        children.push(json!({
            "type": "text",
            "size": "sm",
            "tone": "muted",
            "value": tr(lang,
                "the library is empty — find music in search and like a few tracks",
                "коллекция пуста — найдите музыку в поиске и отметьте несколько треков"),
        }));
        children.push(button(
            "tab:search",
            "tab:search",
            tr(lang, "go to search", "перейти к поиску"),
            "default",
        ));
        return vertical(children);
    }

    if !liked.is_empty() {
        children.push(shelf(
            tr(lang, "recently liked", "недавно отмечено"),
            Some(&format!("{} {}", liked.len(), tr(lang, "tracks", "треков"))),
            Some("tab:liked"),
            tr(lang, "show all", "показать все"),
            liked
                .iter()
                .take(HOME_CARDS)
                .map(|track| track_card("liked", track))
                .collect(),
        ));
    }
    if !playlists.is_empty() {
        children.push(shelf(
            tr(lang, "your playlists", "ваши плейлисты"),
            Some(&format!(
                "{} {}",
                playlists.len(),
                tr(lang, "playlists", "плейлистов")
            )),
            Some("tab:playlists"),
            tr(lang, "show all", "показать все"),
            playlists
                .iter()
                .take(HOME_CARDS)
                .map(|playlist| playlist_card(lang, playlist))
                .collect(),
        ));
    }

    vertical(children)
}

fn wave_hero(lang: &str, actions: Vec<Value>) -> Value {
    hero(
        tr(lang, "personal radio", "персональное радио"),
        tr(lang, "My Wave", "Моя волна"),
        tr(lang, "endless station based on your taste", "бесконечная станция по вашему вкусу"),
        tr(lang,
            "The station builds the next batch on the fly. Playback continues when the current batch ends, and skipping, likes and dislikes train the recommendations.",
            "Станция собирает следующую партию на ходу. Когда текущая заканчивается, воспроизведение продолжается, а пропуски, лайки и дизлайки влияют на рекомендации."),
        None,
        None,
        actions,
    )
}

fn wave_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let wave = cache(state)
        .get("wave")
        .and_then(|value| value.get("tracks"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if wave.is_empty() {
        let mut children = vec![wave_hero(
            lang,
            vec![button(
                "wave:play",
                "wave:play",
                tr(lang, "start the wave", "включить волну"),
                "accent",
            )],
        )];
        children.push(json!({
            "type": "text",
            "size": "sm",
            "tone": "muted",
            "value": tr(lang,
                "The station needs an active Yandex Music account. The stream link stays inside the host player.",
                "Для станции нужен активный аккаунт Яндекс Музыки. Ссылка на поток остаётся внутри плеера ядра."),
        }));
        return vertical(children);
    }

    let snapshot = media_state(request);
    let wave_active = snapshot
        .as_ref()
        .and_then(|value| value.get("station"))
        .and_then(Value::as_str)
        .is_some_and(|station| !station.is_empty());
    let track = if wave_active {
        snapshot
            .as_ref()
            .and_then(|value| value.get("track"))
            .filter(|value| !value.is_null())
            .cloned()
    } else {
        None
    };
    let playing = wave_active
        && snapshot
            .as_ref()
            .and_then(|value| value.get("playing"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let fallback = wave.first().cloned().unwrap_or(Value::Null);
    let hero_track = track.clone().unwrap_or(fallback);
    let active_id = if wave_active {
        track
            .as_ref()
            .and_then(|value| value.get("id"))
            .and_then(Value::as_str)
    } else {
        None
    };
    let liked = active_id.is_some_and(|id| is_liked(state, id));

    let mut actions: Vec<Value> = Vec::new();
    if wave_active {
        actions.push(button(
            "wave:toggle",
            "wave:toggle",
            if playing {
                tr(lang, "pause", "пауза")
            } else {
                tr(lang, "play", "играть")
            },
            "accent",
        ));
        actions.push(button(
            "wave:next",
            "wave:next",
            tr(lang, "skip", "пропустить"),
            "default",
        ));
        actions.push(button(
            "wave:like",
            "wave:like",
            if liked {
                tr(lang, "liked", "нравится")
            } else {
                tr(lang, "like", "нравится")
            },
            if liked { "accent" } else { "default" },
        ));
        actions.push(button(
            "wave:dislike",
            "wave:dislike",
            tr(lang, "dislike", "не нравится"),
            "danger",
        ));
        actions.push(button(
            "wave:play",
            "wave:play",
            tr(lang, "restart", "заново"),
            "default",
        ));
    } else {
        // The cache may still hold a batch after a restart or after another
        // station took over the player. A fresh session is started instead of
        // toggling a player that is not on the wave.
        actions.push(button(
            "wave:play",
            "wave:play",
            tr(lang, "start the wave", "включить волну"),
            "accent",
        ));
    }

    let mut children = if wave_active {
        let title = hero_track
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(tr(lang, "My Wave", "Моя волна"));
        let subtitle = join_artists(&hero_track);
        let cover = hero_track.get("coverUrl").and_then(Value::as_str);
        vec![hero(
            tr(
                lang,
                "live radio · user:onyourwave",
                "живое радио · user:onyourwave",
            ),
            title,
            &subtitle,
            tr(lang,
                "The queue refills by itself. The next batch is requested when this one ends.",
                "Очередь пополняется сама: следующая партия запрашивается, когда заканчивается текущая."),
            cover,
            Some(tr(lang, "wave", "волна")),
            actions,
        )]
    } else {
        vec![wave_hero(lang, actions)]
    };

    children.push(section_title(if wave_active {
        tr(lang, "current batch", "текущая партия")
    } else {
        tr(lang, "last batch", "прошлая партия")
    }));
    children.push(track_block(
        &wave,
        &|track_id| is_liked(state, track_id),
        active_id,
        "wave",
        "wave",
    ));

    vertical(children)
}

fn library_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let liked = cache(state)
        .get("likedTracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let playlists = cache(state)
        .get("playlists")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if liked.is_empty() && playlists.is_empty() {
        return vertical(vec![
            json!({
                "type": "text",
                "size": "sm",
                "tone": "muted",
                "value": tr(lang, "nothing in the library yet", "в коллекции пока ничего нет"),
            }),
            button(
                "tab:search",
                "tab:search",
                tr(lang, "find music", "найти музыку"),
                "accent",
            ),
        ]);
    }

    let mut children: Vec<Value> = Vec::new();
    if !liked.is_empty() {
        children.push(shelf(
            tr(lang, "liked tracks", "мне нравится"),
            Some(&format!("{} {}", liked.len(), tr(lang, "tracks", "треков"))),
            Some("tab:liked"),
            tr(lang, "show all", "показать все"),
            liked
                .iter()
                .take(HOME_CARDS)
                .map(|track| track_card("liked", track))
                .collect(),
        ));
    }
    if !playlists.is_empty() {
        children.push(shelf(
            tr(lang, "playlists", "плейлисты"),
            None,
            Some("tab:playlists"),
            tr(lang, "show all", "показать все"),
            playlists
                .iter()
                .take(HOME_CARDS)
                .map(|playlist| playlist_card(lang, playlist))
                .collect(),
        ));
    }
    vertical(children)
}

fn track_card(source: &str, track: &Value) -> Value {
    let id = track.get("id").and_then(Value::as_str).unwrap_or_default();
    json!({
        "type": "card",
        "id": format!("{source}:card:{id}"),
        "cover": track.get("coverUrl").cloned().unwrap_or(Value::Null),
        "title": track.get("title").cloned().unwrap_or(Value::Null),
        "subtitle": join_artists(track),
        "action": format!("play:{source}:{id}"),
    })
}

fn playlist_card(lang: &str, playlist: &Value) -> Value {
    let uid = playlist
        .get("uid")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("0");
    let kind = playlist
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let count = playlist
        .get("trackCount")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    json!({
        "type": "card",
        "id": format!("playlist:card:{uid}:{kind}"),
        "cover": playlist.get("coverUrl").cloned().unwrap_or(Value::Null),
        "title": playlist.get("title").cloned().unwrap_or(Value::Null),
        "subtitle": format!("{count} {}", tr(lang, "tracks", "треков")),
        "action": format!("open:playlist:{uid}:{kind}"),
    })
}

fn album_card(album: &Value) -> Value {
    let id = album.get("id").and_then(Value::as_str).unwrap_or_default();
    let mut subtitle = join_artists(album);
    if let Some(year) = album.get("year").and_then(Value::as_i64) {
        subtitle = format!("{subtitle} · {year}");
    }
    json!({
        "type": "card",
        "id": format!("album:card:{id}"),
        "cover": album.get("coverUrl").cloned().unwrap_or(Value::Null),
        "title": album.get("title").cloned().unwrap_or(Value::Null),
        "subtitle": subtitle,
        "action": format!("open:album:{id}"),
    })
}

fn artist_card(artist: &Value) -> Value {
    let id = artist.get("id").and_then(Value::as_str).unwrap_or_default();
    json!({
        "type": "card",
        "id": format!("artist:card:{id}"),
        "cover": artist.get("coverUrl").cloned().unwrap_or(Value::Null),
        "title": artist.get("name").cloned().unwrap_or(Value::Null),
        "subtitle": join_genres(artist),
        "action": format!("open:artist:{id}"),
    })
}

fn auth_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let mut children: Vec<Value> = Vec::new();

    children.push(json!({
        "type": "text",
        "size": "sm",
        "value": tr(lang,
            "Connect your Yandex account with the device code flow. The browser never shares your password with EWO HUB.",
            "Подключите аккаунт Яндекс по коду устройства. Браузер не передаёт пароль в EWO HUB."),
    }));

    if let Some(auth) = state.get("auth").filter(|value| value.is_object()) {
        let code = auth.get("userCode").and_then(Value::as_str).unwrap_or("-");
        let url = auth
            .get("verificationUrl")
            .and_then(Value::as_str)
            .unwrap_or("https://ya.ru/device");
        let expires = auth.get("expiresIn").and_then(Value::as_i64).unwrap_or(300);
        children.push(json!({
            "type": "kv",
            "items": [
                { "key": tr(lang, "code", "код"), "value": code },
                { "key": tr(lang, "link", "ссылка"), "value": url },
                { "key": tr(lang, "valid for", "действует"), "value": format!("{} s", expires) },
            ],
        }));
        children.push(json!({
            "type": "stack",
            "dir": "horizontal",
            "children": [
                { "type": "link", "label": tr(lang, "open the verification page", "открыть страницу подтверждения"), "href": url },
                { "type": "button", "id": "auth:poll", "action": "auth:poll", "label": tr(lang, "check the confirmation", "проверить подтверждение"), "variant": "accent" },
            ],
        }));
        if let Some(note) = state.get("auth_note").and_then(Value::as_str) {
            children.push(json!({ "type": "text", "size": "sm", "tone": "warn", "value": note }));
        }
    } else {
        children.push(button(
            "auth:start",
            "auth:start",
            tr(
                lang,
                "connect a Yandex account",
                "подключить аккаунт Яндекс",
            ),
            "accent",
        ));
        children.push(json!({
            "type": "text",
            "size": "sm",
            "tone": "muted",
            "value": tr(lang,
                "Catalog calls use a community documented API, not an official Yandex contract. Some features (for example listening history) are not exposed by it and are not imitated.",
                "Запросы каталога используют неофициальный API, а не официальный контракт Яндекса. Часть возможностей (например, история прослушиваний) в нём недоступна и не имитируется."),
        }));
    }

    panel(tr(lang, "connection", "подключение"), None, children)
}

fn search_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let query = text_of(state, "query");
    let kind = text_of(state, "search_type");
    let kind = if kind.is_empty() { "all" } else { kind };

    let mut children: Vec<Value> = Vec::new();
    children.push(json!({
        "type": "input",
        "id": "query",
        "label": tr(lang, "search", "поиск"),
        "placeholder": tr(lang, "track, artist, album or playlist", "трек, исполнитель, альбом или плейлист"),
        "value": query,
    }));

    let types = [
        ("all", tr(lang, "all", "всё")),
        ("track", tr(lang, "tracks", "треки")),
        ("artist", tr(lang, "artists", "исполнители")),
        ("album", tr(lang, "albums", "альбомы")),
        ("playlist", tr(lang, "playlists", "плейлисты")),
    ];
    let mut buttons: Vec<Value> = types
        .iter()
        .map(|(value, label)| {
            button(
                &format!("type:{value}"),
                &format!("type:{value}"),
                label,
                if kind == *value { "accent" } else { "default" },
            )
        })
        .collect();
    buttons.push(button(
        "search",
        "search",
        tr(lang, "find", "найти"),
        "accent",
    ));
    children.push(horizontal(buttons));

    panel(tr(lang, "search", "поиск"), None, children)
}

fn results_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let cache = cache(state);
    let now = now_playing(request);
    let liked = |id: &str| is_liked(state, id);

    let tracks = cache
        .get("tracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let artists = cache
        .get("artists")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let albums = cache
        .get("albums")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let playlists = cache
        .get("playlists")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if tracks.is_empty() && artists.is_empty() && albums.is_empty() && playlists.is_empty() {
        let message = if bool_of(state, "searched") {
            format!(
                "{} \"{}\"",
                tr(lang, "nothing found for", "ничего не найдено по запросу"),
                text_of(state, "last_query")
            )
        } else {
            tr(
                lang,
                "nothing found yet — enter a query and press find",
                "пока ничего нет — введите запрос и нажмите «найти»",
            )
            .to_string()
        };
        return panel(
            tr(lang, "results", "результаты"),
            None,
            vec![json!({
                "type": "text",
                "size": "sm",
                "tone": "muted",
                "value": message,
            })],
        );
    }

    let mut children: Vec<Value> = Vec::new();
    if !tracks.is_empty() {
        children.push(section_title(tr(lang, "tracks", "треки")));
        children.push(track_block(
            &tracks,
            &liked,
            now.as_deref(),
            "tracks",
            "tracks",
        ));
    }
    if !artists.is_empty() {
        children.push(shelf(
            tr(lang, "artists", "исполнители"),
            None,
            None,
            "",
            artists.iter().map(artist_card).collect(),
        ));
    }
    if !albums.is_empty() {
        children.push(shelf(
            tr(lang, "albums", "альбомы"),
            None,
            None,
            "",
            albums.iter().map(album_card).collect(),
        ));
    }
    if !playlists.is_empty() {
        children.push(shelf(
            tr(lang, "playlists", "плейлисты"),
            None,
            None,
            "",
            playlists
                .iter()
                .map(|playlist| playlist_card(lang, playlist))
                .collect(),
        ));
    }

    let page = number_of(state, "page");
    let mut nav: Vec<Value> = Vec::new();
    if page > 0 {
        nav.push(button(
            "page:prev",
            "page:prev",
            tr(lang, "previous page", "назад"),
            "default",
        ));
    }
    if !tracks.is_empty() || !albums.is_empty() {
        nav.push(button(
            "page:next",
            "page:next",
            tr(lang, "next page", "дальше"),
            "default",
        ));
    }
    if !nav.is_empty() {
        children.push(horizontal(nav));
    }

    panel(tr(lang, "results", "результаты"), None, children)
}

fn liked_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let tracks = cache(state)
        .get("likedTracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = number_of(state, "liked_total");

    if tracks.is_empty() {
        return vertical(vec![
            json!({
                "type": "text",
                "size": "sm",
                "tone": "muted",
                "value": tr(lang, "no liked tracks in the account", "в аккаунте нет отмеченных треков"),
            }),
            button(
                "tab:search",
                "tab:search",
                tr(lang, "find music", "найти музыку"),
                "accent",
            ),
        ]);
    }

    let first = tracks
        .first()
        .and_then(|track| track.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut children = vec![hero(
        tr(lang, "library", "коллекция"),
        tr(lang, "liked tracks", "мне нравится"),
        &format!("{} {}", tracks.len(), tr(lang, "tracks", "треков")),
        "",
        None,
        None,
        vec![
            button(
                "liked:play",
                &format!("play:liked:{first}"),
                tr(lang, "play all", "играть всё"),
                "accent",
            ),
            button("back", "back", tr(lang, "back", "назад"), "default"),
        ],
    )];
    children.push(track_block(
        &tracks,
        &|id| is_liked(state, id),
        now_playing(request).as_deref(),
        "liked",
        "liked",
    ));
    if total as usize > tracks.len() {
        children.push(json!({
            "type": "text",
            "size": "sm",
            "tone": "muted",
            "value": format!(
                "{} {} / {}",
                tr(lang, "showing", "показано"),
                tracks.len(),
                total
            ),
        }));
    }
    vertical(children)
}

fn playlists_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let playlists = cache(state)
        .get("playlists")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if playlists.is_empty() {
        return vertical(vec![json!({
            "type": "text",
            "size": "sm",
            "tone": "muted",
            "value": tr(lang, "the account has no playlists", "в аккаунте нет плейлистов"),
        })]);
    }

    let cards: Vec<Value> = playlists
        .iter()
        .map(|playlist| playlist_card(lang, playlist))
        .collect();
    vertical(vec![
        hero(
            tr(lang, "library", "коллекция"),
            tr(lang, "playlists", "плейлисты"),
            &format!(
                "{} {}",
                playlists.len(),
                tr(lang, "playlists", "плейлистов")
            ),
            "",
            None,
            None,
            vec![button("back", "back", tr(lang, "back", "назад"), "default")],
        ),
        json!({ "type": "grid", "columns": 4, "children": cards }),
    ])
}

fn detail_panel(request: &Request, state: &Map<String, Value>, kind: &str) -> Value {
    let lang = request.locale();
    let cache = cache(state);
    let data = cache.get(kind).cloned().unwrap_or(Value::Null);
    let mut children: Vec<Value> = Vec::new();
    let tracks = data
        .get("tracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let first = tracks
        .first()
        .and_then(|track| track.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default();

    let mut actions = Vec::new();
    if !first.is_empty() {
        actions.push(button(
            "detail:play",
            &format!("play:{kind}:{first}"),
            tr(lang, "play all", "играть всё"),
            "accent",
        ));
    }

    match kind {
        "album" => {
            let subtitle = join_artists(&data);
            let year = data
                .get("year")
                .and_then(Value::as_i64)
                .map(|year| format!(" · {year}"))
                .unwrap_or_default();
            actions.push(button("back", "back", tr(lang, "back", "назад"), "default"));
            children.push(hero(
                tr(lang, "album", "альбом"),
                data.get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Untitled"),
                &format!("{subtitle}{year}"),
                "",
                data.get("coverUrl").and_then(Value::as_str),
                None,
                actions,
            ));
        }
        "playlist" => {
            actions.push(button("back", "back", tr(lang, "back", "назад"), "default"));
            children.push(hero(
                tr(lang, "playlist", "плейлист"),
                data.get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Playlist"),
                data.get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                "",
                data.get("coverUrl").and_then(Value::as_str),
                None,
                actions,
            ));
        }
        _ => {
            let artist = data.get("artist").cloned().unwrap_or(Value::Null);
            actions.push(button("back", "back", tr(lang, "back", "назад"), "default"));
            children.push(hero(
                tr(lang, "artist", "исполнитель"),
                artist
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Artist"),
                &join_genres(&artist),
                artist
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                artist.get("coverUrl").and_then(Value::as_str),
                None,
                actions,
            ));
            if let Some(albums) = data.get("albums").and_then(Value::as_array) {
                if !albums.is_empty() {
                    children.push(shelf(
                        tr(lang, "albums", "альбомы"),
                        None,
                        None,
                        "",
                        albums.iter().map(album_card).collect(),
                    ));
                }
            }
        }
    }

    if tracks.is_empty() {
        children.push(json!({
            "type": "text",
            "size": "sm",
            "tone": "muted",
            "value": tr(lang, "no tracks are available here", "здесь нет доступных треков"),
        }));
    } else {
        children.push(track_block(
            &tracks,
            &|id| is_liked(state, id),
            now_playing(request).as_deref(),
            kind,
            kind,
        ));
    }

    vertical(children)
}

fn track_block(
    tracks: &[Value],
    liked: &dyn Fn(&str) -> bool,
    now: Option<&str>,
    prefix: &str,
    source: &str,
) -> Value {
    vertical(
        tracks
            .iter()
            .enumerate()
            .map(|(index, track)| track_row(track, liked, now, prefix, source, index))
            .collect(),
    )
}

fn track_row(
    track: &Value,
    liked: &dyn Fn(&str) -> bool,
    now: Option<&str>,
    prefix: &str,
    source: &str,
    index: usize,
) -> Value {
    let id = track.get("id").and_then(Value::as_str).unwrap_or_default();
    let title = track
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Untitled");
    let is_liked = liked(id);
    let is_now = now == Some(id);
    let duration = track
        .get("durationMs")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    let preview = track
        .get("preview")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let available = track
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    json!({
        "type": "track",
        "id": format!("{prefix}:track:{index}"),
        "index": index + 1,
        "cover": track.get("coverUrl").cloned().unwrap_or(Value::Null),
        "title": title,
        "subtitle": join_artists(track),
        "duration": clock(duration),
        "active": is_now,
        "liked": is_liked,
        "preview": preview,
        "unavailable": !available,
        "playAction": format!("play:{source}:{id}"),
        "likeAction": format!("like:{id}:{}", if is_liked { 0 } else { 1 }),
    })
}

fn hero(
    kicker: &str,
    title: &str,
    subtitle: &str,
    description: &str,
    cover: Option<&str>,
    badge: Option<&str>,
    actions: Vec<Value>,
) -> Value {
    json!({
        "type": "hero",
        "kicker": kicker,
        "title": title,
        "subtitle": subtitle,
        "description": description,
        "cover": cover,
        "badge": badge,
        "actions": actions,
    })
}

fn shelf(
    title: &str,
    subtitle: Option<&str>,
    action: Option<&str>,
    action_label: &str,
    children: Vec<Value>,
) -> Value {
    json!({
        "type": "shelf",
        "title": title,
        "subtitle": subtitle,
        "action": action,
        "actionLabel": action_label,
        "children": children,
    })
}

/* ------------------------------------------------------------------ *
 * Small builders
 * ------------------------------------------------------------------ */

fn vertical(children: Vec<Value>) -> Value {
    json!({ "type": "stack", "dir": "vertical", "children": children })
}

fn horizontal(children: Vec<Value>) -> Value {
    json!({ "type": "stack", "dir": "horizontal", "gap": 6, "children": children })
}

fn panel(title: &str, subtitle: Option<&str>, children: Vec<Value>) -> Value {
    json!({
        "type": "panel",
        "title": title,
        "subtitle": subtitle,
        "children": children,
    })
}

fn section_title(value: &str) -> Value {
    json!({ "type": "text", "size": "sm", "tone": "muted", "value": value })
}

fn button(id: &str, action: &str, label: &str, variant: &str) -> Value {
    json!({
        "type": "button",
        "id": id,
        "action": action,
        "label": label,
        "variant": variant,
    })
}

fn media_state(request: &Request) -> Option<Value> {
    if !request.can(AUDIO) {
        return None;
    }
    media("state", json!({})).ok()
}

fn now_playing(request: &Request) -> Option<String> {
    media_state(request)?
        .get("track")
        .and_then(|track| track.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn join_artists(value: &Value) -> String {
    value
        .get("artists")
        .and_then(Value::as_array)
        .map(|artists| {
            artists
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown artist".to_string())
}

fn join_genres(value: &Value) -> String {
    value
        .get("genres")
        .and_then(Value::as_array)
        .map(|genres| {
            genres
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "artist".to_string())
}

fn clock(ms: i64) -> String {
    if ms <= 0 {
        return "--:--".to_string();
    }
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
