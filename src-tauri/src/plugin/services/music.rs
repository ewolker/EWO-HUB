//! Yandex Music host service.
//!
//! The catalog endpoints are reverse engineered from the official clients and
//! are not documented by Yandex. They are isolated in this service so a module
//! never sees the network or the account token, and so a future API change can
//! be fixed in one place.
//!
//! Authentication uses the OAuth device flow. The default client id and secret
//! below are the public credentials shipped inside the official Android client,
//! not user secrets. An operator can replace them with the
//! `EWO_YANDEX_CLIENT_ID` / `EWO_YANDEX_CLIENT_SECRET` environment variables.
//! The resulting user token is encrypted with Windows DPAPI and written to the
//! application data directory; it is never logged.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use md5::{Digest, Md5};
use reqwest::blocking::{Client, Response};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;

use crate::core::error::AppResult;
use crate::plugin::services::secure_store;

const API_BASE: &str = "https://api.music.yandex.net";
const OAUTH_BASE: &str = "https://oauth.yandex.ru";
const CLIENT_ID: &str = "23cabbbdc6cd418abb4b39c32c41195d";
const CLIENT_SECRET: &str = "53bc75238f0c4d08a118e51fe9203300";
const MUSIC_CLIENT: &str = "YandexMusicDesktopAppWindows/5.95.0";
/// Name the official clients send as the source of a radio session.
const WAVE_CLIENT: &str = "YandexMusicDesktopAppWindows";
const SIGN_SALT: &str = "XGRlBW9FXlekgbPrRHuSiA";
/// HMAC key of the Android client for the signed lyrics endpoint.
const LYRICS_SIGN_KEY: &str = "p93jhgh689SBReK6ghtw62";
/// The lyrics signature is bound to the client that owns the key above.
const LYRICS_CLIENT: &str = "YandexMusicAndroid/24023621";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Personal radio station of the account ("Моя волна").
const WAVE_STATION: &str = "user:onyourwave";
const MAX_WAVE_TRACKS: usize = 20;

/// OAuth client id, overridable by the environment for local builds.
fn client_id() -> String {
    std::env::var("EWO_YANDEX_CLIENT_ID").unwrap_or_else(|_| CLIENT_ID.to_string())
}

/// OAuth client secret, overridable by the environment for local builds.
fn client_secret() -> String {
    std::env::var("EWO_YANDEX_CLIENT_SECRET").unwrap_or_else(|_| CLIENT_SECRET.to_string())
}

/// Error returned to the module as `{ ok: false, code, error }`.
#[derive(Debug, Clone)]
pub struct ServiceError {
    pub code: &'static str,
    pub message: String,
}

impl ServiceError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn auth(message: impl Into<String>) -> Self {
        Self::new("auth", message)
    }

    fn network(message: impl Into<String>) -> Self {
        Self::new("network", message)
    }

    fn api(message: impl Into<String>) -> Self {
        Self::new("api", message)
    }

    fn unsupported(message: impl Into<String>) -> Self {
        Self::new("unsupported", message)
    }

    pub fn to_value(&self) -> Value {
        json!({ "code": self.code, "error": self.message })
    }
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TokenSet {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: i64,
}

#[derive(Debug, Clone)]
struct PendingAuth {
    device_code: String,
    user_code: String,
    verification_url: String,
    expires_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicTrack {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub artists: Vec<String>,
    /// Identifiers of the artists, used to open an artist page from the player.
    pub artist_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    pub available: bool,
    pub preview: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicAlbum {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    pub artists: Vec<String>,
    pub track_count: i64,
    pub tracks: Vec<MusicTrack>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicArtist {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub genres: Vec<String>,
    pub tracks_count: i64,
    pub albums_count: i64,
    pub likes_count: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicPlaylist {
    pub id: String,
    pub uid: String,
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    pub track_count: i64,
    pub tracks: Vec<MusicTrack>,
}

/// Yandex Music client owned by the plugin host.
pub struct MusicService {
    client: Client,
    token_path: PathBuf,
    pending: Mutex<Option<PendingAuth>>,
}

impl MusicService {
    pub fn new(token_path: PathBuf) -> AppResult<Self> {
        let client = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent("EWO-HUB/0.1 (Yandex Music module)")
            .build()
            .map_err(|err| crate::core::error::AppError::Config(format!("http client: {err}")))?;
        Ok(Self {
            client,
            token_path,
            pending: Mutex::new(None),
        })
    }

    /// Executes one operation requested by a module.
    pub fn handle(&self, op: &str, args: &Value) -> Result<Value, ServiceError> {
        match op {
            "status" => self.status(),
            "authStart" => self.auth_start(),
            "authPoll" => self.auth_poll(),
            "logout" => self.logout_op(),
            "search" => self.search(args),
            "album" => self.album(args),
            "artist" => self.artist(args),
            "liked" => self.liked(),
            "likedIds" => self.liked_ids().map(|ids| json!({ "ids": ids })),
            "tracks" => self.tracks_op(args),
            "playlists" => self.playlists(),
            "playlist" => self.playlist(args),
            "like" => self.like(args),
            "lyrics" => self.lyrics(args),
            "wave" => self.wave(args),
            "waveFeedback" => self.wave_feedback_op(args),
            other => Err(ServiceError::unsupported(format!(
                "unknown Yandex Music operation '{other}'"
            ))),
        }
    }

    /// Clears the stored token. Called when the module is uninstalled.
    pub fn logout(&self) {
        self.clear_tokens();
        if let Ok(mut pending) = self.pending.lock() {
            *pending = None;
        }
    }

    fn now(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
    }

    fn load_tokens(&self) -> Option<TokenSet> {
        let raw = secure_store::read(&self.token_path)?;
        serde_json::from_slice::<TokenSet>(&raw).ok()
    }

    fn save_tokens(&self, tokens: &TokenSet) -> Result<(), ServiceError> {
        let raw = serde_json::to_vec(tokens)
            .map_err(|err| ServiceError::api(format!("cannot serialize token: {err}")))?;
        secure_store::write(&self.token_path, &raw).map_err(|err| {
            ServiceError::new("storage", format!("secure storage is unavailable: {err}"))
        })
    }

    fn clear_tokens(&self) {
        secure_store::remove(&self.token_path);
    }

    fn refresh(&self, tokens: &TokenSet) -> Result<Option<TokenSet>, ServiceError> {
        let Some(refresh) = tokens.refresh_token.as_deref() else {
            return Ok(None);
        };
        let response = self
            .client
            .post(format!("{OAUTH_BASE}/token"))
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh),
                ("client_id", client_id().as_str()),
                ("client_secret", client_secret().as_str()),
            ])
            .send()
            .map_err(|err| ServiceError::network(format!("cannot refresh the token: {err}")))?;
        let body: Value = response
            .json()
            .map_err(|err| ServiceError::api(format!("invalid OAuth response: {err}")))?;
        let Some(access) = body.get("access_token").and_then(Value::as_str) else {
            return Ok(None);
        };
        let next = TokenSet {
            access_token: access.to_string(),
            refresh_token: body
                .get("refresh_token")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| Some(refresh.to_string())),
            expires_at: self.now()
                + body
                    .get("expires_in")
                    .and_then(Value::as_i64)
                    .unwrap_or(3600),
        };
        self.save_tokens(&next)?;
        Ok(Some(next))
    }

    fn access_token(&self, required: bool) -> Result<Option<String>, ServiceError> {
        let Some(tokens) = self.load_tokens() else {
            return if required {
                Err(ServiceError::auth(
                    "connect your Yandex Music account first",
                ))
            } else {
                Ok(None)
            };
        };
        if tokens.expires_at > self.now() + 60 {
            return Ok(Some(tokens.access_token));
        }
        match self.refresh(&tokens) {
            Ok(Some(next)) => Ok(Some(next.access_token)),
            Ok(None) => {
                self.clear_tokens();
                if required {
                    Err(ServiceError::auth("the Yandex Music session has expired"))
                } else {
                    Ok(None)
                }
            }
            Err(err) => {
                if required {
                    Err(err)
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn send_get(
        &self,
        path: &str,
        params: &[(&str, String)],
        token: Option<&str>,
    ) -> Result<Response, ServiceError> {
        let mut request = self
            .client
            .get(format!("{API_BASE}{path}"))
            .header("X-Yandex-Music-Client", MUSIC_CLIENT)
            .header("Accept-Language", "ru");
        if let Some(token) = token {
            request = request.header("Authorization", format!("OAuth {token}"));
        }
        if !params.is_empty() {
            request = request.query(params);
        }
        request
            .send()
            .map_err(|err| ServiceError::network(format!("cannot reach Yandex Music: {err}")))
    }

    fn send_post_form(
        &self,
        path: &str,
        params: &[(&str, String)],
        token: &str,
    ) -> Result<Response, ServiceError> {
        self.client
            .post(format!("{API_BASE}{path}"))
            .header("X-Yandex-Music-Client", MUSIC_CLIENT)
            .header("Accept-Language", "ru")
            .header("Authorization", format!("OAuth {token}"))
            .form(params)
            .send()
            .map_err(|err| ServiceError::network(format!("cannot reach Yandex Music: {err}")))
    }

    /// Sends a JSON body and ignores the (usually empty) success payload.
    ///
    /// Rotor feedback answers with an empty 200, so parsing it as JSON would
    /// report a failure for a request that actually worked.
    fn post_json(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: &Value,
    ) -> Result<(), ServiceError> {
        let token = self
            .access_token(true)?
            .ok_or_else(|| ServiceError::auth("connect your Yandex Music account first"))?;
        let response = self
            .client
            .post(format!("{API_BASE}{path}"))
            .header("X-Yandex-Music-Client", MUSIC_CLIENT)
            .header("Accept-Language", "ru")
            .header("Authorization", format!("OAuth {token}"))
            .query(query)
            .json(body)
            .send()
            .map_err(|err| ServiceError::network(format!("cannot reach Yandex Music: {err}")))?;
        if response.status() == StatusCode::UNAUTHORIZED {
            return Err(ServiceError::auth("the Yandex Music token is not valid"));
        }
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(ServiceError::new(
                "rate_limit",
                "Yandex Music is rate limiting requests, try again later",
            ));
        }
        if !response.status().is_success() {
            return Err(ServiceError::api(format!(
                "Yandex Music returned HTTP {}",
                response.status().as_u16()
            )));
        }
        Ok(())
    }

    fn api_get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, ServiceError> {
        let token = self.access_token(false)?;
        let mut response = self.send_get(path, params, token.as_deref())?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let refreshed = self.force_refresh()?;
            if let Some(token) = refreshed {
                response = self.send_get(path, params, Some(&token))?;
            } else {
                response = self.send_get(path, params, None)?;
            }
        }
        self.parse(response)
    }

    fn api_get_auth(&self, path: &str, params: &[(&str, String)]) -> Result<Value, ServiceError> {
        let token = self
            .access_token(true)?
            .ok_or_else(|| ServiceError::auth("connect your Yandex Music account first"))?;
        let mut response = self.send_get(path, params, Some(&token))?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let refreshed = self
                .force_refresh()?
                .ok_or_else(|| ServiceError::auth("the Yandex Music session has expired"))?;
            response = self.send_get(path, params, Some(&refreshed))?;
        }
        self.parse(response)
    }

    fn force_refresh(&self) -> Result<Option<String>, ServiceError> {
        let Some(tokens) = self.load_tokens() else {
            return Ok(None);
        };
        match self.refresh(&tokens)? {
            Some(next) => Ok(Some(next.access_token)),
            None => {
                self.clear_tokens();
                Ok(None)
            }
        }
    }

    fn api_post_form(&self, path: &str, params: &[(&str, String)]) -> Result<Value, ServiceError> {
        let token = self
            .access_token(true)?
            .ok_or_else(|| ServiceError::auth("connect your Yandex Music account first"))?;
        let response = self.send_post_form(path, params, &token)?;
        self.parse(response)
    }

    fn parse(&self, response: Response) -> Result<Value, ServiceError> {
        let status = response.status();
        let text = response
            .text()
            .map_err(|err| ServiceError::network(format!("cannot read the response: {err}")))?;

        if status == StatusCode::UNAUTHORIZED {
            return Err(ServiceError::auth("the Yandex Music token is not valid"));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ServiceError::new(
                "rate_limit",
                "Yandex Music is rate limiting requests, try again later",
            ));
        }
        if !status.is_success() {
            return Err(ServiceError::api(format!(
                "Yandex Music returned HTTP {}",
                status.as_u16()
            )));
        }
        let body: Value = serde_json::from_str(&text)
            .map_err(|err| ServiceError::api(format!("invalid JSON from Yandex Music: {err}")))?;
        if let Some(error) = body.get("error").and_then(Value::as_str) {
            return Err(ServiceError::api(format!("Yandex Music: {error}")));
        }
        Ok(body.get("result").cloned().unwrap_or(body))
    }

    fn status(&self) -> Result<Value, ServiceError> {
        if self.load_tokens().is_none() {
            return Ok(json!({ "connected": false, "login": null }));
        }
        match self.api_get_auth("/account/status", &[]) {
            Ok(result) => {
                let account = result.get("account").cloned().unwrap_or(Value::Null);
                let login = account
                    .get("login")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| id_value(&account, "uid"));
                Ok(json!({ "connected": true, "login": login }))
            }
            Err(err) if err.code == "auth" => Ok(json!({ "connected": false, "login": null })),
            Err(err) if err.code == "network" => Ok(json!({
                "connected": true,
                "login": null,
                "warning": err.message,
            })),
            Err(err) => Err(err),
        }
    }

    fn auth_start(&self) -> Result<Value, ServiceError> {
        let device_id = format!(
            "ewohub{:x}",
            self.now().unsigned_abs() ^ std::process::id() as u64
        );
        let response = self
            .client
            .post(format!("{OAUTH_BASE}/device/code"))
            .form(&[
                ("client_id", client_id().as_str()),
                ("device_id", device_id.as_str()),
                ("device_name", "EWO HUB"),
            ])
            .send()
            .map_err(|err| ServiceError::network(format!("cannot start authorization: {err}")))?;
        let body: Value = response
            .json()
            .map_err(|err| ServiceError::api(format!("invalid OAuth response: {err}")))?;
        if let Some(error) = body.get("error").and_then(Value::as_str) {
            return Err(ServiceError::api(format!("Yandex OAuth: {error}")));
        }

        let user_code = string_value(&body, "user_code")
            .ok_or_else(|| ServiceError::api("Yandex OAuth did not return a user code"))?;
        let verification_url = string_value(&body, "verification_url")
            .ok_or_else(|| ServiceError::api("Yandex OAuth did not return a verification URL"))?;
        let device_code = string_value(&body, "device_code")
            .ok_or_else(|| ServiceError::api("Yandex OAuth did not return a device code"))?;
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(300);
        let interval = body.get("interval").and_then(Value::as_u64).unwrap_or(5);

        if let Ok(mut pending) = self.pending.lock() {
            *pending = Some(PendingAuth {
                device_code,
                user_code: user_code.clone(),
                verification_url: verification_url.clone(),
                expires_at: self.now() + expires_in,
            });
        }

        Ok(json!({
            "userCode": user_code,
            "verificationUrl": verification_url,
            "expiresIn": expires_in,
            "interval": interval,
        }))
    }

    fn auth_poll(&self) -> Result<Value, ServiceError> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| ServiceError::api("authorization state is unavailable"))?
            .clone();
        let Some(pending) = pending else {
            return Ok(json!({ "status": "idle" }));
        };
        if pending.expires_at <= self.now() {
            if let Ok(mut guard) = self.pending.lock() {
                *guard = None;
            }
            return Ok(json!({ "status": "expired" }));
        }

        let response = self
            .client
            .post(format!("{OAUTH_BASE}/token"))
            .form(&[
                ("grant_type", "device_code"),
                ("code", pending.device_code.as_str()),
                ("client_id", client_id().as_str()),
                ("client_secret", client_secret().as_str()),
            ])
            .send()
            .map_err(|err| ServiceError::network(format!("cannot check authorization: {err}")))?;
        let body: Value = response
            .json()
            .map_err(|err| ServiceError::api(format!("invalid OAuth response: {err}")))?;

        if let Some(access) = string_value(&body, "access_token") {
            let tokens = TokenSet {
                access_token: access,
                refresh_token: string_value(&body, "refresh_token"),
                expires_at: self.now()
                    + body
                        .get("expires_in")
                        .and_then(Value::as_i64)
                        .unwrap_or(3600),
            };
            self.save_tokens(&tokens)?;
            if let Ok(mut guard) = self.pending.lock() {
                *guard = None;
            }
            return Ok(json!({ "status": "success", "userCode": pending.user_code }));
        }

        let error = string_value(&body, "error").unwrap_or_default();
        let status = match error.as_str() {
            "authorization_pending" | "slow_down" => "pending",
            "expired_token" => "expired",
            "access_denied" => "denied",
            _ => "error",
        };
        if status != "pending" {
            if let Ok(mut guard) = self.pending.lock() {
                *guard = None;
            }
        }
        Ok(json!({
            "status": status,
            "userCode": pending.user_code,
            "verificationUrl": pending.verification_url,
        }))
    }

    fn logout_op(&self) -> Result<Value, ServiceError> {
        self.logout();
        Ok(json!({ "connected": false }))
    }

    fn search(&self, args: &Value) -> Result<Value, ServiceError> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if query.is_empty() {
            return Err(ServiceError::new("input", "enter a search query"));
        }
        let kind = match args.get("type").and_then(Value::as_str).unwrap_or("all") {
            "track" | "tracks" => "track",
            "artist" | "artists" => "artist",
            "album" | "albums" => "album",
            "playlist" | "playlists" => "playlist",
            _ => "all",
        };
        let page = args.get("page").and_then(Value::as_i64).unwrap_or(0).max(0);

        let result = self.api_get(
            "/search",
            &[
                ("text", query.to_string()),
                ("type", kind.to_string()),
                ("page", page.to_string()),
            ],
        )?;

        let mut out = json!({ "type": kind });
        if kind == "all" || kind == "track" {
            out["tracks"] = json!(tracks_from_array(&search_section(&result, "tracks")));
        }
        if kind == "all" || kind == "artist" {
            out["artists"] = json!(search_section(&result, "artists")
                .iter()
                .map(artist_from_value)
                .collect::<Vec<_>>());
        }
        if kind == "all" || kind == "album" {
            out["albums"] = json!(search_section(&result, "albums")
                .iter()
                .map(album_from_value)
                .collect::<Vec<_>>());
        }
        if kind == "all" || kind == "playlist" {
            out["playlists"] = json!(search_section(&result, "playlists")
                .iter()
                .map(playlist_from_value)
                .collect::<Vec<_>>());
        }
        Ok(out)
    }

    fn album(&self, args: &Value) -> Result<Value, ServiceError> {
        let id = require_id(args, "id")?;
        let result = self.api_get(&format!("/albums/{id}/with-tracks"), &[])?;
        serde_json::to_value(album_from_value(&result))
            .map_err(|err| ServiceError::api(format!("cannot read the album: {err}")))
    }

    fn artist(&self, args: &Value) -> Result<Value, ServiceError> {
        let id = require_id(args, "id")?;
        let result = self.api_get(&format!("/artists/{id}/brief-info"), &[])?;
        let info = result.get("artist").unwrap_or(&result);
        let mut albums: Vec<MusicAlbum> = search_section(&result, "albums")
            .iter()
            .map(album_from_value)
            .collect();
        for item in search_section(&result, "alsoAlbums") {
            albums.push(album_from_value(&item));
        }
        let mut seen = std::collections::HashSet::new();
        albums.retain(|album| !album.id.is_empty() && seen.insert(album.id.clone()));

        let mut tracks = tracks_from_array(
            result
                .get("tracks")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        );
        if tracks.is_empty() {
            if let Ok(track_result) = self.api_get(
                &format!("/artists/{id}/tracks"),
                &[("page", "0".to_string()), ("page-size", "20".to_string())],
            ) {
                tracks = tracks_from_array(
                    track_result
                        .get("tracks")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]),
                );
            }
        }

        Ok(json!({
            "artist": artist_from_value(info),
            "albums": albums,
            "tracks": tracks,
        }))
    }

    fn current_uid(&self) -> Result<String, ServiceError> {
        let status = self.api_get_auth("/account/status", &[])?;
        status
            .get("account")
            .and_then(|account| id_value(account, "uid"))
            .ok_or_else(|| ServiceError::api("cannot determine the Yandex Music account"))
    }

    fn liked(&self) -> Result<Value, ServiceError> {
        let uid = self.current_uid()?;
        let ids = self.liked_short_ids(&uid)?;
        // The host answers through a fixed size buffer, so only the first page
        // of the library is hydrated with full metadata.
        let slice = &ids[..ids.len().min(200)];
        let tracks = self.tracks_by_ids(slice)?;
        Ok(json!({ "uid": uid, "tracks": tracks, "ids": ids }))
    }

    /// Returns every liked track identifier, newest first.
    ///
    /// The shared player needs the whole set to keep the like button of the
    /// player bar in step with the account, while the catalog view hydrates
    /// only the page it is about to show.
    pub fn liked_ids(&self) -> Result<Vec<String>, ServiceError> {
        let uid = self.current_uid()?;
        self.liked_short_ids(&uid)
    }

    fn liked_short_ids(&self, uid: &str) -> Result<Vec<String>, ServiceError> {
        let likes = self.api_get_auth(&format!("/users/{uid}/likes/tracks"), &[])?;
        let library = likes.get("library").unwrap_or(&likes);
        let shorts = library
            .get("tracks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(shorts
            .iter()
            .filter_map(|short| id_value(short, "id").or_else(|| id_value(short, "trackId")))
            .collect())
    }

    /// Hydrates a caller supplied page of track identifiers.
    fn tracks_op(&self, args: &Value) -> Result<Value, ServiceError> {
        let ids: Vec<String> = args
            .get("ids")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| valid_id(id))
                    .take(200)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return Ok(json!({ "tracks": [] }));
        }
        let tracks = self.tracks_by_ids(&ids)?;
        Ok(json!({ "tracks": tracks }))
    }

    /// Loads full track metadata for a list of identifiers.
    fn tracks_by_ids(&self, ids: &[String]) -> Result<Vec<MusicTrack>, ServiceError> {
        let mut tracks = Vec::new();
        for chunk in ids.chunks(100) {
            let result = self.api_post_form(
                "/tracks",
                &[
                    ("track-ids", chunk.join(",")),
                    ("with-positions", "false".to_string()),
                ],
            )?;
            if let Some(items) = result.as_array() {
                tracks.extend(tracks_from_array(items));
            }
        }
        Ok(tracks)
    }

    fn playlists(&self) -> Result<Value, ServiceError> {
        let uid = self.current_uid()?;
        let result = self.api_get_auth(&format!("/users/{uid}/playlists/list"), &[])?;
        let items = result
            .as_array()
            .cloned()
            .or_else(|| result.get("playlists").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let playlists: Vec<MusicPlaylist> = items
            .iter()
            .map(playlist_from_value)
            .filter(|playlist| !playlist.kind.is_empty())
            // The list endpoint may inline tracks; the detail view loads them.
            .map(|mut playlist| {
                playlist.tracks.clear();
                playlist
            })
            .collect();
        Ok(json!({ "uid": uid, "playlists": playlists }))
    }

    fn playlist(&self, args: &Value) -> Result<Value, ServiceError> {
        let uid = match args
            .get("uid")
            .and_then(id_value_direct)
            .filter(|value| !value.is_empty())
        {
            Some(uid) if valid_id(&uid) => uid,
            Some(_) => return Err(ServiceError::new("input", "'uid' is invalid")),
            None => "0".to_string(),
        };
        let kind = require_id(args, "kind")?;
        let uid = if uid.is_empty() || uid == "0" {
            self.current_uid()?
        } else {
            uid
        };
        let result = self.api_get_auth(&format!("/users/{uid}/playlists/{kind}"), &[])?;
        let mut playlist = playlist_from_value(&result);
        // The playlist endpoint usually returns short track references without
        // metadata, so the tracks are hydrated through the batch endpoint.
        if playlist.tracks.is_empty()
            || playlist
                .tracks
                .iter()
                .any(|track| track.title == "Untitled")
        {
            let ids = track_ids_from_value(&result);
            if !ids.is_empty() {
                let slice = &ids[..ids.len().min(200)];
                let hydrated = self.tracks_by_ids(slice)?;
                if !hydrated.is_empty() {
                    playlist.track_count = playlist.track_count.max(hydrated.len() as i64);
                    playlist.tracks = hydrated;
                }
            }
        }
        if playlist.uid.is_empty() {
            playlist.uid = uid;
        }
        if playlist.kind.is_empty() {
            playlist.kind = kind;
        }
        if playlist.id.is_empty() {
            playlist.id = format!("{}:{}", playlist.uid, playlist.kind);
        }
        serde_json::to_value(playlist)
            .map_err(|err| ServiceError::api(format!("cannot read the playlist: {err}")))
    }

    fn like(&self, args: &Value) -> Result<Value, ServiceError> {
        let track_id = require_id(args, "trackId")?;
        let liked = args.get("liked").and_then(Value::as_bool).unwrap_or(true);
        let uid = self.current_uid()?;
        let suffix = if liked { "add-multiple" } else { "remove" };
        let _ = self.api_post_form(
            &format!("/users/{uid}/likes/tracks/{suffix}"),
            &[("track-ids", track_id)],
        )?;
        Ok(json!({ "liked": liked }))
    }

    /// Changes the liked state of one track. Used by the shared player, which
    /// owns the like button of the window but not the account protocol.
    pub fn set_like(&self, track_id: &str, liked: bool) -> Result<(), ServiceError> {
        self.like(&json!({ "trackId": track_id, "liked": liked }))
            .map(|_| ())
    }

    /// Returns lyrics for a track.
    ///
    /// Yandex is tried first, because it is the only source that covers the
    /// Russian catalog well and it is already tied to the account. When the
    /// track has no Yandex lyrics, the service falls back to the public
    /// lyrics.ovh index and then to the Genius search page. All sources are
    /// best effort: a missing text is a normal answer, not a broken player.
    pub fn lyrics(&self, args: &Value) -> Result<Value, ServiceError> {
        let track_id = require_id(args, "trackId")?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let artist = args
            .get("artist")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();

        let mut note = None;

        match self.yandex_lyrics(&track_id) {
            Ok(Some(text)) => return Ok(lyrics_result(&track_id, "yandex", text, None)),
            Ok(None) => {}
            Err(err) => note = Some(err.message),
        }

        if !title.is_empty() {
            match self.lyrics_ovh(&title, &artist) {
                Ok(Some(text)) => return Ok(lyrics_result(&track_id, "lyricsovh", text, None)),
                Ok(None) => {}
                Err(err) => note = Some(err.message),
            }
            match self.genius_lyrics(&title, &artist) {
                Ok(Some(text)) => return Ok(lyrics_result(&track_id, "genius", text, None)),
                Ok(None) => {}
                Err(err) => note = Some(err.message),
            }
        }

        Ok(lyrics_result(&track_id, "", String::new(), note))
    }

    /// Reads the signed Yandex lyrics endpoint.
    ///
    /// The endpoint is protected by an HMAC signature bound to the Android
    /// client, so this request uses the Android client header even though the
    /// rest of the service identifies itself as the desktop application. The
    /// answer carries a temporary download link, not the text itself.
    fn yandex_lyrics(&self, track_id: &str) -> Result<Option<String>, ServiceError> {
        let numeric = track_id
            .split(':')
            .next()
            .unwrap_or(track_id)
            .trim()
            .to_string();
        if !valid_id(&numeric) {
            return Ok(None);
        }
        let Some(token) = self.access_token(true).ok().flatten() else {
            return Ok(None);
        };
        let (timestamp, sign) = lyrics_sign(&numeric);
        let path = format!("/tracks/{numeric}/lyrics");
        let params = [
            ("format", "TEXT".to_string()),
            ("timeStamp", timestamp.to_string()),
            ("sign", sign),
        ];
        let mut response = self.send_lyrics_get(&path, &params, &token)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let Some(refreshed) = self.force_refresh()? else {
                return Ok(None);
            };
            response = self.send_lyrics_get(&path, &params, &refreshed)?;
        }
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(ServiceError::api(format!(
                "Yandex Music returned HTTP {}",
                response.status().as_u16()
            )));
        }
        let body: Value = response
            .json()
            .map_err(|err| ServiceError::api(format!("invalid Yandex lyrics response: {err}")))?;
        if let Some(url) = body
            .pointer("/result/downloadUrl")
            .and_then(Value::as_str)
            .filter(|url| url.starts_with("https://"))
        {
            let page = self
                .client
                .get(url)
                .header("User-Agent", "Mozilla/5.0")
                .send()
                .map_err(|err| ServiceError::network(format!("cannot download lyrics: {err}")))?;
            if page.status().is_success() {
                let text = page
                    .text()
                    .map_err(|err| ServiceError::network(format!("cannot read lyrics: {err}")))?;
                return Ok(normalize_lyrics(&text));
            }
        }
        Ok(extract_lyrics(&body, 0).and_then(|text| normalize_lyrics(&text)))
    }

    fn send_lyrics_get(
        &self,
        path: &str,
        params: &[(&str, String)],
        token: &str,
    ) -> Result<Response, ServiceError> {
        self.client
            .get(format!("{API_BASE}{path}"))
            .header("X-Yandex-Music-Client", LYRICS_CLIENT)
            .header("Accept-Language", "ru")
            .header("Authorization", format!("OAuth {token}"))
            .query(params)
            .send()
            .map_err(|err| ServiceError::network(format!("cannot reach Yandex Music: {err}")))
    }

    /// Reads the public lyrics.ovh index by artist and title.
    fn lyrics_ovh(&self, title: &str, artist: &str) -> Result<Option<String>, ServiceError> {
        if title.is_empty() || artist.is_empty() {
            return Ok(None);
        }
        let url = lyrics_ovh_url(title, artist)?;
        let response = self
            .client
            .get(url)
            .header("User-Agent", "Mozilla/5.0")
            .send()
            .map_err(|err| ServiceError::network(format!("cannot reach lyrics.ovh: {err}")))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(ServiceError::api(format!(
                "lyrics.ovh returned HTTP {}",
                response.status().as_u16()
            )));
        }
        let body: Value = response
            .json()
            .map_err(|err| ServiceError::api(format!("invalid lyrics.ovh response: {err}")))?;
        Ok(body
            .get("lyrics")
            .and_then(Value::as_str)
            .and_then(normalize_lyrics))
    }

    /// Searches Genius and reads the lyrics block of the first song hit.
    fn genius_lyrics(&self, title: &str, artist: &str) -> Result<Option<String>, ServiceError> {
        let query = if artist.is_empty() {
            title.to_string()
        } else {
            format!("{title} {artist}")
        };
        let response = self
            .client
            .get("https://genius.com/api/search/multi")
            .query(&[("q", query.as_str())])
            .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .send()
            .map_err(|err| ServiceError::network(format!("cannot reach Genius: {err}")))?;
        if !response.status().is_success() {
            return Err(ServiceError::api(format!(
                "Genius returned HTTP {}",
                response.status().as_u16()
            )));
        }
        let body: Value = response
            .json()
            .map_err(|err| ServiceError::api(format!("invalid Genius response: {err}")))?;
        let mut song_url = None;
        for section in body
            .pointer("/response/sections")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            for hit in section
                .get("hits")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[])
            {
                let result = hit.get("result").unwrap_or(hit);
                if result.get("type").and_then(Value::as_str) != Some("song") {
                    continue;
                }
                if let Some(url) = result.get("url").and_then(Value::as_str) {
                    if url.starts_with("https://genius.com/") {
                        song_url = Some(url.to_string());
                        break;
                    }
                }
            }
            if song_url.is_some() {
                break;
            }
        }
        let Some(song_url) = song_url else {
            return Ok(None);
        };
        let page = self
            .client
            .get(&song_url)
            .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .send()
            .map_err(|err| ServiceError::network(format!("cannot read Genius: {err}")))?;
        if !page.status().is_success() {
            return Err(ServiceError::api(format!(
                "Genius returned HTTP {}",
                page.status().as_u16()
            )));
        }
        let html = page
            .text()
            .map_err(|err| ServiceError::network(format!("cannot read Genius: {err}")))?;
        Ok(genius_lyrics_from_html(&html))
    }

    /// Requests the next batch of a radio station.
    ///
    /// `queue` is the last track of the previous batch: that is how the rotor
    /// endpoint continues a session. The first request of a session also tells
    /// the service that a radio was started, which is what personalises the
    /// following recommendations.
    fn wave(&self, args: &Value) -> Result<Value, ServiceError> {
        let station = args
            .get("station")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| WAVE_STATION.to_string());
        if !valid_station(&station) {
            return Err(ServiceError::new("input", "'station' is invalid"));
        }
        let queue = match args
            .get("queue")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(queue) if valid_id(queue) => Some(queue.to_string()),
            Some(_) => return Err(ServiceError::new("input", "'queue' is invalid")),
            None => None,
        };

        let mut params: Vec<(&str, String)> = vec![("settings2", "true".to_string())];
        if let Some(queue) = &queue {
            params.push(("queue", queue.clone()));
        }
        let result = self.api_get_auth(&format!("/rotor/station/{station}/tracks"), &params)?;

        let batch_id = result
            .get("batchId")
            .or_else(|| result.get("batch_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut ids: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for item in result
            .get("sequence")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            // The station inserts ads between tracks; they have no playable id.
            if item.get("type").and_then(Value::as_str) == Some("ad") {
                continue;
            }
            let track = item.get("track").unwrap_or(item);
            let id = id_value(track, "id")
                .or_else(|| id_value(track, "realId"))
                .or_else(|| id_value(item, "trackId"));
            if let Some(id) = id {
                if seen.insert(id.clone()) {
                    ids.push(id);
                }
            }
        }
        ids.truncate(MAX_WAVE_TRACKS);
        if ids.is_empty() {
            return Err(ServiceError::api("the wave returned no tracks"));
        }

        let hydrated = self.tracks_by_ids(&ids)?;
        let mut by_id: std::collections::HashMap<String, MusicTrack> = hydrated
            .into_iter()
            .map(|track| (track.id.clone(), track))
            .collect();
        let tracks: Vec<MusicTrack> = ids.iter().filter_map(|id| by_id.remove(id)).collect();
        if tracks.is_empty() {
            return Err(ServiceError::api("the wave returned no playable tracks"));
        }

        if queue.is_none() {
            // Feedback is best effort: a lost "radio started" must not hide
            // an otherwise working wave.
            let _ =
                self.send_wave_feedback(&station, "radioStarted", None, batch_id.as_deref(), None);
        }

        Ok(json!({
            "station": station,
            "batchId": batch_id,
            "tracks": tracks,
        }))
    }

    fn wave_feedback_op(&self, args: &Value) -> Result<Value, ServiceError> {
        let station = args
            .get("station")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| WAVE_STATION.to_string());
        if !valid_station(&station) {
            return Err(ServiceError::new("input", "'station' is invalid"));
        }
        let kind = args
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !matches!(
            kind.as_str(),
            "radioStarted"
                | "trackStarted"
                | "trackFinished"
                | "skip"
                | "like"
                | "dislike"
                | "unlike"
                | "undislike"
        ) {
            return Err(ServiceError::new("input", "the feedback type is unknown"));
        }
        let track_id = match args
            .get("trackId")
            .and_then(id_value_direct)
            .filter(|value| !value.is_empty())
        {
            Some(id) if valid_id(&id) => Some(id),
            Some(_) => return Err(ServiceError::new("input", "'trackId' is invalid")),
            None => None,
        };
        if kind != "radioStarted" && track_id.is_none() {
            return Err(ServiceError::new("input", "'trackId' is required"));
        }
        let batch_id = args
            .get("batchId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let seconds = args
            .get("totalPlayedSeconds")
            .and_then(Value::as_f64)
            .map(|value| value.max(0.0).round() as i64);

        self.send_wave_feedback(
            &station,
            &kind,
            track_id.as_deref(),
            batch_id.as_deref(),
            seconds,
        )?;
        Ok(json!({ "accepted": true }))
    }

    /// Sends one rotor feedback event. Public so the shared player can report
    /// skips and finished tracks without exposing the station protocol to a
    /// module.
    pub fn wave_feedback(
        &self,
        station: &str,
        kind: &str,
        track_id: Option<&str>,
        batch_id: Option<&str>,
        played_seconds: Option<i64>,
    ) -> Result<(), ServiceError> {
        if !valid_station(station) {
            return Err(ServiceError::new("input", "'station' is invalid"));
        }
        self.send_wave_feedback(station, kind, track_id, batch_id, played_seconds)
    }

    fn send_wave_feedback(
        &self,
        station: &str,
        kind: &str,
        track_id: Option<&str>,
        batch_id: Option<&str>,
        played_seconds: Option<i64>,
    ) -> Result<(), ServiceError> {
        let mut body = json!({
            "type": kind,
            "timestamp": iso8601_now(),
        });
        if kind == "radioStarted" {
            body["from"] = json!(WAVE_CLIENT);
        }
        if let Some(track_id) = track_id {
            body["trackId"] = json!(track_id);
        }
        if let Some(seconds) = played_seconds {
            body["totalPlayedSeconds"] = json!(seconds);
        }
        if let Some(batch_id) = batch_id {
            body["batchId"] = json!(batch_id);
        }
        // MarshalX sends the marker as a `batch-id` query parameter, while
        // some clients put it in the body. Sending both keeps feedback working
        // with either shape of the endpoint.
        let mut query: Vec<(&str, &str)> = Vec::new();
        if let Some(batch_id) = batch_id {
            query.push(("batch-id", batch_id));
        }
        self.post_json(&format!("/rotor/station/{station}/feedback"), &query, &body)
    }

    /// Resolves a playable URL for one track. Used by the shared player when it
    /// starts a track or moves through the queue. The URL never leaves the host.
    pub fn stream_url(&self, track_id: &str) -> Result<(String, bool), ServiceError> {
        if !valid_id(track_id) {
            return Err(ServiceError::new(
                "input",
                "the track identifier is invalid",
            ));
        }
        let result = self.api_get_auth(&format!("/tracks/{track_id}/download-info"), &[])?;
        let mut variants: Vec<Value> = result
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|variant| {
                string_value(variant, "codec")
                    .map(|codec| codec == "mp3")
                    .unwrap_or(false)
            })
            .collect();
        if variants.is_empty() {
            return Err(ServiceError::unsupported(
                "no audio stream is available for this track",
            ));
        }
        variants.sort_by(|a, b| {
            let score = |value: &Value| {
                let full = i64::from(
                    !value
                        .get("preview")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                );
                let bitrate = value
                    .get("bitrateInKbps")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                (full, bitrate)
            };
            score(b).cmp(&score(a))
        });
        let chosen = &variants[0];
        let preview = chosen
            .get("preview")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let info_url = string_value(chosen, "downloadInfoUrl")
            .ok_or_else(|| ServiceError::api("Yandex Music did not return an audio URL"))?;

        let xml = self
            .client
            .get(info_url)
            .send()
            .map_err(|err| ServiceError::network(format!("cannot download the track: {err}")))?
            .text()
            .map_err(|err| ServiceError::network(format!("cannot read the track: {err}")))?;

        let url = signed_stream_url(&xml)
            .ok_or_else(|| ServiceError::api("invalid audio server response"))?;
        Ok((url, preview))
    }
}

/// Builds the playable URL from a Yandex `download-info` document.
///
/// The signature is `md5(salt + path without the leading slash + s)`, exactly
/// as the official clients compute it. Kept separate so the formula is covered
/// by a test without a network call.
fn signed_stream_url(xml: &str) -> Option<String> {
    let host = xml_tag(xml, "host")?;
    let path = xml_tag(xml, "path")?;
    let ts = xml_tag(xml, "ts")?;
    let signature = xml_tag(xml, "s")?;
    let path_body = path.strip_prefix('/').unwrap_or(&path);
    let mut hasher = Md5::new();
    hasher.update(format!("{SIGN_SALT}{path_body}{signature}"));
    let digest = hasher.finalize();
    Some(format!("https://{host}/get-mp3/{digest:x}/{ts}{path}"))
}

fn require_id(args: &Value, key: &str) -> Result<String, ServiceError> {
    args.get(key)
        .and_then(id_value_direct)
        .filter(|value| valid_id(value))
        .ok_or_else(|| ServiceError::new("input", format!("'{key}' is required")))
}

/// Checks a catalogue identifier before it becomes a part of the request path.
///
/// Yandex identifiers are numeric, and playlist kinds may contain letters,
/// `-` and `_`. Anything else (a slash, a query separator, a dot) would change
/// the endpoint instead of addressing an object.
fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Station identifiers look like `user:onyourwave` or `genre:rock`.
fn valid_station(value: &str) -> bool {
    (3..=64).contains(&value.len())
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, ':' | '-' | '_'))
}

/// Rotor feedback carries an ISO 8601 timestamp in UTC.
fn iso8601_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default();
    iso8601(seconds)
}

fn iso8601(epoch_seconds: i64) -> String {
    let days = epoch_seconds.div_euclid(86_400);
    let rest = epoch_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// Converts days since the Unix epoch into a civil date (Howard Hinnant's
/// `civil_from_days`, valid for the whole range the application can meet).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month, day)
}

fn id_value_direct(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn string_value(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn id_value(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(id_value_direct)
}

fn array_value<'a>(value: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    value.get(key).and_then(Value::as_array)
}

fn cover_url(value: &Value) -> Option<String> {
    let uri = string_value(value, "coverUri")
        .or_else(|| string_value(value, "ogImage"))
        .or_else(|| {
            value
                .get("cover")
                .and_then(|cover| string_value(cover, "uri"))
        })?;
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return Some(uri.replace("%%", "400x400"));
    }
    let base = uri.strip_suffix("%%").unwrap_or(&uri);
    Some(format!("https://{base}400x400"))
}

fn artist_names(value: &Value) -> Vec<String> {
    array_value(value, "artists")
        .map(|artists| {
            artists
                .iter()
                .map(|artist| {
                    string_value(artist, "name").unwrap_or_else(|| "Unknown artist".to_string())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Identifiers of the artists in the same order as their names.
fn artist_ids(value: &Value) -> Vec<String> {
    array_value(value, "artists")
        .map(|artists| {
            artists
                .iter()
                .filter_map(|artist| id_value(artist, "id"))
                .collect()
        })
        .unwrap_or_default()
}

fn lyrics_result(track_id: &str, source: &str, text: String, note: Option<String>) -> Value {
    if text.is_empty() {
        json!({
            "trackId": track_id,
            "source": Value::Null,
            "text": Value::Null,
            "note": note,
        })
    } else {
        json!({
            "trackId": track_id,
            "source": source,
            "text": text,
            "note": note,
        })
    }
}

/// Builds the public lyrics.ovh lookup URL.
///
/// The base path has no trailing slash on purpose: `path_segments_mut` keeps
/// an empty last segment, and a trailing slash would turn the request into
/// `//artist/title`, which the service answers with 404.
fn lyrics_ovh_url(title: &str, artist: &str) -> Result<reqwest::Url, ServiceError> {
    let mut url = reqwest::Url::parse("https://api.lyrics.ovh/v1")
        .map_err(|err| ServiceError::network(format!("invalid lyrics URL: {err}")))?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| ServiceError::network("invalid lyrics URL"))?;
        segments.push(artist);
        segments.push(title);
    }
    Ok(url)
}

/// Builds the timestamp and HMAC signature of the signed lyrics request.
fn lyrics_sign(track_id: &str) -> (i64, String) {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let message = format!("{track_id}{timestamp}");
    let signature = hmac_sha256(LYRICS_SIGN_KEY.as_bytes(), message.as_bytes());
    (
        timestamp,
        base64::engine::general_purpose::STANDARD.encode(signature),
    )
}

/// Minimal HMAC-SHA256 so the service does not pull in another dependency.
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        key_block[..digest.len()].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; BLOCK];
    let mut outer_pad = [0x5cu8; BLOCK];
    for index in 0..BLOCK {
        inner_pad[index] ^= key_block[index];
        outer_pad[index] ^= key_block[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(data);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner);
    let digest = outer.finalize();
    let mut result = [0u8; 32];
    result.copy_from_slice(&digest);
    result
}

/// Normalizes line endings and keeps at most one blank line between stanzas.
fn normalize_lyrics(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = Vec::new();
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        lines.push(line);
    }
    let text = lines.join("\n");
    let text = text.trim();
    if text.len() < 8 {
        None
    } else {
        Some(text.to_string())
    }
}

/// Finds a lyrics string inside the Yandex response.
///
/// The endpoint has changed shape several times: the text may be a direct
/// field, a nested object or an array of lines. The search is therefore
/// limited to the known keys and to values that look like a lyric text.
fn extract_lyrics(value: &Value, depth: usize) -> Option<String> {
    if depth > 5 {
        return None;
    }
    match value {
        Value::String(text) => {
            let text = text.trim();
            if looks_like_lyrics(text) {
                Some(text.to_string())
            } else {
                None
            }
        }
        Value::Array(items) => items
            .iter()
            .find_map(|item| extract_lyrics(item, depth + 1)),
        Value::Object(map) => {
            for key in ["lyrics", "text", "full", "body", "content", "result"] {
                if let Some(found) = map
                    .get(key)
                    .and_then(|item| extract_lyrics(item, depth + 1))
                {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn looks_like_lyrics(text: &str) -> bool {
    text.len() >= 24
        && !text.starts_with("http")
        && !text.starts_with('{')
        && text.chars().any(char::is_whitespace)
        && text.chars().any(|c| c.is_alphabetic())
}

/// Extracts the lyric blocks of a Genius song page.
fn genius_lyrics_from_html(html: &str) -> Option<String> {
    const MARKER: &str = "data-lyrics-container=\"true\"";
    let mut blocks: Vec<String> = Vec::new();
    let mut search_from = 0;
    while let Some(offset) = html[search_from..].find(MARKER) {
        let marker = search_from + offset;
        let Some(open) = html[marker..].find('>') else {
            break;
        };
        let content_start = marker + open + 1;
        let Some(content_end) = matching_div_end(html, content_start) else {
            break;
        };
        let block = clean_html_block(&html[content_start..content_end]);
        if !block.is_empty() {
            blocks.push(block);
        }
        search_from = content_end.saturating_add(6);
        if search_from >= html.len() {
            break;
        }
    }
    if blocks.is_empty() {
        return None;
    }
    let mut text = blocks.join("\n\n");
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    let text = text.trim();
    if text.len() < 8 {
        return None;
    }
    Some(text.chars().take(24_000).collect())
}

/// Finds the closing `</div>` of a block whose content starts at `start`.
fn matching_div_end(html: &str, start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut index = start;
    while index < html.len() {
        let rest = &html[index..];
        if rest.starts_with("</div") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(index);
            }
            index += 5;
        } else if rest.starts_with("<div") {
            depth += 1;
            index += 4;
        } else {
            index += rest.chars().next().map(char::len_utf8).unwrap_or(1);
        }
    }
    None
}

/// Turns a Genius HTML block into readable text.
fn clean_html_block(block: &str) -> String {
    let mut text = String::with_capacity(block.len());
    let mut index = 0;
    while index < block.len() {
        let rest = &block[index..];
        if rest.starts_with("<br") {
            text.push('\n');
            index += rest.find('>').map(|end| end + 1).unwrap_or(3);
        } else if rest.starts_with("</p") || rest.starts_with("</div") {
            text.push('\n');
            index += rest.find('>').map(|end| end + 1).unwrap_or(3);
        } else if rest.starts_with('<') {
            index += rest.find('>').map(|end| end + 1).unwrap_or(1);
        } else {
            let next = rest.find('<').unwrap_or(rest.len());
            text.push_str(&decode_entities(&rest[..next]));
            index += next;
        }
    }
    text.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Decodes the small set of HTML entities that appears in Genius lyrics.
fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        if rest.starts_with('&') {
            if let Some(end) = rest.find(';').filter(|end| *end <= 10) {
                let entity = &rest[1..end];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if entity.starts_with('#') => {
                        entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(character) = decoded {
                    out.push(character);
                    index += end + 1;
                    continue;
                }
            }
        }
        let character = rest.chars().next().unwrap_or('&');
        out.push(character);
        index += character.len_utf8();
    }
    out
}

fn track_from_value(value: &Value) -> Option<MusicTrack> {
    let value = value.get("track").unwrap_or(value);
    let id = id_value(value, "realId")
        .or_else(|| id_value(value, "id"))
        .or_else(|| id_value(value, "trackId"))?;
    let album = array_value(value, "albums")
        .and_then(|albums| albums.first())
        .or_else(|| value.get("album"));
    let cover = cover_url(value).or_else(|| album.and_then(cover_url));
    Some(MusicTrack {
        id,
        title: string_value(value, "title").unwrap_or_else(|| "Untitled".to_string()),
        version: string_value(value, "version"),
        artists: artist_names(value),
        artist_ids: artist_ids(value),
        album_id: album.and_then(|album| id_value(album, "id")),
        album_title: album.and_then(|album| string_value(album, "title")),
        cover_url: cover,
        duration_ms: value.get("durationMs").and_then(Value::as_i64),
        available: value
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        preview: value
            .get("preview")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn tracks_from_array(values: &[Value]) -> Vec<MusicTrack> {
    values.iter().filter_map(track_from_value).collect()
}

/// Collects track identifiers from a playlist or album payload.
fn track_ids_from_value(value: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(items) = value.get("tracks").and_then(Value::as_array) {
        for item in items {
            let candidate = item.get("track").unwrap_or(item);
            let id = id_value(candidate, "id")
                .or_else(|| id_value(candidate, "trackId"))
                .or_else(|| id_value(item, "trackId"))
                .or_else(|| id_value(item, "id"));
            if let Some(id) = id {
                if seen.insert(id.clone()) {
                    ids.push(id);
                }
            }
        }
    }
    ids
}

fn album_from_value(value: &Value) -> MusicAlbum {
    let mut tracks = Vec::new();
    if let Some(volumes) = array_value(value, "volumes") {
        for volume in volumes {
            if let Some(items) = volume.as_array() {
                tracks.extend(tracks_from_array(items));
            }
        }
    }
    tracks.extend(tracks_from_array(
        array_value(value, "tracks")
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    ));
    // A very long album would not fit the host response buffer; the list view
    // stays usable and the rest is not silently invented.
    tracks.truncate(250);
    let year = value.get("year").and_then(Value::as_i64).or_else(|| {
        string_value(value, "releaseDate").and_then(|date| date.get(0..4)?.parse::<i64>().ok())
    });
    MusicAlbum {
        id: id_value(value, "id").unwrap_or_default(),
        title: string_value(value, "title").unwrap_or_else(|| "Untitled".to_string()),
        year,
        cover_url: cover_url(value),
        artists: artist_names(value),
        track_count: value
            .get("trackCount")
            .and_then(Value::as_i64)
            .unwrap_or(tracks.len() as i64),
        tracks,
    }
}

fn artist_from_value(value: &Value) -> MusicArtist {
    let counts = value.get("counts");
    let genres = array_value(value, "genres")
        .map(|items| {
            items
                .iter()
                .filter_map(|genre| {
                    string_value(genre, "name").or_else(|| genre.as_str().map(str::to_string))
                })
                .collect()
        })
        .unwrap_or_default();
    let description = value.get("description").and_then(|description| {
        string_value(description, "text").or_else(|| description.as_str().map(str::to_string))
    });
    MusicArtist {
        id: id_value(value, "id").unwrap_or_default(),
        name: string_value(value, "name").unwrap_or_else(|| "Unknown artist".to_string()),
        cover_url: cover_url(value),
        description,
        genres,
        tracks_count: counts
            .and_then(|counts| counts.get("tracks"))
            .and_then(Value::as_i64)
            .unwrap_or(0),
        albums_count: counts
            .and_then(|counts| counts.get("directAlbums"))
            .and_then(Value::as_i64)
            .unwrap_or(0),
        likes_count: value.get("likesCount").and_then(Value::as_i64).unwrap_or(0),
    }
}

fn playlist_from_value(value: &Value) -> MusicPlaylist {
    let uid = value
        .get("owner")
        .and_then(|owner| id_value(owner, "uid"))
        .or_else(|| id_value(value, "uid"))
        .unwrap_or_default();
    let kind = id_value(value, "kind")
        .or_else(|| id_value(value, "id"))
        .unwrap_or_default();
    let mut tracks = Vec::new();
    if let Some(items) = value.get("tracks").and_then(Value::as_array) {
        tracks.extend(tracks_from_array(items));
    }
    let id = if uid.is_empty() || kind.is_empty() {
        kind.clone()
    } else {
        format!("{uid}:{kind}")
    };
    MusicPlaylist {
        id,
        uid,
        kind,
        title: string_value(value, "title").unwrap_or_else(|| "Untitled playlist".to_string()),
        description: string_value(value, "description"),
        cover_url: cover_url(value),
        track_count: value
            .get("trackCount")
            .and_then(Value::as_i64)
            .unwrap_or(tracks.len() as i64),
        tracks,
    }
}

fn search_section(result: &Value, key: &str) -> Vec<Value> {
    let section = result.get(key);
    let items = section
        .and_then(|section| section.get("results"))
        .and_then(Value::as_array)
        .or_else(|| section.and_then(Value::as_array));
    items.cloned().unwrap_or_default()
}

fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml.get(start..)?.find(&close)? + start;
    Some(xml[start..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_stream_url_matches_the_client_formula() {
        let xml = "<download-info>\
            <host>storage.mds.yandex.net</host>\
            <path>/get-mp3/abc/1700000000/track.mp3</path>\
            <ts>1700000000</ts>\
            <s>signature</s>\
            </download-info>";
        let url = signed_stream_url(xml).expect("the document is complete");
        assert_eq!(
            url,
            "https://storage.mds.yandex.net/get-mp3/d752605eef519ce06523fab64eb452d5/1700000000/get-mp3/abc/1700000000/track.mp3"
        );
    }

    #[test]
    fn signed_stream_url_rejects_an_incomplete_document() {
        assert!(signed_stream_url("<download-info><host>cdn</host></download-info>").is_none());
    }

    #[test]
    fn covers_are_resolved_to_a_sized_https_url() {
        let value = serde_json::json!({ "coverUri": "avatars.yandex.net/get-music-content/1/%%" });
        assert_eq!(
            cover_url(&value).as_deref(),
            Some("https://avatars.yandex.net/get-music-content/1/400x400")
        );
        let absolute = serde_json::json!({ "coverUri": "https://cdn.example/cover.jpg" });
        assert_eq!(
            cover_url(&absolute).as_deref(),
            Some("https://cdn.example/cover.jpg")
        );
    }

    #[test]
    fn feedback_timestamps_are_iso_8601_utc() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601(1_700_000_000), "2023-11-14T22:13:20.000Z");
        assert_eq!(iso8601(951_782_400), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn station_names_are_limited_to_the_rotor_alphabet() {
        assert!(valid_station("user:onyourwave"));
        assert!(valid_station("genre:rock"));
        assert!(!valid_station("user:/wave"));
        assert!(!valid_station("User:Wave"));
        assert!(!valid_station(""));
    }

    #[test]
    fn identifiers_cannot_change_the_request_path() {
        let id = serde_json::json!({ "id": "42/../likes" });
        assert!(require_id(&id, "id").is_err());
        assert!(valid_id("123456789"));
        assert!(valid_id("special-42_ab"));
        assert!(!valid_id(""));
        assert!(!valid_id("42?x=1"));
    }

    #[test]
    fn track_ids_are_deduplicated_and_nested() {
        let value = serde_json::json!({
            "tracks": [
                { "id": "1" },
                { "track": { "id": "2" } },
                { "track": { "id": "1" } },
                { "trackId": "3" }
            ]
        });
        assert_eq!(track_ids_from_value(&value), vec!["1", "2", "3"]);
    }

    #[test]
    fn genius_lyrics_keep_cyrillic_text() {
        let html = r#"<div data-lyrics-container="true"><p>Первый куплет<br/>Второй &amp; третий</p><div>Припев</div></div>"#;
        let text = genius_lyrics_from_html(html).expect("lyrics are found");
        assert!(text.contains("Первый куплет"));
        assert!(text.contains("Второй & третий"));
        assert!(text.contains("Припев"));
    }

    #[test]
    fn hmac_sha256_matches_the_rfc_vector() {
        // RFC 4231, test case 1.
        let key = [0x0b_u8; 20];
        let digest = hmac_sha256(&key, b"Hi There");
        assert_eq!(
            base64::engine::general_purpose::STANDARD.encode(digest),
            "sDRMYdjbOFNcqK/OrwvxK4gdwgDJgz2nJuk3bC4yz/c="
        );
    }

    #[test]
    fn lyrics_are_normalized_and_collapsed() {
        let text =
            normalize_lyrics("first\r\nsecond\r\n\r\n\r\nthird  \r\n").expect("lyrics are kept");
        assert_eq!(text, "first\nsecond\n\nthird");
    }

    #[test]
    fn lyrics_ovh_url_has_no_double_slash() {
        let url = lyrics_ovh_url("Hysteria", "Muse").expect("a valid URL");
        assert_eq!(url.as_str(), "https://api.lyrics.ovh/v1/Muse/Hysteria");
        let url = lyrics_ovh_url("A/B", "C D").expect("a valid URL");
        assert_eq!(url.as_str(), "https://api.lyrics.ovh/v1/C%20D/A%2FB");
    }
}
