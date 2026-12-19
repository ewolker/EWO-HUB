//! EWO MUSIC for EWO HUB.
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
/// Page size of the liked collection. The host accepts 1..=100 per page.
const LIKED_PAGE: usize = 100;
const DETAIL_LIMIT: usize = 200;
const HOME_CARDS: usize = 12;
const WAVE_STATION: &str = "user:onyourwave";
const MIX_STATION: &str = "ewo:mix";
const WAVE_BATCH_LIMIT: usize = 12;
/// Page size of the listening history, bounded by the host page contract.
const HISTORY_PAGE: usize = 100;

/// Genre stations of the rotor. The labels are localized by the module.
const GENRES: &[(&str, &str, &str)] = &[
    ("genre:pop", "pop", "поп"),
    ("genre:rock", "rock", "рок"),
    ("genre:rap", "rap", "рэп"),
    ("genre:electronic", "electronic", "электроника"),
    ("genre:indie", "indie", "инди"),
    ("genre:metal", "metal", "метал"),
    ("genre:jazz", "jazz", "джаз"),
    ("genre:classical", "classical", "классика"),
    ("genre:rnb", "r&b", "r&b"),
    ("genre:reggae", "reggae", "регги"),
    ("genre:folk", "folk", "фолк"),
    ("genre:soundtrack", "soundtrack", "саундтреки"),
    ("genre:shanson", "chanson", "шансон"),
    ("genre:estrada", "pop classics", "эстрада"),
    ("genre:rusrap", "russian rap", "русский рэп"),
    ("genre:ruspop", "russian pop", "русская поп-музыка"),
    ("genre:rusrock", "russian rock", "русский рок"),
];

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
            refresh_status(request, &mut state, false);
            if bool_of(&state, "connected") {
                // The player bar shows the like state of the current track, so
                // the identifier set has to exist before any playback starts.
                if cache(&state).get("likedIds").is_none() && liked_load_due(&state, request.now) {
                    load_liked_ids(&mut state);
                    if request.now > 0 {
                        state.insert("liked_checked_at".to_string(), json!(request.now));
                    }
                }
                sync_liked_from_media(request, &mut state);
                match text_of(&state, "view") {
                    "wave" => sync_wave_cache(request, &mut state),
                    "history" => sync_history(request, &mut state),
                    _ => {}
                }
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

/// Pushes the current view onto the navigation stack before a detail page.
fn push_back(state: &mut Map<String, Value>) {
    let current = text_of(state, "view").to_string();
    if current.is_empty() || current == "auth" {
        return;
    }
    let mut stack: Vec<String> = state
        .get("back_stack")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if stack.last().map(String::as_str) == Some(current.as_str()) {
        return;
    }
    stack.push(current);
    if stack.len() > 24 {
        stack.remove(0);
    }
    state.insert("back_stack".to_string(), json!(stack));
}

fn pop_back(state: &mut Map<String, Value>) -> String {
    let mut stack: Vec<String> = state
        .get("back_stack")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    stack.pop().unwrap_or_else(|| "home".to_string())
}

fn is_liked(state: &Map<String, Value>, id: &str) -> bool {
    cache(state)
        .get("likedIds")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().any(|value| value.as_str() == Some(id)))
        .unwrap_or(false)
}

/// Finds full metadata of a track in the module caches or in the player.
fn track_by_id(state: &Map<String, Value>, id: &str) -> Option<Value> {
    let cache = cache(state);
    let history_tracks = cache
        .get("history")
        .and_then(Value::as_array)
        .map(|entries| {
            Value::Array(
                entries
                    .iter()
                    .filter_map(|entry| entry.get("track").cloned())
                    .collect(),
            )
        });
    let arrays = [
        cache.get("likedTracks"),
        cache.get("tracks"),
        cache.get("wave").and_then(|wave| wave.get("tracks")),
        cache.get("album").and_then(|value| value.get("tracks")),
        cache.get("artist").and_then(|value| value.get("tracks")),
        cache.get("playlist").and_then(|value| value.get("tracks")),
        history_tracks.as_ref(),
    ];
    for array in arrays.into_iter().flatten() {
        if let Some(track) = array
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .find(|track| track.get("id").and_then(Value::as_str) == Some(id))
            })
            .cloned()
        {
            return Some(track);
        }
    }
    media("state", json!({}))
        .ok()
        .and_then(|snapshot| snapshot.get("track").cloned())
        .filter(|track| track.get("id").and_then(Value::as_str) == Some(id))
        .map(|track| track_from_media(&track))
}

fn track_from_media(track: &Value) -> Value {
    json!({
        "id": track.get("id").cloned().unwrap_or(Value::Null),
        "source": track.get("source").and_then(Value::as_str).unwrap_or("yandex"),
        "title": track.get("title").cloned().unwrap_or(Value::Null),
        "artists": track.get("artists").cloned().unwrap_or_else(|| json!([])),
        "artistIds": track.get("artistIds").cloned().unwrap_or_else(|| json!([])),
        "albumTitle": track.get("album").cloned().unwrap_or(Value::Null),
        "albumId": track.get("albumId").cloned().unwrap_or(Value::Null),
        "coverUrl": track.get("coverUrl").cloned().unwrap_or(Value::Null),
        "durationMs": track.get("durationMs").cloned().unwrap_or(Value::Null),
        "version": track.get("version").cloned().unwrap_or(Value::Null),
        "available": true,
        "preview": false,
    })
}

/* ------------------------------------------------------------------ *
 * Account
 * ------------------------------------------------------------------ */

fn refresh_status(request: &Request, state: &mut Map<String, Value>, force: bool) {
    let now = request.now;
    let checked = number_of(state, "status_checked_at");
    if !force && now > 0 && checked > 0 && now >= checked && now - checked < 30_000 {
        return;
    }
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
            if now > 0 {
                state.insert("status_checked_at".to_string(), json!(now));
            }
            if connected {
                if text_of(state, "view").is_empty() || text_of(state, "view") == "auth" {
                    set_view(state, "home");
                    load_liked(state);
                    load_playlists(state);
                }
                state.insert("auth".to_string(), Value::Null);
            } else {
                // Downloads and EWO HUB playlists stay available without an
                // account; only Yandex pages fall back to the auth panel.
                if !is_collection_view(text_of(state, "view")) && text_of(state, "view") != "search"
                {
                    set_view(state, "auth");
                }
                state.insert("auth".to_string(), Value::Null);
            }
        }
        Err(err) => {
            if !bool_of(state, "connected") && text_of(state, "view") != "search" {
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
                    refresh_status(&Request::default(), state, true);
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

fn clear_search_results(state: &mut Map<String, Value>) {
    let cache = cache_mut(state);
    for key in ["tracks", "artists", "albums", "searchPlaylists"] {
        cache.remove(key);
    }
}

fn run_search(state: &mut Map<String, Value>) {
    let query = text_of(state, "query").trim().to_string();
    if query.is_empty() {
        set_error(state, "enter a search query");
        return;
    }
    clear_search_results(state);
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
            cache.insert("searchPlaylists".to_string(), json!(playlists));
            set_view(state, "search");
        }
        Err(err) => set_error(state, err),
    }
}

/// Loads the liked identifiers and the first page of full metadata.
///
/// Identifiers are needed by the like buttons of the shared player; the page
/// contract is used for the collection itself, so the module never asks the
/// host for the whole library at once.
fn load_liked(state: &mut Map<String, Value>) {
    load_liked_ids(state);
    load_liked_first_page(state);
}

/// Requests the first page of the liked collection and replaces the cache.
fn load_liked_first_page(state: &mut Map<String, Value>) {
    match music("likedPage", json!({ "limit": LIKED_PAGE })) {
        Ok(data) => {
            let tracks = take(data.get("items"), LIKED_PAGE);
            let cursor = data.get("nextCursor").cloned().unwrap_or(Value::Null);
            let total = data
                .get("total")
                .and_then(Value::as_u64)
                .unwrap_or(tracks.len() as u64);
            let cache = cache_mut(state);
            cache.insert("likedTracks".to_string(), json!(tracks));
            state.insert("liked_cursor".to_string(), cursor);
            state.insert("liked_total".to_string(), json!(total));
        }
        Err(err) => set_error(state, err),
    }
}

/// Loads only the liked identifiers. Used before playback so the like button
/// of the shared player is correct even when the library page was never opened.
fn load_liked_ids(state: &mut Map<String, Value>) {
    match music("likedIds", json!({})) {
        Ok(data) => {
            let ids = take(data.get("ids"), 4000);
            let total = ids.len();
            cache_mut(state).insert("likedIds".to_string(), json!(ids));
            state.insert("liked_total".to_string(), json!(total));
        }
        Err(err) => set_error(state, err),
    }
}

/// Retries the light like load at most once every five minutes, so a failed
/// request does not block every interface rebuild.
fn liked_load_due(state: &Map<String, Value>, now: u64) -> bool {
    if now == 0 {
        return true;
    }
    let checked = number_of(state, "liked_checked_at");
    checked == 0 || now < checked || now - checked >= 300_000
}

/// Appends the next page of liked tracks to the collection view.
fn load_liked_more(state: &mut Map<String, Value>) {
    let Some(cursor) = state
        .get("liked_cursor")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        // The like state changed and invalidated the old snapshot; start a
        // fresh page session instead of resuming an order that no longer fits.
        load_liked(state);
        return;
    };
    match music(
        "likedPage",
        json!({ "cursor": cursor, "limit": LIKED_PAGE }),
    ) {
        Ok(data) => {
            let mut tracks: Vec<Value> = cache(state)
                .get("likedTracks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for track in take(data.get("items"), LIKED_PAGE) {
                if let Some(id) = track.get("id").and_then(Value::as_str) {
                    if tracks
                        .iter()
                        .any(|known| known.get("id").and_then(Value::as_str) == Some(id))
                    {
                        continue;
                    }
                }
                tracks.push(track);
            }
            cache_mut(state).insert("likedTracks".to_string(), json!(tracks));
            state.insert(
                "liked_cursor".to_string(),
                data.get("nextCursor").cloned().unwrap_or(Value::Null),
            );
            if let Some(total) = data.get("total").and_then(Value::as_u64) {
                state.insert("liked_total".to_string(), json!(total));
            }
        }
        Err(err) => {
            // An expired snapshot cannot be resumed. Drop the cursor and
            // rebuild the first page instead of leaving a dead "show more".
            state.remove("liked_cursor");
            load_liked_first_page(state);
            set_error(state, err);
        }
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
    // `likedIds` may already be present from the light load before playback,
    // so the full page is keyed on the hydrated tracks instead. A state saved
    // before pagination existed has tracks but no cursor: reload it once.
    if cache(state).get("likedTracks").is_none() || !state.contains_key("liked_cursor") {
        load_liked(state);
    }
    if cache(state).get("playlists").is_none() {
        load_playlists(state);
    }
}

fn open_album(state: &mut Map<String, Value>, id: &str) {
    match music("album", json!({ "id": id })) {
        Ok(data) => {
            push_back(state);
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
            push_back(state);
            cache_mut(state).insert("artist".to_string(), data);
            set_view(state, "artist");
        }
        Err(err) => set_error(state, err),
    }
}

fn open_playlist(state: &mut Map<String, Value>, uid: &str, kind: &str) {
    match music("playlist", json!({ "uid": uid, "kind": kind })) {
        Ok(data) => {
            push_back(state);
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
            let total = ids.len();
            cache_mut(state).insert("likedIds".to_string(), json!(ids));
            state.insert("liked_total".to_string(), json!(total));
            // The host snapshot no longer matches the account.
            state.remove("liked_cursor");
            if liked {
                // The "liked" view is a live list: a new like has to appear
                // immediately, not only after the next full refresh.
                if let Some(track) = track_by_id(state, id) {
                    let mut tracks: Vec<Value> = cache(state)
                        .get("likedTracks")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    tracks.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
                    tracks.insert(0, track);
                    cache_mut(state).insert("likedTracks".to_string(), json!(tracks));
                }
            } else {
                // The "liked" view drops a track as soon as it is unliked, so
                // the list on screen matches the account.
                if let Some(tracks) = cache_mut(state)
                    .get_mut("likedTracks")
                    .and_then(Value::as_array_mut)
                {
                    tracks.retain(|track| track.get("id").and_then(Value::as_str) != Some(id));
                }
            }
            // Keep the like button of the shared player in step with the
            // account without making the player talk to the music service.
            let _ = media("setLiked", json!({ "trackId": id, "liked": liked }));
        }
        Err(err) => set_error(state, err),
    }
}

/// Copies the like flag of the current player track into the module caches.
fn sync_liked_from_media(request: &Request, state: &mut Map<String, Value>) {
    let Some(snapshot) = media_state(request) else {
        return;
    };
    let Some(track) = snapshot.get("track").filter(|track| !track.is_null()) else {
        return;
    };
    if track_source(track) != "yandex" {
        return;
    }
    let Some(id) = track.get("id").and_then(Value::as_str) else {
        return;
    };
    let liked = track.get("liked").and_then(Value::as_bool).unwrap_or(false);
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
    let known = ids.iter().any(|item| item == id);
    if liked && !known {
        ids.insert(0, id.to_string());
        let total = ids.len();
        cache_mut(state).insert("likedIds".to_string(), json!(ids));
        state.insert("liked_total".to_string(), json!(total));
        state.remove("liked_cursor");
        let mut tracks: Vec<Value> = cache(state)
            .get("likedTracks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !tracks
            .iter()
            .any(|item| item.get("id").and_then(Value::as_str) == Some(id))
        {
            tracks.insert(0, track_from_media(track));
            cache_mut(state).insert("likedTracks".to_string(), json!(tracks));
        }
    } else if !liked && known {
        ids.retain(|item| item != id);
        let total = ids.len();
        cache_mut(state).insert("likedIds".to_string(), json!(ids));
        state.insert("liked_total".to_string(), json!(total));
        state.remove("liked_cursor");
        if let Some(tracks) = cache_mut(state)
            .get_mut("likedTracks")
            .and_then(Value::as_array_mut)
        {
            tracks.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
        }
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
    let queue: Vec<Value> = tracks
        .iter()
        .map(|track| media_track(track, track_liked(track, &|id| is_liked(state, id))))
        .collect();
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

/// Fetches a fresh batch of a radio station and starts it.
fn start_wave(request: &Request, state: &mut Map<String, Value>, station: Option<&str>) {
    if !request.can(AUDIO) {
        set_error(
            state,
            format!("permission '{AUDIO}' is required to play audio"),
        );
        return;
    }
    set_view(state, "wave");
    if bool_of(state, "mix_mode") && station.is_none() {
        mix_action(state, "mixStart", json!({}));
        return;
    }
    if station.is_some() {
        state.insert("mix_mode".into(), json!(false));
    }
    let station = station.unwrap_or(WAVE_STATION);
    let data = match music("wave", json!({ "station": station })) {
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
        .unwrap_or(station)
        .to_string();
    let batch = data.get("batchId").cloned().unwrap_or(Value::Null);

    push_wave_batch(state);
    cache_mut(state).insert(
        "wave".to_string(),
        json!({
            "station": station,
            "batchId": batch,
            "tracks": tracks,
            "startedAt": request.now,
        }),
    );
    cache_mut(state).insert("waveForward".to_string(), json!([]));
    state.insert("wave_station".to_string(), json!(station));
    set_view(state, "wave");
    start_session(state, &tracks, 0, Some(&station), batch.as_str());
}

/// Moves the current wave batch into the batch history.
fn push_wave_batch(state: &mut Map<String, Value>) {
    let Some(current) = cache(state).get("wave").cloned() else {
        return;
    };
    if current
        .get("tracks")
        .and_then(Value::as_array)
        .map(Vec::is_empty)
        .unwrap_or(true)
    {
        return;
    }
    let mut batches: Vec<Value> = cache(state)
        .get("waveBatches")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    batches.insert(0, current);
    batches.truncate(WAVE_BATCH_LIMIT);
    cache_mut(state).insert("waveBatches".to_string(), json!(batches));
}

/// Requests the next batch when the forward stack is empty.
fn wave_forward_batch(request: &Request, state: &mut Map<String, Value>) {
    let mut forward: Vec<Value> = cache(state)
        .get("waveForward")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(next) = forward.first().cloned() {
        forward.remove(0);
        cache_mut(state).insert("waveForward".to_string(), json!(forward));
        push_wave_batch(state);
        cache_mut(state).insert("wave".to_string(), next.clone());
        let station = next
            .get("station")
            .and_then(Value::as_str)
            .unwrap_or(WAVE_STATION)
            .to_string();
        let tracks = next
            .get("tracks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        state.insert("wave_station".to_string(), json!(station));
        set_view(state, "wave");
        if let Some(first) = tracks
            .first()
            .and_then(|track| track.get("id"))
            .and_then(Value::as_str)
        {
            play_track(request, state, Some("wave"), first);
        }
        return;
    }
    let station = text_of(state, "wave_station").to_string();
    let station = if station.is_empty() {
        WAVE_STATION.to_string()
    } else {
        station
    };
    start_wave(request, state, Some(&station));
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
    let snapshot = media_state(request);
    let track = snapshot
        .as_ref()
        .and_then(|value| value.get("track").cloned())
        .unwrap_or(Value::Null);
    if snapshot.as_ref().is_some_and(is_mix_snapshot) {
        let op = if kind == "like" { "like" } else { "feedback" };
        mix_action(state, op, json!({ "kind": kind }));
        return;
    }
    let Some(track_id) = track.get("id").and_then(Value::as_str).map(str::to_string) else {
        set_error(state, "start the wave first");
        return;
    };
    if kind == "dislike" {
        cache_mut(state).insert(
            "waveLastDislike".to_string(),
            json!({
                "id": track_id,
                "title": track.get("title").and_then(Value::as_str).unwrap_or_default(),
            }),
        );
    }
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
        sync_timed_lyrics(state, snapshot);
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

/// Restores the like changed by the last dislike. Station feedback is already
/// sent, but the visible account state can be corrected by the user.
fn undo_dislike(state: &mut Map<String, Value>) {
    let Some(item) = cache(state).get("waveLastDislike").cloned() else {
        return;
    };
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if id.is_empty() {
        return;
    }
    let _ = call_service("music", "like", json!({ "trackId": id, "liked": true }));
    let _ = call_service("media", "setLiked", json!({ "trackId": id, "liked": true }));
    toggle_like(state, &id, true);
    cache_mut(state).remove("waveLastDislike");
}

/// Adds an optional timed-lyrics node for the shell dock. Modules that do not
/// implement this node simply never send it; older shells ignore unknown types.
fn sync_timed_lyrics(state: &mut Map<String, Value>, snapshot: &Value) {
    let Some(track) = snapshot.get("track").filter(|value| !value.is_null()) else {
        return;
    };
    let id = track.get("id").and_then(Value::as_str).unwrap_or_default();
    if id.is_empty()
        || cache(state)
            .get("timedLyrics")
            .and_then(|value| value.get("trackId"))
            .and_then(Value::as_str)
            == Some(id)
    {
        return;
    }
    let args = json!({
        "trackId": id,
        "title": track.get("title").and_then(Value::as_str).unwrap_or_default(),
        "artist": track.get("artists").and_then(Value::as_array).map(|items| {
            items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
        }).unwrap_or_default(),
        "album": track.get("album").and_then(Value::as_str),
        "durationMs": track.get("durationMs").and_then(Value::as_i64),
    });
    let Ok(data) = call_service("music", "timedLyrics", args) else {
        return;
    };
    let Some(lines) = data.get("lines").and_then(Value::as_array) else {
        return;
    };
    if lines.is_empty() {
        return;
    }
    cache_mut(state).insert(
        "timedLyrics".to_string(),
        json!({
            "type": "timedLyrics",
            "trackId": id,
            "sync": true,
            "source": data.get("source").cloned().unwrap_or(Value::Null),
            "lines": lines,
        }),
    );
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
    if station == MIX_STATION {
        return;
    }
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
    push_wave_batch(state);
    cache_mut(state).insert(
        "wave".to_string(),
        json!({
            "station": station,
            "batchId": Value::Null,
            "tracks": queue,
            "startedAt": Value::Null,
        }),
    );
    cache_mut(state).insert("waveForward".to_string(), json!([]));
}

fn sync_wave_cache(request: &Request, state: &mut Map<String, Value>) {
    if let Some(snapshot) = media_state(request) {
        sync_wave_from_snapshot(state, &snapshot);
    }
}

fn sync_history(request: &Request, state: &mut Map<String, Value>) {
    if !request.can(AUDIO) {
        return;
    }
    // The host snapshots the owner's history for the page session, so a track
    // that starts while the view is open cannot shift or duplicate entries.
    if let Ok(data) = media("historyPage", json!({ "limit": HISTORY_PAGE })) {
        let entries = take(data.get("items"), HISTORY_PAGE);
        cache_mut(state).insert("history".to_string(), json!(entries));
    }
}

fn current_source(state: &Map<String, Value>) -> &'static str {
    match text_of(state, "view") {
        "liked" => "liked",
        "wave" => "wave",
        "history" => "history",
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
        "history" => json!(cache
            .get("history")
            .and_then(Value::as_array)
            .map(|entries| entries
                .iter()
                .filter_map(|entry| entry.get("track").cloned())
                .collect::<Vec<_>>())
            .unwrap_or_default()),
        "album" | "artist" | "playlist" => cache
            .get(source)
            .and_then(|value| value.get("tracks"))
            .cloned()
            .unwrap_or(Value::Null),
        _ => cache.get("tracks").cloned().unwrap_or(Value::Null),
    };
    node.as_array().cloned().unwrap_or_default()
}

fn media_track(track: &Value, liked: bool) -> Value {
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
    let artist_ids: Vec<String> = track
        .get("artistIds")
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
        "source": track.get("source").and_then(Value::as_str).unwrap_or("yandex"),
        "title": track.get("title").cloned().unwrap_or(Value::Null),
        "artists": artists,
        "artistIds": artist_ids,
        "album": track.get("albumTitle").or_else(|| track.get("album")).cloned().unwrap_or(Value::Null),
        "albumId": track.get("albumId").cloned().unwrap_or(Value::Null),
        "coverUrl": track.get("coverUrl").cloned().unwrap_or(Value::Null),
        "durationMs": track.get("durationMs").cloned().unwrap_or(Value::Null),
        "version": track.get("version").cloned().unwrap_or(Value::Null),
        "liked": liked,
        "available": track.get("available").and_then(Value::as_bool).unwrap_or(true),
    })
}

/* ------------------------------------------------------------------ *
 * Actions
 * ------------------------------------------------------------------ */

fn track_source(track: &Value) -> &str {
    track
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("yandex")
}

fn track_liked(track: &Value, yandex_liked: &dyn Fn(&str) -> bool) -> bool {
    track
        .get("liked")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            track_source(track) == "yandex"
                && track
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(yandex_liked)
        })
}

fn is_mix_snapshot(snapshot: &Value) -> bool {
    snapshot.get("station").and_then(Value::as_str) == Some(MIX_STATION)
}

fn mix_action(state: &mut Map<String, Value>, op: &str, args: Value) {
    match media(op, args) {
        Ok(snapshot) => {
            if let Some(err) = snapshot.get("error").and_then(Value::as_str) {
                set_error(state, err);
            }
        }
        Err(err) => set_error(state, err),
    }
}

fn start_mix_from_track(state: &mut Map<String, Value>, track: Value) {
    match media("trackWaveStart", json!({ "track": track })) {
        Ok(snapshot) => {
            if let Some(error) = snapshot.get("error").and_then(Value::as_str) {
                set_error(state, error);
            } else if is_mix_snapshot(&snapshot) {
                state.insert("back_stack".to_string(), json!([]));
                set_view(state, "wave");
            }
        }
        Err(error) => set_error(state, error),
    }
}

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

    let guest = !request.can(MUSIC) || !bool_of(state, "connected");
    if guest && action == "tab:search" {
        state.insert("back_stack".into(), json!([]));
        if !external_search_mode(text_of(state, "search_type")) {
            state.insert("search_type".into(), json!("hitmoz"));
            state.remove("last_query");
        }
        set_view(state, "search");
        return;
    }
    if let Some(kind) = action
        .strip_prefix("type:")
        .filter(|kind| external_search_mode(kind))
    {
        state.insert("search_type".into(), json!(kind));
        set_view(state, "search");
        return;
    }
    if action == "search"
        && (external_search_mode(text_of(state, "search_type"))
            || (guest && text_of(state, "view") == "search"))
    {
        if !external_search_mode(text_of(state, "search_type")) {
            state.insert("search_type".into(), json!("hitmoz"));
        }
        let query = text_of(state, "query").trim().to_owned();
        state.insert("last_query".into(), json!(query));
        set_view(state, "search");
        return;
    }

    if !request.can(MUSIC) {
        set_error(
            state,
            tr(
                request.locale(),
                "grant 'music:yandex' to use this module",
                "выдайте разрешение «music:yandex», чтобы пользоваться модулем",
            ),
        );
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
        refresh_status(request, state, true);
        if bool_of(state, "connected") {
            load_liked(state);
            load_playlists(state);
            if text_of(state, "view") == "history" {
                sync_history(request, state);
            }
        }
        return;
    }

    if !bool_of(state, "connected") {
        refresh_status(request, state, true);
        // Top-level tabs keep working without an account: the collection is
        // rendered by the shell and its downloads do not need Yandex.
        if !bool_of(state, "connected") && !action.starts_with("tab:") {
            return;
        }
    }

    if let Some(kind) = action.strip_prefix("type:") {
        state.insert("search_type".to_string(), json!(kind));
        state.insert("page".to_string(), json!(0));
        if !text_of(state, "query").trim().is_empty() {
            run_search(state);
        } else {
            clear_search_results(state);
            state.insert("searched".to_string(), json!(false));
            set_view(state, "search");
        }
        return;
    }

    // A search that carries its query comes from the shell: the lyrics dock
    // sends the title of a track it could not find.
    if let Some(query) = action.strip_prefix("search:") {
        let query = query.trim().to_string();
        state.insert("query".to_string(), json!(query));
        state.insert("page".to_string(), json!(0));
        // The shell search always means the account catalogue, even when the
        // previous query was sent to HitMoz.
        state.insert("search_type".to_string(), json!("all"));
        set_view(state, "search");
        run_search(state);
        return;
    }

    if action == "search" {
        state.insert("page".to_string(), json!(0));
        run_search(state);
        return;
    }
    if action == "page:next" || action == "page:prev" {
        if external_search_mode(text_of(state, "search_type")) {
            // The host renders one page of the external catalogue.
            return;
        }
        let page = number_of(state, "page");
        let next = if action == "page:next" {
            page + 1
        } else {
            page.saturating_sub(1)
        };
        state.insert("page".to_string(), json!(next));
        run_search(state);
        return;
    }
    if action == "tab:home" {
        state.insert("back_stack".to_string(), json!([]));
        set_view(state, "home");
        if bool_of(state, "connected") {
            ensure_library(state);
        }
        return;
    }
    if action == "tab:search" {
        state.insert("back_stack".to_string(), json!([]));
        set_view(state, "search");
        return;
    }
    if action == "tab:wave" {
        state.insert("back_stack".to_string(), json!([]));
        set_view(state, "wave");
        if bool_of(state, "connected") {
            sync_wave_cache(request, state);
        }
        return;
    }
    if action == "tab:library" {
        state.insert("back_stack".to_string(), json!([]));
        set_view(state, "library");
        if bool_of(state, "connected") {
            ensure_library(state);
        }
        return;
    }
    if action == "tab:liked" {
        state.insert("back_stack".to_string(), json!([]));
        set_view(state, "liked");
        if bool_of(state, "connected")
            && (cache(state).get("likedTracks").is_none() || !state.contains_key("liked_cursor"))
        {
            load_liked(state);
        }
        return;
    }
    if action == "liked:more" {
        load_liked_more(state);
        return;
    }
    if action == "tab:playlists" {
        state.insert("back_stack".to_string(), json!([]));
        set_view(state, "playlists");
        if bool_of(state, "connected") && cache(state).get("playlists").is_none() {
            load_playlists(state);
        }
        return;
    }
    if action == "tab:history" {
        state.insert("back_stack".to_string(), json!([]));
        set_view(state, "history");
        if bool_of(state, "connected") {
            sync_history(request, state);
        }
        return;
    }
    if action == "wave:mix" {
        let snapshot = media_state(request);
        let active = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.get("station"))
            .and_then(Value::as_str)
            .is_some();
        let enabled = if active {
            !snapshot.as_ref().is_some_and(is_mix_snapshot)
        } else {
            !bool_of(state, "mix_mode")
        };
        state.insert("mix_mode".into(), json!(enabled));
        if active {
            start_wave(request, state, None);
        }
        return;
    }
    if let Some(row) = action.strip_prefix("mix:row:") {
        if let Some((op, key)) = row.split_once(':') {
            let mut fields = key.splitn(3, ':');
            if let (Some(index), Some(source), Some(id)) =
                (fields.next(), fields.next(), fields.next())
            {
                if let Ok(index) = index.parse::<usize>() {
                    if op == "play" {
                        mix_action(
                            state,
                            "jump",
                            json!({ "index": index, "source": source, "trackId": id }),
                        );
                    } else if matches!(op, "like" | "unlike") {
                        mix_action(
                            state,
                            "likeTrack",
                            json!({ "source": source, "trackId": id, "liked": op == "like" }),
                        );
                    } else if matches!(op, "dislike" | "undoDislike") {
                        mix_action(
                            state,
                            "queueDislike",
                            json!({ "source": source, "trackId": id, "disliked": op == "dislike" }),
                        );
                    }
                }
            }
        }
        return;
    }
    if action == "wave:play" {
        start_wave(request, state, None);
        return;
    }
    if action == "wave:restart" {
        if media_state(request).is_some_and(|snapshot| {
            ["waveSeed", "waveArtist"]
                .iter()
                .any(|key| snapshot.get(key).is_some_and(|seed| !seed.is_null()))
        }) {
            mix_action(state, "trackWaveRestart", json!({}));
            return;
        }
        if bool_of(state, "mix_mode") {
            start_wave(request, state, None);
            return;
        }
        let station = text_of(state, "wave_station").to_string();
        let station = if station.is_empty() {
            WAVE_STATION.to_string()
        } else {
            station
        };
        start_wave(request, state, Some(&station));
        return;
    }
    if action == "wave:settings" {
        push_back(state);
        set_view(state, "wave-settings");
        return;
    }
    if let Some(station) = action.strip_prefix("wave:station:") {
        start_wave(request, state, Some(station));
        return;
    }
    if let Some(id) = action.strip_prefix("wave:track:") {
        if let Some(track) = track_by_id(state, id).filter(|track| track_source(track) == "yandex")
        {
            start_mix_from_track(state, media_track(&track, is_liked(state, id)));
        } else {
            set_error(state, "track_wave_empty");
        }
        return;
    }
    if action == "wave:current-track" {
        if let Some(track) = media_state(request)
            .and_then(|snapshot| snapshot.get("track").cloned())
            .filter(|track| {
                !track.is_null()
                    && matches!(
                        track_source(track),
                        "yandex" | "hitmoz" | "drivemusic" | "fkcensor" | "liberty"
                    )
            })
        {
            start_mix_from_track(state, track);
        }
        return;
    }
    if action == "wave:forward" {
        wave_forward_batch(request, state);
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
    if action == "wave:dislikeUndo" {
        if media_state(request).as_ref().is_some_and(is_mix_snapshot) {
            mix_action(state, "mixUndo", json!({}));
        } else {
            undo_dislike(state);
        }
        return;
    }
    if action == "back" {
        let back = pop_back(state);
        set_view(state, &back);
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
        if let Some(index) = rest
            .strip_prefix("history-index:")
            .and_then(|value| value.parse::<usize>().ok())
        {
            if request.can(AUDIO) {
                start_session(state, &source_tracks(state, "history"), index, None, None);
            }
            return;
        }
        match rest.split_once(':') {
            Some((source, id))
                if !id.is_empty()
                    && matches!(
                        source,
                        "tracks" | "liked" | "wave" | "history" | "album" | "artist" | "playlist"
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

/// Russian needs three plural forms, English needs two. Counts in shelves and
/// cards are the only place the module shows a number next to a noun.
fn plural<'a>(lang: &str, count: usize, en: [&'a str; 2], ru: [&'a str; 3]) -> &'a str {
    if lang != "ru" {
        return if count == 1 { en[0] } else { en[1] };
    }
    let hundreds = count % 100;
    let tens = count % 10;
    if (11..=14).contains(&hundreds) {
        ru[2]
    } else if tens == 1 {
        ru[0]
    } else if (2..=4).contains(&tens) {
        ru[1]
    } else {
        ru[2]
    }
}

/// The collection is rendered by the shell from the host library, so its
/// sections stay reachable without a Yandex account: local downloads and EWO
/// HUB playlists do not depend on the service.
fn is_collection_view(view: &str) -> bool {
    matches!(view, "library" | "liked" | "playlists")
}

fn external_search_mode(kind: &str) -> bool {
    matches!(kind, "hitmoz" | "uncensored")
}

fn external_search_panel(request: &Request, state: &Map<String, Value>) -> Value {
    json!({
        "type": "catalogSearch",
        "query": text_of(state, "last_query"),
        "uncensored": text_of(state, "search_type") == "uncensored",
        "allowAudio": request.can(AUDIO),
    })
}

fn build_ui(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let mut children: Vec<Value> = Vec::new();

    if !request.can(MUSIC) {
        children.push(header(request, state));
        if text_of(state, "view") == "search" {
            children.push(search_panel(request, state));
            children.push(external_search_panel(request, state));
            return vertical(children);
        }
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
    if let Some(node) = state.get("timedLyrics").cloned() {
        children.push(node);
    }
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
        let message = match message {
            "track_wave_empty" => tr(
                lang,
                "No playable tracks similar to this one were found. Try another track.",
                "Не нашлось похожих треков, которые можно воспроизвести. Попробуй другой трек.",
            ),
            "mix_empty" => tr(
                lang,
                "EWO MIX couldn’t find more playable tracks right now. Try again later.",
                "EWO MIX пока не нашёл больше доступных треков. Попробуй чуть позже.",
            ),
            "original_version_unavailable" => tr(
                lang,
                "No matching recording could be played from an external catalogue.",
                "Не удалось воспроизвести совпадающую запись из внешних каталогов.",
            ),
            _ => message,
        };
        children.push(json!({ "type": "text", "tone": "err", "size": "sm", "value": message }));
    }
    if let Some(warning) = state.get("warning").and_then(Value::as_str) {
        children.push(json!({ "type": "text", "tone": "warn", "size": "sm", "value": warning }));
    }

    let view = text_of(state, "view");
    if (!bool_of(state, "connected") || view == "auth")
        && !is_collection_view(view)
        && view != "search"
    {
        children.push(auth_panel(request, state));
        return vertical(children);
    }

    match text_of(state, "view") {
        "home" => children.push(home_panel(request, state)),
        "wave" => children.push(wave_panel(request, state)),
        "wave-settings" => children.push(wave_settings_panel(request, state)),
        // The collection lives in the shell: it merges the local library,
        // the account likes and EWO HUB playlists. The module only asks for
        // the host-rendered block and chooses its opening section.
        "library" => children.push(json!({ "type": "collection", "section": "all" })),
        "liked" => children.push(json!({ "type": "collection", "section": "liked" })),
        "playlists" => children.push(json!({ "type": "collection", "section": "playlists" })),
        "history" => children.push(history_panel(request, state)),
        "album" => children.push(detail_panel(request, state, "album")),
        "artist" => children.push(detail_panel(request, state, "artist")),
        "playlist" => children.push(detail_panel(request, state, "playlist")),
        _ => {
            children.push(search_panel(request, state));
            if external_search_mode(text_of(state, "search_type")) || !bool_of(state, "connected") {
                children.push(external_search_panel(request, state));
            } else {
                children.push(results_panel(request, state));
            }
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
    let connected = request.can(MUSIC) && bool_of(state, "connected");

    // A detail page belongs to the section it was opened from. The bottom of
    // the back stack is that section, so the tab stays lit while the user is
    // looking at an album or an artist and the way back is always visible.
    let root = state
        .get("back_stack")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(Value::as_str)
        .unwrap_or(view);
    let root = if root.is_empty() { "search" } else { root };
    let in_section = |names: &[&str]| names.contains(&root);

    let tabs = json!({
        "type": "tabs",
        "grow": true,
        "items": [
            tab_item(tr(lang, "Home", "Главная"), "tab:home", in_section(&["home"])),
            tab_item(tr(lang, "Search", "Поиск"), "tab:search", in_section(&["search"])),
            tab_item(tr(lang, "My Wave", "Моя волна"), "tab:wave", in_section(&["wave", "wave-settings"])),
            tab_item(tr(lang, "Collection", "Коллекция"), "tab:library", in_section(&["library", "liked", "playlists"])),
        ],
    });

    // The tabs and the block of the account share one header row: the account
    // no longer takes a line of its own under the tabs.
    let mut children = vec![tabs];
    if connected {
        children.push(json!({
            "type": "stack",
            "dir": "horizontal",
            "gap": 8,
            "children": [
                json!({
                    "type": "text",
                    "size": "sm",
                    "tone": "muted",
                    "icon": "account",
                    "value": login,
                }),
                json!({ "type": "actions", "label": tr(lang, "Music options", "Действия с музыкой"), "items": [
                    tab_item(tr(lang, "Listening history", "История прослушиваний"), "tab:history", false),
                    tab_item(tr(lang, "Refresh account data", "Обновить данные аккаунта"), "refresh", false),
                    tab_item(tr(lang, "Disconnect account", "Отключить аккаунт"), "auth:logout", false),
                ]}),
            ],
        }));
    } else if is_collection_view(&view) {
        // The shell owns the local collection, so a disconnected account can
        // still open downloads and playlists; one button leads to the login.
        children.push(json!({
            "type": "stack",
            "dir": "horizontal",
            "gap": 8,
            "children": [
                json!({ "type": "badge", "value": tr(lang, "local library", "локальная библиотека"), "tone": "muted" }),
                button(
                    "auth:start",
                    "auth:start",
                    tr(lang, "connect account", "подключить аккаунт"),
                    "default",
                ),
            ],
        }));
    }

    json!({
        "type": "stack",
        "dir": "horizontal",
        "gap": 12,
        "children": children,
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
        vec![button(
            "wave:play",
            "wave:play",
            tr(lang, "start the wave", "включить волну"),
            "accent",
        )],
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
            Some(&format!(
                "{} {}",
                liked.len(),
                plural(
                    lang,
                    liked.len(),
                    ["track", "tracks"],
                    ["трек", "трека", "треков"]
                )
            )),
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
            tr(lang, "Yandex Music playlists", "плейлисты Яндекс Музыки"),
            Some(&format!(
                "{} {}",
                playlists.len(),
                plural(
                    lang,
                    playlists.len(),
                    ["playlist", "playlists"],
                    ["плейлист", "плейлиста", "плейлистов"]
                )
            )),
            None,
            "",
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
    let snapshot = media_state(request);
    let mix_active = snapshot.as_ref().is_some_and(is_mix_snapshot);
    let wave_seed = snapshot
        .as_ref()
        .and_then(|value| value.get("waveSeed"))
        .and_then(|seed| seed.get("title"))
        .and_then(Value::as_str);
    let wave_artist = snapshot
        .as_ref()
        .and_then(|value| value.get("waveArtist"))
        .and_then(|artist| artist.get("name"))
        .and_then(Value::as_str);
    let mix_mode = bool_of(state, "mix_mode");
    let wave = cache(state)
        .get("wave")
        .and_then(|value| value.get("tracks"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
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
    let liked = track
        .as_ref()
        .is_some_and(|track| track_liked(track, &|id| is_liked(state, id)));

    // The toggle keeps the quiet shape in both states: the pressed state draws
    // the accent border, so the filled button on the screen is always the one
    // the user came for — listening.
    let mut mix_button = button("wave:mix", "wave:mix", "EWO MIX", "default");
    mix_button["pressed"] = json!(if wave_active { mix_active } else { mix_mode });
    let mut actions = vec![mix_button];
    if wave_active {
        // The hero carries the three actions of listening: play, like and
        // dislike. Restarting the station, the next batch and the settings are
        // rare, so they live in the `⋯` menu instead of a row of glyphs.
        actions.push(icon_button(
            "wave:toggle",
            "wave:toggle",
            if playing { "pause" } else { "play" },
            if playing {
                tr(lang, "pause", "пауза")
            } else {
                tr(lang, "play", "играть")
            },
            "accent",
        ));
        // The heart is a toggle, not a second primary: the pressed state draws
        // the accent, and only play/pause stays filled.
        let mut like = icon_button(
            "wave:like",
            "wave:like",
            "like",
            if liked {
                tr(lang, "unlike", "убрать лайк")
            } else {
                tr(lang, "like", "нравится")
            },
            "default",
        );
        like["pressed"] = json!(liked);
        actions.push(like);
        actions.push(icon_button(
            "wave:dislike",
            "wave:dislike",
            "dislike",
            tr(lang, "dislike", "не нравится"),
            "danger",
        ));
        let rejected = if mix_active {
            snapshot
                .as_ref()
                .and_then(|value| value.get("lastDislike"))
                .filter(|item| !item.is_null())
        } else {
            cache(state).get("waveLastDislike")
        };
        if let Some(item) = rejected {
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default();
            actions.push(icon_button(
                "wave:dislikeUndo",
                "wave:dislikeUndo",
                "undo",
                &format!(
                    "{}: {}",
                    tr(lang, "undo dislike", "отменить дизлайк"),
                    title
                ),
                "default",
            ));
        }
        let mut more = vec![tab_item(
            tr(lang, "Restart the wave", "Заново включить волну"),
            "wave:restart",
            false,
        )];
        if !mix_active && !mix_mode && has_wave_forward(state) {
            more.push(tab_item(
                tr(lang, "Next batch", "Следующая партия"),
                "wave:forward",
                false,
            ));
        }
        if !mix_active && !mix_mode {
            more.push(tab_item(
                tr(lang, "Wave settings", "Настройки волны"),
                "wave:settings",
                false,
            ));
        }
        actions.push(json!({
            "type": "actions",
            "label": tr(lang, "Wave options", "Действия с волной"),
            "items": more,
        }));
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
        if !mix_mode {
            actions.push(icon_button(
                "wave:settings",
                "wave:settings",
                "settings",
                tr(lang, "settings", "настройки"),
                "default",
            ));
        }
    }

    let mut children = if wave_active {
        let title = hero_track
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(tr(lang, "My Wave", "Моя волна"));
        let subtitle = join_artists(&hero_track);
        let cover = hero_track.get("coverUrl").and_then(Value::as_str);
        vec![hero(
            if mix_active {
                "EWO MIX"
            } else {
                tr(lang, "live radio · My Wave", "живое радио · Моя волна")
            },
            title,
            &subtitle,
            tr(
                lang,
                "The queue refills as you listen.",
                "Очередь пополняется во время прослушивания.",
            ),
            cover,
            Some(tr(lang, "wave", "волна")),
            actions,
        )]
    } else {
        vec![wave_hero(lang, actions)]
    };

    if let Some(title) = wave_seed {
        children.push(section_title(&format!(
            "{}: {title}",
            tr(lang, "Wave from track", "Волна по треку")
        )));
    } else if let Some(name) = wave_artist {
        children.push(section_title(&format!(
            "{}: {name}",
            tr(lang, "Artist wave", "Волна по исполнителю")
        )));
    } else if mix_mode {
        children.push(section_title(tr(
            lang,
            "EWO MIX adds HitMoz and DriveMusic and learns from your listening.",
            "EWO MIX добавляет HitMoz и DriveMusic и учится на ваших прослушиваниях.",
        )));
    }
    if let Some(snapshot) = snapshot
        .as_ref()
        .filter(|snapshot| is_mix_snapshot(snapshot))
    {
        let current = snapshot
            .get("index")
            .and_then(Value::as_u64)
            .unwrap_or_default() as usize;
        let offset = snapshot
            .get("queueOffset")
            .and_then(Value::as_u64)
            .unwrap_or_default() as usize;
        let rows = snapshot
            .get("queue")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, track)| {
                let index = offset + index;
                let id = track.get("id").and_then(Value::as_str).unwrap_or_default();
                let mut row = track_row(track, &|_| false, None, "mix", "wave", index);
                let key = format!("{index}:{}:{id}", track_source(track));
                let op = if track_liked(track, &|_| false) {
                    "unlike"
                } else {
                    "like"
                };
                row["active"] = json!(index == current);
                row["playAction"] = json!(format!("mix:row:play:{key}"));
                row["likeAction"] = json!(format!("mix:row:{op}:{key}"));
                let disliked = snapshot
                    .get("dislikedTracks")
                    .and_then(Value::as_array)
                    .is_some_and(|keys| {
                        keys.iter().any(|key| {
                            key.get("source").and_then(Value::as_str) == Some(track_source(track))
                                && key.get("trackId").and_then(Value::as_str) == Some(id)
                        })
                    });
                row["disliked"] = json!(disliked);
                row["dislikeAction"] = json!(format!(
                    "mix:row:{}:{key}",
                    if disliked { "undoDislike" } else { "dislike" }
                ));
                row["waveTrack"] = media_track(track, false);
                row
            })
            .collect();
        children.push(panel(
            tr(lang, "wave queue", "очередь волны"),
            None,
            vec![track_block_rows(rows)],
        ));
    } else if !mix_mode && !wave.is_empty() {
        children.push(panel(
            if wave_active {
                tr(lang, "current batch", "текущая партия")
            } else {
                tr(lang, "last batch", "прошлая партия")
            },
            None,
            vec![track_block(
                &wave,
                &|track_id| is_liked(state, track_id),
                active_id,
                "wave",
                "wave",
            )],
        ));
    }

    vertical(children)
}

fn has_wave_forward(state: &Map<String, Value>) -> bool {
    cache(state)
        .get("waveForward")
        .and_then(Value::as_array)
        .map(|items| !items.is_empty())
        .unwrap_or(false)
}

/// Station settings: genre stations and a station built from the current track.
fn wave_settings_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let current = text_of(state, "wave_station");
    let mut children = vec![hero(
        tr(lang, "personal radio", "персональное радио"),
        tr(lang, "Wave settings", "Настройки волны"),
        tr(
            lang,
            "pick a genre or start a station from a track",
            "выберите жанр или запустите станцию от трека",
        ),
        tr(lang,
            "A genre station is a normal rotor station: skips, likes and dislikes train it the same way as My Wave. A track station keeps the mood of that track and moves outwards from it.",
            "Жанровая станция — обычная станция ротора: пропуски, лайки и дизлайки обучают её так же, как «Мою волну». Станция от трека держит настроение трека и постепенно расширяет его."),
        None,
        None,
        vec![
            button(
                "back",
                "back",
                tr(lang, "l< back to the wave", "l< назад к волне"),
                "default",
            ),
            button(
                "wave:restart",
                "wave:restart",
                tr(lang, "restart my wave", "перезапустить мою волну"),
                "accent",
            ),
        ],
    )];

    if let Some(snapshot) = media_state(request) {
        let track = snapshot.get("track").filter(|value| !value.is_null());
        if let Some(track) = track.filter(|track| {
            matches!(
                track_source(track),
                "yandex" | "hitmoz" | "drivemusic" | "fkcensor" | "liberty"
            )
        }) {
            let title = track.get("title").and_then(Value::as_str).unwrap_or(tr(
                lang,
                "current track",
                "текущий трек",
            ));
            let artists = track
                .get("artists")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            children.push(panel(
                tr(lang, "from a track", "от трека"),
                None,
                vec![
                    json!({
                        "type": "text",
                        "size": "sm",
                        "value": format!("{title} — {artists}"),
                    }),
                    button(
                        "wave:from-track",
                        "wave:current-track",
                        tr(
                            lang,
                            "start a station from this track",
                            "запустить станцию от этого трека",
                        ),
                        "accent",
                    ),
                ],
            ));
        }
    }

    let genres: Vec<Value> = GENRES
        .iter()
        .map(|(station, en, ru)| {
            button(
                &format!("wave:genre:{station}"),
                &format!("wave:station:{station}"),
                tr(lang, en, ru),
                if current == *station {
                    "accent"
                } else {
                    "default"
                },
            )
        })
        .collect();
    children.push(section_title(tr(
        lang,
        "genre stations",
        "станции по жанрам",
    )));
    children.push(json!({ "type": "grid", "columns": 3, "children": genres }));
    children.push(json!({
        "type": "text",
        "size": "sm",
        "tone": "muted",
        "value": tr(lang,
            "The station id is shown in the player as a wave badge. Switching a station replaces the current queue; the listening history is kept.",
            "Идентификатор станции виден в плеере как значок волны. Смена станции заменяет очередь, история прослушиваний сохраняется."),
    }));

    vertical(children)
}

/// Listening history kept by the shared player, newest first.
fn history_panel(request: &Request, state: &Map<String, Value>) -> Value {
    let lang = request.locale();
    let entries = cache(state)
        .get("history")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if entries.is_empty() {
        return vertical(vec![
            hero(
                tr(lang, "listening history", "история прослушиваний"),
                tr(lang, "Nothing played yet", "Пока ничего не играло"),
                tr(
                    lang,
                    "the shared player writes every started track here",
                    "общий плеер записывает сюда каждый запущенный трек",
                ),
                "",
                None,
                None,
                vec![button(
                    "wave:play",
                    "wave:play",
                    tr(lang, "start the wave", "включить волну"),
                    "accent",
                )],
            ),
            json!({
                "type": "text",
                "size": "sm",
                "tone": "muted",
                "value": tr(lang,
                    "History is kept by the hub, not by the module, so it survives a module restart and stays available after a crash.",
                    "Историю хранит хаб, а не модуль: она переживает перезапуск модуля и остаётся доступной после сбоя."),
            }),
        ]);
    }

    let now = now_playing(request);
    let liked = |id: &str| is_liked(state, id);
    let mut children = vec![hero(
        tr(lang, "listening history", "история прослушиваний"),
        tr(lang, "Recently played", "Недавно играли"),
        &format!("{} {}", entries.len(), tr(lang, "entries", "записей")),
        tr(
            lang,
            "Newest first. The time is shown in the local time of this computer.",
            "Сначала новые. Время показано по часовому поясу этого компьютера.",
        ),
        None,
        None,
        vec![
            button(
                "history:play",
                "play:history-index:0",
                tr(lang, "play the last track", "играть последний трек"),
                "accent",
            ),
            button(
                "tab:wave",
                "tab:wave",
                tr(lang, "open the wave", "открыть волну"),
                "default",
            ),
        ],
    )];

    let rows: Vec<Value> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let track = entry.get("track")?;
            let mut row = track_row(track, &liked, now.as_deref(), "history", "history", index);
            if let Some(object) = row.as_object_mut() {
                object.insert(
                    "playAction".to_string(),
                    json!(format!("play:history-index:{index}")),
                );
                if let Some(played_at) = entry.get("playedAt").and_then(Value::as_i64) {
                    object.insert("playedAt".to_string(), json!(played_at));
                }
                if let Some(station) = entry.get("station").and_then(Value::as_str) {
                    let label = match station {
                        MIX_STATION => "EWO MIX",
                        WAVE_STATION => tr(lang, "My Wave", "Моя волна"),
                        _ => station,
                    };
                    object.insert("station".to_string(), json!(label));
                }
            }
            Some(row)
        })
        .collect();
    children.push(panel(
        tr(lang, "tracks", "треки"),
        None,
        vec![track_block_rows(rows)],
    ));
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
    let count = count.max(0) as usize;
    json!({
        "type": "card",
        "id": format!("playlist:card:{uid}:{kind}"),
        "cover": playlist.get("coverUrl").cloned().unwrap_or(Value::Null),
        "title": playlist.get("title").cloned().unwrap_or(Value::Null),
        "subtitle": format!(
            "{count} {}",
            plural(
                lang,
                count,
                ["track", "tracks"],
                ["трек", "трека", "треков"]
            )
        ),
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
    let connected = request.can(MUSIC) && bool_of(state, "connected");
    let kind = if kind == "uncensored" || (!connected && !external_search_mode(kind)) {
        "hitmoz"
    } else if kind.is_empty() {
        "all"
    } else {
        kind
    };

    let mut children: Vec<Value> = Vec::new();
    children.push(json!({
        "type": "input",
        "id": "query",
        "placeholder": tr(lang, "track, artist, album or playlist", "трек, исполнитель, альбом или плейлист"),
        "value": query,
        "enterAction": "search",
        "submitLabel": tr(lang, "Find", "Найти"),
    }));

    let types = [
        ("all", tr(lang, "all", "всё")),
        ("track", tr(lang, "tracks", "треки")),
        ("artist", tr(lang, "artists", "исполнители")),
        ("album", tr(lang, "albums", "альбомы")),
        ("playlist", tr(lang, "playlists", "плейлисты")),
        (
            "hitmoz",
            if connected {
                tr(lang, "Other catalogues", "Другие каталоги")
            } else {
                tr(lang, "Standard search", "Обычный поиск")
            },
        ),
    ];
    let items: Vec<Value> = types
        .iter()
        .filter(|(value, _)| connected || external_search_mode(value))
        .map(|(value, label)| tab_item(label, &format!("type:{value}"), kind == *value))
        .collect();
    children.push(json!({ "type": "tabs", "chips": true, "items": items }));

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
        .get("searchPlaylists")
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

fn track_block_rows(rows: Vec<Value>) -> Value {
    vertical(rows)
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
    let catalog = track_source(track);
    let is_liked = track_liked(track, liked);
    let is_now = catalog == "yandex" && now == Some(id);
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
    let mut action_track = media_track(track, is_liked);
    action_track["genres"] = track.get("genres").cloned().unwrap_or_else(|| json!([]));
    action_track["version"] = track.get("version").cloned().unwrap_or(Value::Null);

    json!({
        "type": "track",
        "track": action_track,
        "id": format!("{prefix}:track:{index}"),
        "index": index + 1,
        "cover": track.get("coverUrl").cloned().unwrap_or(Value::Null),
        "title": title,
        "subtitle": join_artists(track),
        "source": catalog,
        "duration": clock(duration),
        "active": is_now,
        "liked": is_liked,
        "preview": preview,
        "unavailable": !available,
        "playAction": format!("play:{source}:{id}"),
        "likeAction": (catalog == "yandex").then(|| format!("like:{id}:{}", if is_liked { 0 } else { 1 })),
        "waveAction": (catalog == "yandex").then(|| format!("wave:track:{id}")),
        "waveTrack": matches!(catalog, "hitmoz" | "drivemusic" | "fkcensor" | "liberty").then(|| media_track(track, false)),
        "dislikeAction": (prefix == "wave" && is_now).then_some("wave:dislike"),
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

/// A button that shows an icon instead of a label.
///
/// The label stays the tooltip and the accessible name of the button, so the
/// action is readable even when the glyph of the theme is unknown.
fn icon_button(id: &str, action: &str, icon: &str, label: &str, variant: &str) -> Value {
    json!({
        "type": "button",
        "id": id,
        "action": action,
        "icon": icon,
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
