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

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use md5::{Digest, Md5};
use reqwest::blocking::{Client, Response};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::cursor::{self, hmac_sha256, PageStore};
use super::drivemusic::DriveMusicService;
use super::genius;
use super::hitmoz::HitMozService;
use super::local::LocalStreamProvider;
use super::lyrics_cache::{LyricsBasis, LyricsCache};
use super::provider_meters::{ProviderMeters, ProviderOutcome};
use super::source::{SourceCapability, SourceRegistry, HITMOZ_SOURCE, LOCAL_SOURCE, YANDEX_SOURCE};
use super::stream_cache::{PreparedStream, StreamCache, StreamResolver};
use super::track::TrackKey;
use crate::core::config::ConfigStore;
use crate::core::diagnostics::ProviderStat;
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
/// Prepared stream links are reused for a short time. The signed URL itself
/// lives longer in practice, but a two minute window is enough to cover a
/// pause/resume or a fast return to the previous track without keeping a stale
/// link for the whole session.
const STREAM_CACHE_CAPACITY: usize = 8;
const STREAM_CACHE_TTL: Duration = Duration::from_secs(120);
/// A server may ask for a very long pause; the player waits at most this long
/// before trying again, so a malformed header cannot freeze playback.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(600);
/// Personal radio station of the account ("Моя волна").
pub(super) const WAVE_STATION: &str = "user:onyourwave";
const MAX_WAVE_TRACKS: usize = 20;
const BETTER_LYRICS_BASE: &str = "https://api.betterlyrics.org";
const LRCLIB_BASE: &str = "https://lrclib.net";
/// Community-synced lyrics with required attribution.
const UNISON_BASE: &str = "https://unison.betterlyrics.org";
/// LRCLIB asks clients to identify themselves instead of using a generic agent.
const LYRICS_USER_AGENT: &str = "EWO HUB/1.0 (https://github.com/ewolker/EWO-HUB)";
/// Below this match confidence a timed text may belong to another recording.
const MIN_SYNC_SCORE: f64 = 0.6;
/// A search response can contain several releases of the same title; only the
/// first few are worth checking for release metadata.
const MAX_GENIUS_CANDIDATES: usize = 4;

/// One word of a time-synced lyric, with timings supplied by the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimedWord {
    pub text: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// One line of a time-synced lyric. `words` is empty for line-only timing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimedLine {
    pub text: String,
    pub start_ms: i64,
    pub end_ms: i64,
    #[serde(default)]
    pub words: Vec<TimedWord>,
}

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
    /// HTTP status when the failure came from a response.
    pub status: Option<u16>,
    /// Delay requested by a `Retry-After` header, already capped.
    pub retry_after: Option<Duration>,
}

impl ServiceError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            status: None,
            retry_after: None,
        }
    }

    fn auth(message: impl Into<String>) -> Self {
        Self::new("auth", message)
    }

    pub(crate) fn network(message: impl Into<String>) -> Self {
        Self::new("network", message)
    }

    pub(crate) fn api(message: impl Into<String>) -> Self {
        Self::new("api", message)
    }

    pub(crate) fn unsupported(message: impl Into<String>) -> Self {
        Self::new("unsupported", message)
    }

    fn with_status(mut self, status: StatusCode) -> Self {
        self.status = Some(status.as_u16());
        self
    }

    fn with_retry_after(mut self, retry_after: Option<Duration>) -> Self {
        self.retry_after = retry_after;
        self
    }

    /// True when a fresh attempt may succeed without user intervention.
    pub fn is_retryable(&self) -> bool {
        matches!(self.code, "network" | "rate_limit")
            || self.status.is_some_and(|status| {
                status == 408 || status == 429 || (500..=599).contains(&status)
            })
    }

    /// Delay requested by the server, in milliseconds, for the interface.
    pub fn retry_after_ms(&self) -> Option<u64> {
        self.retry_after
            .map(|value| value.as_millis().min(u128::from(u64::MAX)) as u64)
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
    /// Source of the record. The Yandex service is the only source in this
    /// phase, but the field is part of the contract.
    pub source: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    pub artists: Vec<String>,
    /// Genre labels when the provider includes them in track or album data.
    pub genres: Vec<String>,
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
    /// Serializes token refreshes: two requests that see an expired token must
    /// not rotate the same refresh token at the same time.
    refresh_lock: Mutex<()>,
    /// Recent signed stream links, shared by every player command.
    streams: StreamCache,
    /// Registered music sources and their capabilities. Yandex is present from
    /// startup; adding a provider later means registering a descriptor and an
    /// adapter branch, not changing the shared player.
    sources: SourceRegistry,
    /// Adapter of the local file source. It is attached during bootstrap and
    /// is absent only in tests that never touch local playback.
    local_streams: Mutex<Option<Arc<dyn LocalStreamProvider>>>,
    /// Adapter of the HitMoz catalogue. It is attached during bootstrap and
    /// is absent only in tests that never search the catalogue.
    hitmoz: Mutex<Option<Arc<HitMozService>>>,
    pub(super) drivemusic: DriveMusicService,
    pub(super) replacements: Option<Arc<super::replacements::Replacements>>,
    /// Short-lived ordered snapshots of the liked identifiers. The host keeps
    /// them so a changing account cannot reorder or duplicate a page session.
    liked_pages: PageStore<String>,
    /// Optional live configuration of the public lyrics providers.
    config: Option<Arc<ConfigStore>>,
    /// Persistent text cache. Tests and ABI fixtures keep it absent, so their
    /// answers never depend on a file of the developer machine.
    lyrics_cache: Option<Arc<LyricsCache>>,
    /// Local counters of provider calls; they never leave the application.
    meters: ProviderMeters,
}

impl MusicService {
    pub fn new(token_path: PathBuf) -> AppResult<Self> {
        Self::build(token_path, None, None)
    }

    /// Creates the service with live feature flags. Tests keep using `new`,
    /// where both public providers stay enabled as before.
    pub fn with_config(token_path: PathBuf, config: Arc<ConfigStore>) -> AppResult<Self> {
        Self::build(token_path, Some(config), None)
    }

    /// Creates the service with live flags and the persistent lyrics cache of
    /// the shell. The cache is read on the first lyrics request, not here, so
    /// a large document does not delay the startup of the window.
    pub fn with_config_and_lyrics(
        token_path: PathBuf,
        config: Arc<ConfigStore>,
        cache_path: PathBuf,
    ) -> AppResult<Self> {
        Self::build(token_path, Some(config), Some(cache_path))
    }

    fn build(
        token_path: PathBuf,
        config: Option<Arc<ConfigStore>>,
        cache_path: Option<PathBuf>,
    ) -> AppResult<Self> {
        let client = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent("EWO-HUB/0.1 (Yandex Music module)")
            .build()
            .map_err(|err| crate::core::error::AppError::Config(format!("http client: {err}")))?;
        let replacements = cache_path
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(|dir| super::replacements::Replacements::new(dir.to_owned()))
            .transpose()?
            .map(Arc::new);
        let lyrics_cache = cache_path.map(|path| Arc::new(LyricsCache::open(path)));
        Ok(Self {
            client,
            token_path,
            pending: Mutex::new(None),
            refresh_lock: Mutex::new(()),
            streams: StreamCache::new(STREAM_CACHE_CAPACITY, STREAM_CACHE_TTL),
            sources: SourceRegistry::with_builtins(),
            local_streams: Mutex::new(None),
            hitmoz: Mutex::new(None),
            drivemusic: DriveMusicService::new()?,
            replacements,
            liked_pages: PageStore::new(),
            config,
            lyrics_cache,
            meters: ProviderMeters::new(),
        })
    }

    /// Reads a live feature flag. Without a configuration store the previous
    /// behaviour is kept, so unit tests and ABI fixtures stay unchanged.
    fn provider_enabled(&self, pick: impl Fn(&crate::core::config::Settings) -> bool) -> bool {
        self.config
            .as_ref()
            .map(|config| pick(&config.snapshot().settings))
            .unwrap_or(true)
    }

    fn lyrics_ovh_enabled(&self) -> bool {
        self.provider_enabled(|settings| settings.lyrics_ovh)
    }

    pub(super) fn music_edition(&self) -> ewo_music_core::TrackSearchEdition {
        self.config
            .as_ref()
            .map(|config| config.music_edition())
            .unwrap_or_default()
    }

    fn genius_enabled(&self) -> bool {
        self.provider_enabled(|settings| settings.lyrics_genius)
    }

    /// Public text providers in the order they are tried. Yandex is not here:
    /// it is keyed by the track id and always goes first in `lyrics`.
    fn public_lyrics_order(&self) -> Vec<&'static str> {
        let mut order = Vec::new();
        if self.lyrics_ovh_enabled() {
            order.push("lyricsovh");
        }
        if self.genius_enabled() {
            order.push("genius");
        }
        order
    }

    /// Snapshot of the local provider counters for the diagnostics page.
    pub fn provider_stats(&self) -> Vec<ProviderStat> {
        self.meters.snapshot()
    }

    /// Registered music sources. The registry is built at startup and is read
    /// only afterwards; playback never scans module manifests for providers.
    pub fn sources(&self) -> &SourceRegistry {
        &self.sources
    }

    /// Attaches the local adapter once the library and the window scope are
    /// ready. Replacing it is safe; the stream cache keeps the prepared URLs.
    pub fn attach_local_streams(&self, provider: Arc<dyn LocalStreamProvider>) {
        let mut slot = self
            .local_streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(provider);
    }

    fn local_streams(&self) -> Option<Arc<dyn LocalStreamProvider>> {
        self.local_streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Attaches the HitMoz catalogue once the shell is ready. Replacing it is
    /// safe; the stream cache keeps the prepared URLs.
    pub fn attach_hitmoz(&self, service: Arc<HitMozService>) {
        let mut slot = self
            .hitmoz
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(service);
    }

    pub(super) fn hitmoz(&self) -> Option<Arc<HitMozService>> {
        self.hitmoz
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Executes one operation requested by a module.
    ///
    /// Every catalog, collection, likes and radio operation is dispatched
    /// through the source registry first. `source` is optional for compatibility
    /// with existing modules: an absent value means Yandex, exactly like an old
    /// serialized track. An unknown or explicitly different source is rejected
    /// before any network request, so a future provider is never served Yandex
    /// data of a colliding identifier.
    pub fn handle(&self, op: &str, args: &Value) -> Result<Value, ServiceError> {
        if matches!(op, "search" | "artist" | "album") {
            if let Some(index) = &self.replacements {
                index.warm();
            }
        }
        self.require_operation_source(op, args)?;
        match op {
            "status" => self.status(),
            "authStart" => self.auth_start(),
            "authPoll" => self.auth_poll(),
            "logout" => self.logout_op(),
            "search" => self.search(args),
            "album" => self.album(args),
            "artist" => self.artist(args),
            "liked" => self.liked(),
            "likedPage" => self.liked_page(args),
            "likedIds" => self.liked_ids().map(|ids| json!({ "ids": ids })),
            "tracks" => self.tracks_op(args),
            "playlists" => self.playlists(),
            "playlist" => self.playlist(args),
            "like" => self.like(args),
            "lyrics" => self.lyrics(args),
            "timedLyrics" => self.timed_lyrics(args),
            "wave" => self.wave(args),
            "waveFeedback" => self.wave_feedback_op(args),
            other => Err(ServiceError::unsupported(format!(
                "unknown Yandex Music operation '{other}'"
            ))),
        }
    }

    /// Checks the source registry and the capability of one host operation.
    fn require_operation_source(&self, op: &str, args: &Value) -> Result<(), ServiceError> {
        let capability = match op {
            // Account and session operations belong to the Yandex adapter
            // itself; they have no cross-source meaning.
            "status" | "authStart" | "authPoll" | "logout" => return Ok(()),
            "search" => SourceCapability::Search,
            "album" | "artist" | "tracks" | "playlist" | "lyrics" | "timedLyrics" => {
                SourceCapability::Metadata
            }
            "liked" | "likedPage" | "likedIds" | "like" => SourceCapability::Likes,
            "playlists" => SourceCapability::Collection,
            "wave" | "waveFeedback" => SourceCapability::Radio,
            other => {
                return Err(ServiceError::unsupported(format!(
                    "unknown Yandex Music operation '{other}'"
                )))
            }
        };
        let source = args
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or(YANDEX_SOURCE);
        let descriptor = self.sources.require_capability(source, capability)?;
        if descriptor.id.as_str() != YANDEX_SOURCE {
            return Err(ServiceError::unsupported(format!(
                "source '{source}' has no music adapter yet"
            )));
        }
        Ok(())
    }

    /// Clears the stored token. Called when the module is uninstalled.
    pub fn logout(&self) {
        self.clear_tokens();
        self.streams.clear();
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
        let status = response.status();
        let retry_after = retry_after_of(&response);
        let body = response.text().map_err(|err| {
            ServiceError::network(format!("cannot read the OAuth response: {err}"))
        })?;
        let next = parse_refresh_response(status, retry_after, &body, self.now(), refresh)?;
        if let Some(tokens) = next.as_ref() {
            self.save_tokens(tokens)?;
        }
        Ok(next)
    }

    fn access_token(&self, required: bool) -> Result<Option<String>, ServiceError> {
        token_flow(
            required,
            self.now(),
            &self.refresh_lock,
            || self.load_tokens(),
            |tokens| self.refresh(tokens),
            || self.clear_session(),
        )
    }

    /// Drops the account token and every link that was signed for it.
    fn clear_session(&self) {
        self.clear_tokens();
        self.streams.clear();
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
        if !response.status().is_success() {
            let status = response.status();
            let retry_after = retry_after_of(&response);
            return Err(http_error(status, retry_after));
        }
        Ok(())
    }

    fn api_get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, ServiceError> {
        let token = self.access_token(false)?;
        let mut response = self.send_get(path, params, token.as_deref())?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let refreshed = self.force_refresh(token.as_deref().unwrap_or_default())?;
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
                .force_refresh(&token)?
                .ok_or_else(|| ServiceError::auth("the Yandex Music session has expired"))?;
            response = self.send_get(path, params, Some(&refreshed))?;
        }
        self.parse(response)
    }

    fn force_refresh(&self, stale_token: &str) -> Result<Option<String>, ServiceError> {
        force_refresh_flow(
            self.now(),
            stale_token,
            &self.refresh_lock,
            || self.load_tokens(),
            |tokens| self.refresh(tokens),
            || self.clear_session(),
        )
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
        let retry_after = retry_after_of(&response);
        let text = response
            .text()
            .map_err(|err| ServiceError::network(format!("cannot read the response: {err}")))?;

        if !status.is_success() {
            return Err(http_error(status, retry_after));
        }
        let body: Value = serde_json::from_str(&text)
            .map_err(|err| ServiceError::api(format!("invalid JSON from Yandex Music: {err}")))?;
        if let Some(error) = body.get("error").and_then(Value::as_str) {
            return Err(ServiceError::api(format!("Yandex Music: {error}")));
        }
        Ok(body.get("result").cloned().unwrap_or(body))
    }

    pub(super) fn has_yandex_session(&self) -> bool {
        self.load_tokens().is_some()
    }

    fn status(&self) -> Result<Value, ServiceError> {
        if !self.has_yandex_session() {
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
            // A successful login may switch accounts; links signed for the
            // previous session must not be served by the new one.
            self.streams.clear();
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

    /// Related artists from catalogue metadata, independent of Rotor feedback.
    pub(super) fn related_artists(&self, id: &str) -> Result<Vec<MusicArtist>, ServiceError> {
        if !valid_id(id) {
            return Err(ServiceError::new("input", "invalid artist id"));
        }
        let result = self.api_get(&format!("/artists/{id}/brief-info"), &[])?;
        Ok(search_section(&result, "similarArtists")
            .iter()
            .map(artist_from_value)
            .filter(|artist| !artist.name.is_empty() && artist.id != id)
            .take(12)
            .collect())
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

    /// Recent likes plus an evenly spaced sample of older likes for radio taste.
    pub(super) fn mix_likes(&self) -> Result<Value, ServiceError> {
        let ids = self.liked_ids()?;
        let recent = ids.len().min(150);
        let older = ids.len() - recent;
        let sample_size = older.min(150);
        let sample = ids[..recent]
            .iter()
            .cloned()
            .chain((0..sample_size).map(|index| ids[recent + index * older / sample_size].clone()))
            .collect::<Vec<_>>();
        let tracks = order_tracks(&sample, self.tracks_by_ids(&sample)?);
        Ok(json!({ "tracks": tracks, "ids": ids }))
    }

    /// Returns one page of liked tracks in a stable order.
    ///
    /// The first request takes a snapshot of the identifier list and hydrates
    /// only the requested page; later requests reuse the snapshot. `total` is
    /// the number of identifiers in the snapshot, not the number of hydrated
    /// tracks: an unavailable track still occupies its place in the library.
    fn liked_page(&self, args: &Value) -> Result<Value, ServiceError> {
        let limit = cursor::limit_from_args(args, cursor::DEFAULT_PAGE_LIMIT)
            .map_err(|message| ServiceError::new("input", message))?;
        let cursor = cursor::cursor_from_args(args)
            .map_err(|message| ServiceError::new("input", message))?;
        let page = match cursor {
            Some(cursor) => self
                .liked_pages
                .next("account", "liked", cursor, limit)
                .map_err(|error| ServiceError::new("input", error.message()))?,
            None => {
                let uid = self.current_uid()?;
                let ids = unique_ids(self.liked_short_ids(&uid)?);
                self.liked_pages.first("account", "liked", ids, limit)
            }
        };
        let tracks = if page.items.is_empty() {
            Vec::new()
        } else {
            order_tracks(&page.items, self.tracks_by_ids(&page.items)?)
        };
        Ok(json!({
            "items": tracks,
            "nextCursor": page.next_cursor,
            "total": page.total,
        }))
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

    /// Source-aware like operation. Unknown sources and sources without the
    /// likes capability are rejected instead of being sent to Yandex.
    pub fn set_like_for(&self, key: &TrackKey, liked: bool) -> Result<(), ServiceError> {
        let descriptor = self
            .sources
            .require_capability(key.source(), SourceCapability::Likes)?;
        if descriptor.id.as_str() != YANDEX_SOURCE {
            return Err(ServiceError::unsupported(format!(
                "source '{}' has no like adapter",
                key.source()
            )));
        }
        if !valid_id(key.track_id()) {
            return Err(ServiceError::new(
                "input",
                "the track identifier is invalid",
            ));
        }
        self.set_like(key.track_id(), liked)
    }

    /// Returns lyrics for a track.
    ///
    /// A found text is served from the persistent cache until the metadata of
    /// the track changes. Yandex is tried first, because it is the only source
    /// that covers the Russian catalog well and it is tied to the track id,
    /// not to a name. Generic indexes are used only when the track is an
    /// unambiguous original: a remix, live version or cover would otherwise
    /// get someone else's text. A missing text is a normal answer, not a
    /// broken player.
    pub fn lyrics(&self, args: &Value) -> Result<Value, ServiceError> {
        let request = LyricsRequest::parse(args)?;
        let basis = request.basis();
        let key = request.key();
        if let Some(cache) = self.lyrics_cache.as_ref() {
            if let Some(cached) = cache.plain(&key, &basis) {
                let source = cached.source.as_deref().unwrap_or_default();
                if source.is_empty() || self.plain_source_enabled(source) {
                    return Ok(lyrics_result(
                        &request.track_id,
                        source,
                        cached.text.unwrap_or_default(),
                        cached.note,
                    ));
                }
            }
        }
        let result = self.fetch_lyrics(&request)?;
        if let Some(cache) = self.lyrics_cache.as_ref() {
            // A negative answer is worth remembering only when a provider was
            // actually asked. With every public provider switched off, a track
            // of another source has no one to answer, and a cached "nothing"
            // would hide the lyrics for an hour after the provider is back.
            let asked = request.source == YANDEX_SOURCE || !self.public_lyrics_order().is_empty();
            if asked {
                cache.store_plain(
                    &key,
                    &basis,
                    result.get("source").and_then(Value::as_str),
                    result.get("text").and_then(Value::as_str),
                    result.get("note").and_then(Value::as_str),
                );
            }
        }
        Ok(result)
    }

    /// Checks whether a cached text still belongs to an enabled provider.
    fn plain_source_enabled(&self, source: &str) -> bool {
        source == "yandex" || self.public_lyrics_order().contains(&source)
    }

    fn fetch_lyrics(&self, request: &LyricsRequest) -> Result<Value, ServiceError> {
        let track_id = request.track_id.as_str();
        let title = request.title.as_str();
        let artist = request.artist.as_str();
        let album = request.album.as_deref();
        let duration_ms = request.duration_ms;

        // The signed endpoint is keyed by id, so its text belongs to this very
        // track even when its title is a remix or a live recording. A track of
        // another source has no Yandex id: only the name based providers can
        // answer for it.
        if request.source == YANDEX_SOURCE {
            if let Ok(Some(text)) = self.yandex_lyrics(track_id) {
                return Ok(lyrics_result(track_id, "yandex", text, None));
            }
        }

        // A short preview or an edited version cannot be told apart in a
        // name-based index. It is better to show no text than a wrong one.
        let versioned = !lyrics_version_words(title).is_empty()
            || album
                .map(|value| !lyrics_version_words(value).is_empty())
                .unwrap_or(false)
            || duration_ms.is_some_and(|value| value < 15_000);
        if versioned || title.is_empty() {
            return Ok(lyrics_result(track_id, "", String::new(), None));
        }

        for provider in self.public_lyrics_order() {
            let found = match provider {
                "lyricsovh" => self
                    .lyrics_ovh(title, artist)
                    .ok()
                    .flatten()
                    .map(|text| ("lyricsovh", text)),
                "genius" => self
                    .genius_lyrics(title, artist, album, duration_ms)
                    .ok()
                    .flatten()
                    .map(|text| ("genius", text)),
                _ => None,
            };
            if let Some((source, text)) = found {
                return Ok(lyrics_result(track_id, source, text, None));
            }
        }

        // Source failures are not user-facing: the interface shows its normal
        // "no lyrics" state instead of an HTTP status from a third-party site.
        Ok(lyrics_result(track_id, "", String::new(), None))
    }

    /// Returns time-coded lyrics for the karaoke mode.
    ///
    /// A found answer is served from the persistent cache until the metadata
    /// of the track changes. Only sources that provide real timings are used
    /// here: Better Lyrics (TTML syllables, QQ QRC words, Kugou LRC lines) and
    /// LRCLIB (LRC lines). A plain text is never turned into fake karaoke.
    pub fn timed_lyrics(&self, args: &Value) -> Result<Value, ServiceError> {
        let request = LyricsRequest::parse(args)?;
        let basis = request.basis();
        let key = request.key();
        if let Some(cache) = self.lyrics_cache.as_ref() {
            if let Some(cached) = cache.timed(&key, &basis) {
                return Ok(match cached.source {
                    Some(source) if !cached.lines.is_empty() => json!({
                        "trackId": request.track_id,
                        "source": source,
                        "lines": cached.lines,
                    }),
                    _ => timed_empty(&request.track_id),
                });
            }
        }
        let result = self.fetch_timed_lyrics(&request)?;
        if let Some(cache) = self.lyrics_cache.as_ref() {
            let source = result.get("source").and_then(Value::as_str);
            let lines: Vec<TimedLine> = result
                .get("lines")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default();
            cache.store_timed(&key, &basis, source, &lines);
        }
        Ok(result)
    }

    fn fetch_timed_lyrics(&self, request: &LyricsRequest) -> Result<Value, ServiceError> {
        let track_id = request.track_id.as_str();
        let title = request.title.as_str();
        let artist = request.artist.as_str();
        let album = request.album.as_deref();
        let duration_ms = request.duration_ms;
        let empty = timed_empty(track_id);

        let versioned = !lyrics_version_words(title).is_empty()
            || album
                .map(|value| !lyrics_version_words(value).is_empty())
                .unwrap_or(false)
            || duration_ms.is_some_and(|value| value < 15_000);
        if title.is_empty() || artist.is_empty() || versioned {
            return Ok(empty);
        }
        let seconds = duration_ms.map(|value| (value / 1000).clamp(1, 3600));

        if let Some((text, score)) =
            self.better_lyrics_get("/getLyrics", title, artist, album, seconds)
        {
            if score.map(|value| value >= MIN_SYNC_SCORE).unwrap_or(true) {
                let lines = parse_ttml_lyrics(&text);
                if validate_timed_lines(&lines, duration_ms) {
                    return Ok(json!({
                        "trackId": track_id,
                        "source": "betterlyrics",
                        "lines": lines,
                    }));
                }
            }
        }
        if let Some((text, _)) =
            self.better_lyrics_get("/qq/getLyrics", title, artist, album, seconds)
        {
            let lines = parse_qrc_lyrics(&text);
            if validate_timed_lines(&lines, duration_ms) {
                return Ok(json!({
                    "trackId": track_id,
                    "source": "betterlyrics",
                    "lines": lines,
                }));
            }
        }
        if let Some((text, _)) =
            self.better_lyrics_get("/kugou/getLyrics", title, artist, album, seconds)
        {
            let lines = parse_lrc_lyrics(&text);
            if validate_timed_lines(&lines, duration_ms) {
                return Ok(json!({
                    "trackId": track_id,
                    "source": "betterlyrics",
                    "lines": lines,
                }));
            }
        }

        if let Some(result) = self.unison_timed(track_id, title, artist, album, duration_ms) {
            return Ok(result);
        }

        if let Some(record) = self.lrclib_record(title, artist, album, seconds) {
            let record_title = record
                .get("trackName")
                .or_else(|| record.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let record_artist = record
                .get("artistName")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let record_album = record.get("albumName").and_then(Value::as_str);
            let record_duration = record.get("duration").and_then(Value::as_f64);
            let matches = !lyrics_title_matches(record_title, title)
                || !lyrics_artist_matches(artist, record_artist)
                || record.get("instrumental").and_then(Value::as_bool) == Some(true)
                || record_album
                    .map(|value| !lyrics_album_matches(value, album.unwrap_or(value)))
                    .unwrap_or(false)
                || record_duration
                    .zip(duration_ms)
                    .map(|(value, expected)| ((value * 1000.0) - expected as f64).abs() > 3_000.0)
                    .unwrap_or(false);
            if !matches {
                if let Some(file) = record.get("lyricsfile").and_then(Value::as_str) {
                    let lines = parse_lyricsfile_lyrics(file);
                    if validate_timed_lines(&lines, duration_ms) {
                        return Ok(json!({
                            "trackId": track_id,
                            "source": "lrclib",
                            "lines": lines,
                        }));
                    }
                }
                if let Some(lrc) = record.get("syncedLyrics").and_then(Value::as_str) {
                    let lines = parse_lrc_lyrics(lrc);
                    if validate_timed_lines(&lines, duration_ms) {
                        return Ok(json!({
                            "trackId": track_id,
                            "source": "lrclib",
                            "lines": lines,
                        }));
                    }
                }
            }
        }

        Ok(empty)
    }

    /// Reads a Better Lyrics provider. Cached answers need no API key; a 401
    /// or 429 simply means this provider has nothing for the track right now.
    fn better_lyrics_get(
        &self,
        path: &str,
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration: Option<i64>,
    ) -> Option<(String, Option<f64>)> {
        let mut probe = self.meters.start("betterlyrics");
        let mut params = vec![("s", title.to_string()), ("a", artist.to_string())];
        if let Some(album) = album {
            params.push(("al", album.to_string()));
        }
        if let Some(duration) = duration {
            params.push(("d", duration.to_string()));
        }
        let response = match self
            .client
            .get(format!("{BETTER_LYRICS_BASE}{path}"))
            .query(&params)
            .header("User-Agent", LYRICS_USER_AGENT)
            .send()
        {
            Ok(response) => response,
            Err(_) => {
                probe.finish(ProviderOutcome::Unavailable);
                return None;
            }
        };
        let status = response.status();
        if !status.is_success() {
            probe.finish(if status == StatusCode::TOO_MANY_REQUESTS {
                ProviderOutcome::RateLimited
            } else {
                ProviderOutcome::Empty
            });
            return None;
        }
        let body: Value = match response.json() {
            Ok(body) => body,
            Err(_) => {
                probe.finish(ProviderOutcome::Error);
                return None;
            }
        };
        let text = match body
            .get("ttml")
            .or_else(|| body.get("lyrics"))
            .and_then(Value::as_str)
        {
            Some(text) => text,
            None => {
                probe.finish(ProviderOutcome::Empty);
                return None;
            }
        };
        let score = body.get("score").and_then(Value::as_f64);
        if text.trim().is_empty() {
            probe.finish(ProviderOutcome::Empty);
            return None;
        }
        probe.finish(ProviderOutcome::Success);
        Some((text.to_string(), score))
    }

    /// Reads one LRCLIB record. Metadata is checked before its LRC is used.
    fn lrclib_record(
        &self,
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration: Option<i64>,
    ) -> Option<Value> {
        let mut probe = self.meters.start("lrclib");
        let mut params = vec![
            ("track_name", title.to_string()),
            ("artist_name", artist.to_string()),
        ];
        if let Some(album) = album {
            params.push(("album_name", album.to_string()));
        }
        if let Some(duration) = duration {
            params.push(("duration", duration.to_string()));
        }
        let response = match self
            .client
            .get(format!("{LRCLIB_BASE}/api/get"))
            .query(&params)
            .header("User-Agent", LYRICS_USER_AGENT)
            .send()
        {
            Ok(response) => response,
            Err(_) => {
                probe.finish(ProviderOutcome::Unavailable);
                return None;
            }
        };
        let status = response.status();
        if !status.is_success() {
            probe.finish(if status == StatusCode::TOO_MANY_REQUESTS {
                ProviderOutcome::RateLimited
            } else {
                ProviderOutcome::Empty
            });
            return None;
        }
        let body = match response.json() {
            Ok(body) => body,
            Err(_) => {
                probe.finish(ProviderOutcome::Error);
                return None;
            }
        };
        probe.finish(ProviderOutcome::Success);
        Some(body)
    }

    /// Reads a community-synced version from Unison. Its license requires
    /// crediting both Unison and the submitter, so a result without both links
    /// is rejected instead of being shown without attribution.
    fn unison_timed(
        &self,
        track_id: &str,
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration_ms: Option<i64>,
    ) -> Option<Value> {
        let mut probe = self.meters.start("unison");
        let mut params = vec![("song", title.to_string()), ("artist", artist.to_string())];
        if let Some(album) = album {
            params.push(("album", album.to_string()));
        }
        if let Some(duration) = duration_ms {
            params.push(("duration", (duration / 1000).to_string()));
        }
        let response = match self
            .client
            .get(format!("{UNISON_BASE}/lyrics"))
            .query(&params)
            .header("User-Agent", LYRICS_USER_AGENT)
            .send()
        {
            Ok(response) => response,
            Err(_) => {
                probe.finish(ProviderOutcome::Unavailable);
                return None;
            }
        };
        let status = response.status();
        if !status.is_success() {
            probe.finish(if status == StatusCode::TOO_MANY_REQUESTS {
                ProviderOutcome::RateLimited
            } else {
                ProviderOutcome::Empty
            });
            return None;
        }
        let body: Value = match response.json() {
            Ok(body) => body,
            Err(_) => {
                probe.finish(ProviderOutcome::Error);
                return None;
            }
        };
        if body.get("success").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let data = body.get("data")?;
        let song = data.get("song").and_then(Value::as_str).unwrap_or_default();
        let artist_name = data
            .get("artist")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !lyrics_title_matches(song, title) || !lyrics_artist_matches(artist, artist_name) {
            return None;
        }
        if let (Some(record_album), Some(requested)) =
            (data.get("album").and_then(Value::as_str), album)
        {
            if !lyrics_album_matches(record_album, requested) {
                return None;
            }
        }
        let format = data.get("format").and_then(Value::as_str)?;
        if format == "plain" {
            return None;
        }
        let text = data.get("lyrics").and_then(Value::as_str)?;
        let lines = if format == "ttml" {
            parse_ttml_lyrics(text)
        } else {
            parse_lrc_lyrics(text)
        };
        if !validate_timed_lines(&lines, duration_ms) {
            return None;
        }
        let submitter = data.get("submitter")?;
        let submitter_name = submitter.get("displayName").and_then(Value::as_str)?;
        let submitter_key = submitter.get("keyId").and_then(Value::as_str)?;
        let video_id = data.get("videoId").and_then(Value::as_str)?;
        probe.finish(ProviderOutcome::Success);
        Some(json!({
            "trackId": track_id,
            "source": "unison",
            "lines": lines,
            "creditUrl": format!("{UNISON_BASE}/song/{video_id}"),
            "submitterLabel": submitter_name,
            "submitterUrl": format!("{UNISON_BASE}/curator/{submitter_key}"),
        }))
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
        let mut probe = self.meters.start("yandex");
        let (timestamp, sign) = lyrics_sign(&numeric);
        let path = format!("/tracks/{numeric}/lyrics");
        let params = [
            ("format", "TEXT".to_string()),
            ("timeStamp", timestamp.to_string()),
            ("sign", sign),
        ];
        let mut response = match self.send_lyrics_get(&path, &params, &token) {
            Ok(response) => response,
            Err(err) => {
                probe.finish(ProviderOutcome::Unavailable);
                return Err(err);
            }
        };
        if response.status() == StatusCode::UNAUTHORIZED {
            let Some(refreshed) = self.force_refresh(&token)? else {
                return Ok(None);
            };
            response = match self.send_lyrics_get(&path, &params, &refreshed) {
                Ok(response) => response,
                Err(err) => {
                    probe.finish(ProviderOutcome::Unavailable);
                    return Err(err);
                }
            };
        }
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            probe.finish(ProviderOutcome::RateLimited);
            return Ok(None);
        }
        if !status.is_success() {
            probe.finish(ProviderOutcome::Error);
            return Err(ServiceError::api(format!(
                "Yandex Music returned HTTP {}",
                status.as_u16()
            )));
        }
        let body: Value = match response.json() {
            Ok(body) => body,
            Err(err) => {
                probe.finish(ProviderOutcome::Error);
                return Err(ServiceError::api(format!(
                    "invalid Yandex lyrics response: {err}"
                )));
            }
        };
        if let Some(url) = body
            .pointer("/result/downloadUrl")
            .and_then(Value::as_str)
            .filter(|url| url.starts_with("https://"))
        {
            let page = match self
                .client
                .get(url)
                .header("User-Agent", "Mozilla/5.0")
                .send()
            {
                Ok(page) => page,
                Err(err) => {
                    probe.finish(ProviderOutcome::Unavailable);
                    return Err(ServiceError::network(format!(
                        "cannot download lyrics: {err}"
                    )));
                }
            };
            if page.status().is_success() {
                let text = match page.text() {
                    Ok(text) => text,
                    Err(err) => {
                        probe.finish(ProviderOutcome::Unavailable);
                        return Err(ServiceError::network(format!("cannot read lyrics: {err}")));
                    }
                };
                let text = normalize_lyrics(&text);
                probe.finish(if text.is_some() {
                    ProviderOutcome::Success
                } else {
                    ProviderOutcome::Empty
                });
                return Ok(text);
            }
        }
        let text = extract_lyrics(&body, 0).and_then(|text| normalize_lyrics(&text));
        probe.finish(if text.is_some() {
            ProviderOutcome::Success
        } else {
            ProviderOutcome::Empty
        });
        Ok(text)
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
        let mut probe = self.meters.start("lyricsovh");
        if title.is_empty() || artist.is_empty() {
            return Ok(None);
        }
        let url = lyrics_ovh_url(title, artist)?;
        let response = match self
            .client
            .get(url)
            .header("User-Agent", "Mozilla/5.0")
            .send()
        {
            Ok(response) => response,
            Err(err) => {
                probe.finish(ProviderOutcome::Unavailable);
                return Err(ServiceError::network(format!(
                    "cannot reach lyrics.ovh: {err}"
                )));
            }
        };
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            probe.finish(ProviderOutcome::RateLimited);
            return Ok(None);
        }
        if !status.is_success() {
            probe.finish(ProviderOutcome::Error);
            return Err(ServiceError::api(format!(
                "lyrics.ovh returned HTTP {}",
                status.as_u16()
            )));
        }
        let body: Value = match response.json() {
            Ok(body) => body,
            Err(err) => {
                probe.finish(ProviderOutcome::Error);
                return Err(ServiceError::api(format!(
                    "invalid lyrics.ovh response: {err}"
                )));
            }
        };
        let text = body
            .get("lyrics")
            .and_then(Value::as_str)
            .and_then(normalize_lyrics);
        probe.finish(if text.is_some() {
            ProviderOutcome::Success
        } else {
            ProviderOutcome::Empty
        });
        Ok(text)
    }

    /// Searches Genius and reads the lyrics of a result that matches the track.
    ///
    /// Genius is the last source, so it is allowed to spend one extra search
    /// when the first query finds nothing. Search results mix covers,
    /// translations and edited versions, so a hit is accepted only when its
    /// artist, title and version markers agree with the playing track. The
    /// first title-only hit is never used blindly.
    fn genius_lyrics(
        &self,
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration_ms: Option<i64>,
    ) -> Result<Option<String>, ServiceError> {
        let mut probe = self.meters.start("genius");
        let queries = genius_queries(title, artist, album);
        if queries.is_empty() {
            return Ok(None);
        }

        let mut candidates = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for query in queries {
            let songs = match self.genius_search(&query, title, artist) {
                Ok(songs) => songs,
                Err(err) => {
                    probe.finish(ProviderOutcome::Unavailable);
                    return Err(err);
                }
            };
            for song in songs {
                let key = song
                    .get("id")
                    .and_then(Value::as_i64)
                    .map(|id| id.to_string())
                    .or_else(|| song.get("url").and_then(Value::as_str).map(str::to_string));
                if let Some(key) = key {
                    if !seen.insert(key) {
                        continue;
                    }
                }
                candidates.push(song);
                if candidates.len() >= MAX_GENIUS_CANDIDATES {
                    break;
                }
            }
            if candidates.len() >= MAX_GENIUS_CANDIDATES {
                break;
            }
        }

        for song in &candidates {
            if !self.genius_metadata_matches(song, album, duration_ms) {
                continue;
            }
            if let Some(text) = self.genius_song_page(song) {
                probe.finish(ProviderOutcome::Success);
                return Ok(Some(text));
            }
        }
        Ok(None)
    }

    /// Runs one public Genius search and returns every acceptable song hit.
    fn genius_search(
        &self,
        query: &str,
        title: &str,
        artist: &str,
    ) -> Result<Vec<Value>, ServiceError> {
        let url = genius_search_url(query)?;
        let response = genius::get(&url).map_err(ServiceError::network)?;
        if !response.is_success() {
            return Ok(Vec::new());
        }
        let body: Value = serde_json::from_str(&response.body)
            .map_err(|err| ServiceError::api(format!("invalid Genius response: {err}")))?;
        Ok(genius_song_candidates(&body, title, artist)
            .into_iter()
            .cloned()
            .collect())
    }

    /// Checks the release metadata that a search hit does not carry.
    ///
    /// The public song endpoint does not include a duration for every song.
    /// A missing field leaves the check undecided rather than rejecting an
    /// otherwise matching song; a present mismatch rejects it.
    fn genius_metadata_matches(
        &self,
        song: &Value,
        album: Option<&str>,
        duration_ms: Option<i64>,
    ) -> bool {
        if album.is_none() && duration_ms.is_none() {
            return true;
        }
        let Some(song_id) = song.get("id").and_then(Value::as_i64) else {
            return true;
        };
        let Some(detail) = self.genius_song_detail(song_id) else {
            return true;
        };
        if let (Some(album), Some(found)) = (
            album,
            detail
                .pointer("/response/song/album/name")
                .and_then(Value::as_str),
        ) {
            if !lyrics_album_matches(album, found) {
                return false;
            }
        }
        if let (Some(expected), Some(actual)) = (
            duration_ms,
            detail
                .pointer("/response/song/duration")
                .and_then(Value::as_i64),
        ) {
            if !lyrics_duration_matches(expected, actual) {
                return false;
            }
        }
        true
    }

    /// Best-effort Genius song details. A failed lookup leaves the metadata
    /// check undecided rather than rejecting an otherwise matching song.
    fn genius_song_detail(&self, song_id: i64) -> Option<Value> {
        let url = format!("https://genius.com/api/songs/{song_id}");
        let response = genius::get(&url).ok()?;
        if !response.is_success() {
            return None;
        }
        serde_json::from_str(&response.body).ok()
    }

    /// Fetches the song page and extracts its lyric blocks.
    fn genius_song_page(&self, song: &Value) -> Option<String> {
        let url = song.get("url").and_then(Value::as_str)?;
        if !(url.starts_with("https://genius.com/") || url.starts_with("https://www.genius.com/")) {
            return None;
        }
        let response = genius::get(url).ok()?;
        if !response.is_success() {
            return None;
        }
        genius_lyrics_from_html(&response.body)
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

        let response =
            self.client.get(info_url).send().map_err(|err| {
                ServiceError::network(format!("cannot download the track: {err}"))
            })?;
        let status = response.status();
        let retry_after = retry_after_of(&response);
        if !status.is_success() {
            return Err(http_error(status, retry_after));
        }
        let xml = response
            .text()
            .map_err(|err| ServiceError::network(format!("cannot read the track: {err}")))?;

        let url = signed_stream_url(&xml)
            .ok_or_else(|| ServiceError::api("invalid audio server response"))?;
        Ok((url, preview))
    }

    /// Returns a playable link for a source-local track key.
    ///
    /// The cache and the single-flight slot live here, next to the signature
    /// code, so the player only sees a prepared link and never a partially
    /// resolved one. The key contains the source: an identifier that means one
    /// recording in Yandex and another in a future source is never shared.
    ///
    /// The registry is the single place that decides whether a source is known
    /// and whether it can play streams. An unknown source is rejected with
    /// `unsupported`; it is never rewritten to `yandex`.
    pub fn stream_url_cached(
        &self,
        key: &TrackKey,
        force: bool,
    ) -> Result<PreparedStream, ServiceError> {
        let descriptor = self
            .sources
            .require_capability(key.source(), SourceCapability::Stream)?;
        if let Some(feed) = super::replacements::Feed::for_source(descriptor.id.as_str()) {
            let index = self.replacements.as_ref().ok_or_else(|| {
                ServiceError::unsupported("community recording index is disabled")
            })?;
            return self
                .streams
                .resolve(key, force, || index.prepare(feed, key.track_id(), force));
        }
        if descriptor.id.as_str() == LOCAL_SOURCE {
            let provider = self.local_streams().ok_or_else(|| {
                ServiceError::new("internal", "the local library is not available")
            })?;
            // The local adapter performs its own identifier validation and
            // availability check. Everything below this point is Yandex-only,
            // so a missing local file can never be resolved through the cloud
            // account.
            return self
                .streams
                .resolve(key, force, || provider.prepare_stream(key.track_id()));
        }
        if descriptor.id.as_str() == super::audius::SOURCE {
            return self
                .streams
                .resolve(key, force, || super::audius::prepare(key.track_id()));
        }
        if descriptor.id.as_str() == super::source::DRIVEMUSIC_SOURCE {
            return self.streams.resolve(key, force, || {
                self.drivemusic.prepare_stream(key.track_id(), force)
            });
        }
        if descriptor.id.as_str() == HITMOZ_SOURCE {
            let service = self.hitmoz().ok_or_else(|| {
                ServiceError::new("internal", "the HitMoz catalogue is not available")
            })?;
            // The catalogue answers with the files of its delivery network.
            // The adapter confirms that a file is a whole recording before it
            // becomes a playable link. A forced resolve is how the player
            // replaces a link that stopped working, so the stored link is
            // skipped too.
            return self
                .streams
                .resolve(key, force, || service.prepare_stream(key.track_id(), force));
        }
        if descriptor.id.as_str() != YANDEX_SOURCE {
            // A descriptor without an adapter branch is a programming error:
            // registering a source must be paired with its implementation.
            return Err(ServiceError::unsupported(format!(
                "source '{}' has no stream adapter",
                key.source()
            )));
        }
        if !valid_id(key.track_id()) {
            return Err(ServiceError::new(
                "input",
                "the track identifier is invalid",
            ));
        }
        self.streams.resolve(key, force, || {
            let (url, preview) = self.stream_url(key.track_id())?;
            Ok(PreparedStream { url, preview })
        })
    }
}

impl StreamResolver for MusicService {
    fn resolve_stream(&self, key: &TrackKey, force: bool) -> Result<PreparedStream, ServiceError> {
        self.stream_url_cached(key, force)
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

/// Converts a non-success HTTP response into the shared error shape.
fn http_error(status: StatusCode, retry_after: Option<Duration>) -> ServiceError {
    if status == StatusCode::UNAUTHORIZED {
        return ServiceError::auth("the Yandex Music token is not valid")
            .with_status(status)
            .with_retry_after(retry_after);
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        return ServiceError::new(
            "rate_limit",
            "Yandex Music is rate limiting requests, try again later",
        )
        .with_status(status)
        .with_retry_after(retry_after);
    }
    ServiceError::api(format!("Yandex Music returned HTTP {}", status.as_u16()))
        .with_status(status)
        .with_retry_after(retry_after)
}

/// Reads and caps a numeric `Retry-After` header.
fn retry_after_of(response: &Response) -> Option<Duration> {
    let value = response.headers().get(reqwest::header::RETRY_AFTER)?;
    parse_retry_after(value.to_str().ok())
}

fn parse_retry_after(value: Option<&str>) -> Option<Duration> {
    let seconds = value?.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER))
}

/// Parses the OAuth token endpoint answer.
///
/// A temporary 5xx or 429 is an error and must reach the caller, because the
/// caller keeps the current token in that case. Only a definitive rejection
/// (`invalid_grant` / `invalid_token`) returns `Ok(None)`, which clears the
/// stored session. This distinction prevents a flaky OAuth server from
/// logging the listener out.
fn parse_refresh_response(
    status: StatusCode,
    retry_after: Option<Duration>,
    body: &str,
    now: i64,
    previous_refresh: &str,
) -> Result<Option<TokenSet>, ServiceError> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(ServiceError::new(
            "rate_limit",
            "Yandex OAuth is rate limiting requests, try again later",
        )
        .with_status(status)
        .with_retry_after(retry_after));
    }
    if status.is_server_error() {
        return Err(
            ServiceError::api(format!("Yandex OAuth returned HTTP {}", status.as_u16()))
                .with_status(status)
                .with_retry_after(retry_after),
        );
    }
    let parsed: Value = serde_json::from_str(body).map_err(|err| {
        ServiceError::api(format!("invalid OAuth response: {err}")).with_status(status)
    })?;
    if status.is_success() {
        let Some(access) = parsed.get("access_token").and_then(Value::as_str) else {
            return Err(
                ServiceError::api("the OAuth response has no access token").with_status(status)
            );
        };
        return Ok(Some(TokenSet {
            access_token: access.to_string(),
            refresh_token: parsed
                .get("refresh_token")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| Some(previous_refresh.to_string())),
            expires_at: now
                + parsed
                    .get("expires_in")
                    .and_then(Value::as_i64)
                    .unwrap_or(3600),
        }));
    }
    let error = parsed.get("error").and_then(Value::as_str);
    if matches!(error, Some("invalid_grant") | Some("invalid_token")) {
        return Ok(None);
    }
    Err(
        ServiceError::api(format!("Yandex OAuth returned HTTP {}", status.as_u16()))
            .with_status(status)
            .with_retry_after(retry_after),
    )
}

/// Shared token access path with a double-checked refresh lock.
///
/// The first check avoids taking the lock while the token is valid. The second
/// one, after the lock, notices that another request already refreshed the
/// token, so concurrent callers rotate it only once.
fn token_flow<L, R, C>(
    required: bool,
    now: i64,
    lock: &Mutex<()>,
    load: L,
    refresh: R,
    clear: C,
) -> Result<Option<String>, ServiceError>
where
    L: Fn() -> Option<TokenSet>,
    R: Fn(&TokenSet) -> Result<Option<TokenSet>, ServiceError>,
    C: FnOnce(),
{
    let Some(tokens) = load() else {
        return if required {
            Err(ServiceError::auth(
                "connect your Yandex Music account first",
            ))
        } else {
            Ok(None)
        };
    };
    if tokens.expires_at > now + 60 {
        return Ok(Some(tokens.access_token));
    }
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(tokens) = load() else {
        return if required {
            Err(ServiceError::auth(
                "connect your Yandex Music account first",
            ))
        } else {
            Ok(None)
        };
    };
    if tokens.expires_at > now + 60 {
        return Ok(Some(tokens.access_token));
    }
    match refresh(&tokens) {
        Ok(Some(next)) => Ok(Some(next.access_token)),
        Ok(None) => {
            clear();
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

/// Refreshes a token that the API has just rejected with 401.
///
/// Another request may have refreshed it while this one was waiting for the
/// lock; in that case the newer token is returned without a second rotation.
fn force_refresh_flow<L, R, C>(
    now: i64,
    stale_token: &str,
    lock: &Mutex<()>,
    load: L,
    refresh: R,
    clear: C,
) -> Result<Option<String>, ServiceError>
where
    L: Fn() -> Option<TokenSet>,
    R: Fn(&TokenSet) -> Result<Option<TokenSet>, ServiceError>,
    C: FnOnce(),
{
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(tokens) = load() else {
        return Ok(None);
    };
    if tokens.access_token != stale_token && tokens.expires_at > now + 60 {
        return Ok(Some(tokens.access_token));
    }
    match refresh(&tokens) {
        Ok(Some(next)) => Ok(Some(next.access_token)),
        Ok(None) => {
            clear();
            Ok(None)
        }
        Err(err) => Err(err),
    }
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

fn timed_empty(track_id: &str) -> Value {
    json!({ "trackId": track_id, "source": Value::Null, "lines": [] })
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

/// The source of a lyrics request.
///
/// Yandex is the default: the endpoint of the account is keyed by the track
/// id of that account. A track of another source has no such id, so only the
/// name based providers can answer for it.
fn lyrics_source(args: &Value) -> &str {
    args.get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(YANDEX_SOURCE)
}

/// One parsed lyrics request of the window.
struct LyricsRequest {
    track_id: String,
    source: String,
    title: String,
    artist: String,
    album: Option<String>,
    duration_ms: Option<i64>,
}

impl LyricsRequest {
    fn parse(args: &Value) -> Result<Self, ServiceError> {
        let track_id = require_id(args, "trackId")?;
        let source = lyrics_source(args).to_string();
        let query = lyrics_query(
            args.get("title")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            args.get("artist")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let album = args
            .get("album")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let duration_ms = args
            .get("durationMs")
            .and_then(Value::as_i64)
            .filter(|value| *value > 0);
        Ok(Self {
            track_id,
            source,
            title: query.title,
            artist: query.artist,
            album,
            duration_ms,
        })
    }

    fn basis(&self) -> LyricsBasis {
        LyricsBasis::new(
            self.title.clone(),
            self.artist.clone(),
            self.album.clone(),
            self.duration_ms,
        )
    }

    fn key(&self) -> String {
        LyricsCache::key(&self.source, &self.track_id)
    }
}

/// The metadata a lyrics provider is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LyricsQuery {
    /// The name of the track without the markers of the site it came from.
    title: String,
    /// The artist to search with: the tag, or the name from the title line.
    artist: String,
}

/// Separates the parts of a title line.
///
/// A file downloaded from a site often carries the whole line in the title
/// tag: "Artist - Title (site)". The artist tag is then empty and the title
/// carries a marker that no index knows, so the text of the track is not
/// found. The tag is the truth about the artist; the line is only read when
/// the tag says nothing.
fn lyrics_query(title: &str, artist: &str) -> LyricsQuery {
    let tagged = artist.trim();
    let mut name = title.trim();
    let mut artist = tagged.to_string();
    if artist.is_empty() {
        if let Some((left, right)) = name.split_once(" - ") {
            let (left, right) = (left.trim(), right.trim());
            if is_artist_name(left) && !right.is_empty() {
                artist = left.to_string();
                name = right;
            }
        }
    } else if let Some(rest) = name
        .strip_prefix(tagged)
        .and_then(|rest| rest.strip_prefix(" - "))
    {
        // The tag and the line name the same artist: the line repeats it.
        name = rest.trim();
    }
    LyricsQuery {
        title: strip_site_marker(name),
        artist,
    }
}

/// A name that can be the artist of a title line: a few words, no brackets.
fn is_artist_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && !value.contains(['(', ')', '[', ']'])
        && value.split_whitespace().count() <= 5
}

/// Drops the marker of the site a file came from.
///
/// "ало я в мясо (hitmos.fm)" is searched as "ало я в мясо". A version
/// marker stays: the text of another version would be the wrong text.
fn strip_site_marker(title: &str) -> String {
    let trimmed = title.trim();
    let Some(open) = trimmed.rfind(['(', '[']) else {
        return trimmed.to_string();
    };
    let last = trimmed.chars().next_back().unwrap_or_default();
    if last != ')' && last != ']' {
        return trimmed.to_string();
    }
    let marker = trimmed[open + 1..trimmed.len() - 1].trim();
    if marker.is_empty() || !lyrics_version_words(marker).is_empty() {
        return trimmed.to_string();
    }
    if is_site_marker(marker) {
        return trimmed[..open].trim_end().to_string();
    }
    trimmed.to_string()
}

/// True when a bracket group names the source of the file and not the
/// recording itself.
fn is_site_marker(marker: &str) -> bool {
    let lowered = marker.to_lowercase();
    if SITE_MARKERS.contains(&lowered.as_str()) {
        return true;
    }
    match lowered.rsplit('.').next() {
        Some(suffix) => SITE_SUFFIXES.contains(&suffix),
        None => false,
    }
}

/// Builds the public Genius search URL.
fn genius_search_url(query: &str) -> Result<String, ServiceError> {
    let mut url = reqwest::Url::parse("https://genius.com/api/search/multi")
        .map_err(|err| ServiceError::network(format!("invalid Genius URL: {err}")))?;
    url.query_pairs_mut().append_pair("q", query);
    Ok(url.to_string())
}

/// Search queries for Genius, most specific first.
///
/// The release name is only tried when the artist-and-title query found
/// nothing: it helps with same-name songs, but it also adds noise for tracks
/// whose release title differs from the one Yandex reports.
fn genius_queries(title: &str, artist: &str, album: Option<&str>) -> Vec<String> {
    let primary = artist
        .split([',', '/', '&', ';'])
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| artist.trim());
    let title = title.trim();
    if title.is_empty() || primary.is_empty() {
        return Vec::new();
    }
    let mut queries = vec![join_query(&[title, primary])];
    if let Some(album) = album.map(str::trim).filter(|value| !value.is_empty()) {
        let with_album = join_query(&[title, primary, album]);
        if !queries.contains(&with_album) {
            queries.push(with_album);
        }
    }
    queries
}

fn join_query(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Selects all search hits that can still be the requested recording.
///
/// The public multi-search response puts the type on the hit (`type: "song"`)
/// and the underscore-prefixed type in the result (`_type: "song"`); older
/// shapes used `result.type`. Accept all three so a response change does not
/// silently disable the fallback again.
fn genius_song_candidates<'a>(body: &'a Value, title: &str, artist: &str) -> Vec<&'a Value> {
    let mut songs = Vec::new();
    let mut seen = std::collections::HashSet::new();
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
            let kind = hit
                .get("type")
                .and_then(Value::as_str)
                .or_else(|| result.get("_type").and_then(Value::as_str))
                .or_else(|| result.get("type").and_then(Value::as_str));
            if kind != Some("song") {
                continue;
            }
            if result
                .get("instrumental")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || result
                    .get("hidden")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                continue;
            }
            if let Some(state) = result.get("lyrics_state").and_then(Value::as_str) {
                if state != "complete" {
                    continue;
                }
            }
            let candidate_artist = result
                .get("primary_artist_names")
                .or_else(|| result.get("artist_names"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(candidate_title) = result.get("title").and_then(Value::as_str) else {
                continue;
            };
            if !lyrics_artist_matches(artist, candidate_artist)
                || !lyrics_title_matches(title, candidate_title)
            {
                continue;
            }
            if let Some(id) = result.get("id").and_then(Value::as_i64) {
                if !seen.insert(id) {
                    continue;
                }
            }
            songs.push(result);
        }
    }
    songs
}

/// Markers that turn a song into a different recording of the same name.
const LYRICS_VERSION_WORDS: &[&str] = &[
    "remix",
    "live",
    "cover",
    "acoustic",
    "karaoke",
    "instrumental",
    "demo",
    "edit",
    "mix",
    "version",
    "unplugged",
    "tribute",
    "parody",
    "sped",
    "slowed",
    "remaster",
    "remastered",
    "extended",
    "radio",
    "session",
    "performance",
    "çeviri",
    "ceviri",
    "traduction",
    "translation",
    "rework",
    "bootleg",
    "mashup",
];

/// Markers that name the place a file came from. They say nothing about
/// the recording, so they are dropped before a text is searched.
const SITE_MARKERS: &[&str] = &[
    "youtube",
    "yt",
    "official video",
    "official audio",
    "audio",
    "video",
    "lyrics",
    "lyric video",
    "hd",
    "full hd",
    "4k",
    "mp3",
    "320kbps",
    "webrip",
    "visualizer",
    "hq",
];

/// Endings of the domains a file can come from. A bracket group that ends
/// with one of them names the site and not the recording.
const SITE_SUFFIXES: &[&str] = &[
    "fm", "com", "net", "org", "ru", "io", "cc", "tv", "me", "info", "site", "club", "pro",
    "online", "biz", "co",
];

fn normalize_lyric_match(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_alphanumeric() {
                ch.to_lowercase().next().unwrap_or(ch)
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_lyric_versions(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

pub(super) fn lyrics_version_words(text: &str) -> Vec<&'static str> {
    let words = normalize_lyric_match(text);
    let parts: Vec<&str> = words.split_whitespace().collect();
    LYRICS_VERSION_WORDS
        .iter()
        .copied()
        .filter(|word| parts.contains(word))
        .collect()
}

/// Accepts an exact title, or the same plain title with matching version
/// markers. A plain request never receives a cover, translation or remix.
fn lyrics_title_matches(candidate_raw: &str, requested_raw: &str) -> bool {
    let candidate = normalize_lyric_match(candidate_raw);
    let requested = normalize_lyric_match(requested_raw);
    if candidate == requested {
        return true;
    }
    let candidate_plain = normalize_lyric_match(&strip_lyric_versions(candidate_raw));
    let requested_plain = normalize_lyric_match(&strip_lyric_versions(requested_raw));
    if candidate_plain != requested_plain {
        return false;
    }
    let requested_versions = lyrics_version_words(&requested);
    let candidate_versions = lyrics_version_words(&candidate);
    if requested_versions.is_empty() {
        // A featuring credit is not a different recording, but a remix, live
        // version or translation is.
        return candidate_versions.is_empty();
    }
    requested_versions
        .iter()
        .all(|word| candidate_versions.contains(word))
}

fn lyrics_artist_matches(requested: &str, candidate: &str) -> bool {
    if requested.trim().is_empty() {
        return true;
    }
    let candidate = normalize_lyric_match(candidate);
    let candidate_words: Vec<&str> = candidate.split_whitespace().collect();
    requested
        .split([',', '/', '&', ';'])
        .map(normalize_lyric_match)
        .filter(|name| !name.is_empty())
        .any(|name| {
            let name_words: Vec<&str> = name.split_whitespace().collect();
            !name_words.is_empty()
                && candidate_words
                    .windows(name_words.len())
                    .any(|window| window == name_words.as_slice())
        })
}

fn lyrics_album_matches(requested: &str, candidate: &str) -> bool {
    let requested = normalize_lyric_match(requested);
    let candidate = normalize_lyric_match(candidate);
    requested == candidate
        || (!requested.is_empty()
            && !candidate.is_empty()
            && (requested.contains(&candidate) || candidate.contains(&requested)))
}

fn lyrics_duration_matches(expected_ms: i64, actual_ms: i64) -> bool {
    let delta = (expected_ms - actual_ms).abs();
    delta <= 10_000 || delta * 100 <= expected_ms * 15
}

fn xml_unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn tag_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let mut from = 0;
    while let Some(index) = tag[from..].find(&needle) {
        let start = from + index + needle.len();
        let rest = tag[start..].trim_start();
        if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
            let after = &rest[quote.len_utf8()..];
            if let Some(end) = after.find(quote) {
                return Some(xml_unescape(&after[..end]));
            }
        }
        from = start;
    }
    None
}

/// TTML clock values: `SS.mmm`, `M:SS.mmm` or `HH:MM:SS.mmm`.
fn parse_ttml_time(value: &str) -> Option<i64> {
    let value = value.trim().trim_end_matches('s');
    let parts: Vec<&str> = value.split(':').collect();
    let number = |index: usize| parts.get(index)?.trim().parse::<f64>().ok();
    let seconds = match parts.len() {
        1 => number(0)?,
        2 => number(0)? * 60.0 + number(1)?,
        3 => number(0)? * 3600.0 + number(1)? * 60.0 + number(2)?,
        _ => return None,
    };
    Some((seconds * 1000.0).round() as i64)
}

fn strip_xml_tags(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for ch in text.chars() {
        match ch {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(ch),
            _ => {}
        }
    }
    xml_unescape(&out)
}

/// Parses TTML lines and their syllable spans into the shared timed shape.
fn parse_ttml_lyrics(source: &str) -> Vec<TimedLine> {
    let mut lines = Vec::new();
    let mut from = 0;
    while let Some(index) = source[from..].find("<p") {
        let start = from + index;
        let boundary = source.as_bytes().get(start + 2).copied();
        if !matches!(boundary, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b':')) {
            from = start + 2;
            continue;
        }
        let Some(open_end) = source[start..].find('>') else {
            break;
        };
        let open = &source[start..=start + open_end];
        let body_start = start + open_end + 1;
        let Some(close_end) = source[body_start..].find("</p>") else {
            break;
        };
        let body_end = body_start + close_end;
        let body = &source[body_start..body_end];

        let mut words: Vec<TimedWord> = Vec::new();
        let mut word_from = 0;
        let mut cursor = 0;
        while let Some(index) = body[word_from..].find("<span") {
            let word_start = word_from + index;
            let boundary = body.as_bytes().get(word_start + 5).copied();
            if !matches!(boundary, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>')) {
                word_from = word_start + 5;
                cursor = word_from;
                continue;
            }
            // TTML keeps the spaces between words outside the <span> elements.
            // Put them back into the preceding word so word rendering does not
            // glue the words together.
            let gap = xml_unescape(&body[cursor..word_start]);
            if !gap.is_empty() {
                let gap = if gap.chars().all(char::is_whitespace) {
                    " ".to_string()
                } else {
                    gap
                };
                if let Some(last) = words.last_mut() {
                    last.text.push_str(&gap);
                }
            }
            let Some(word_open_end) = body[word_start..].find('>') else {
                break;
            };
            let word_open = &body[word_start..=word_start + word_open_end];
            let text_start = word_start + word_open_end + 1;
            let Some(text_end) = body[text_start..].find("</span>") else {
                break;
            };
            let text_end = text_start + text_end;
            let text = xml_unescape(&body[text_start..text_end]);
            if let (Some(begin), Some(end)) = (
                tag_attr(word_open, "begin").and_then(|value| parse_ttml_time(&value)),
                tag_attr(word_open, "end").and_then(|value| parse_ttml_time(&value)),
            ) {
                if !text.trim().is_empty() {
                    words.push(TimedWord {
                        text,
                        start_ms: begin,
                        end_ms: end,
                    });
                }
            }
            word_from = text_end + 7;
            cursor = word_from;
        }
        let text = strip_xml_tags(body);
        let text = text.trim().to_string();
        if !text.trim().is_empty() {
            lines.push(TimedLine {
                text,
                start_ms: tag_attr(open, "begin")
                    .and_then(|value| parse_ttml_time(&value))
                    .unwrap_or(0),
                end_ms: tag_attr(open, "end")
                    .and_then(|value| parse_ttml_time(&value))
                    .unwrap_or(0),
                words,
            });
        }
        from = body_end + 4;
    }
    lines
}

fn parse_lrc_time(tag: &str) -> Option<i64> {
    let (minutes, seconds) = tag.split_once(':')?;
    let minutes = minutes.trim().parse::<f64>().ok()?;
    let seconds = seconds.trim().parse::<f64>().ok()?;
    Some(((minutes * 60.0 + seconds) * 1000.0).round() as i64)
}

/// Parses standard line-timed LRC, including the Kugou provider text.
fn parse_lrc_lyrics(source: &str) -> Vec<TimedLine> {
    let mut lines = Vec::new();
    for raw in source.lines() {
        let raw = raw.trim();
        if !raw.starts_with('[') {
            continue;
        }
        let mut from = 0;
        let mut starts = Vec::new();
        let mut text_start = 0;
        while let Some(index) = raw[from..].find('[') {
            let open = from + index;
            let Some(close) = raw[open..].find(']') else {
                break;
            };
            let end = open + close + 1;
            if let Some(time) = parse_lrc_time(&raw[open + 1..open + close]) {
                starts.push(time);
                text_start = end;
            }
            from = end;
        }
        let text = raw.get(text_start..).unwrap_or_default().trim();
        if text.is_empty() || text.starts_with('[') {
            continue;
        }
        for (index, start) in starts.iter().enumerate() {
            let end = starts.get(index + 1).copied().unwrap_or(start + 4_000);
            lines.push(TimedLine {
                text: text.trim_end().to_string(),
                start_ms: *start,
                end_ms: end.max(start + 100),
                words: Vec::new(),
            });
        }
    }
    lines.sort_by_key(|line| line.start_ms);
    for index in 0..lines.len().saturating_sub(1) {
        let next = lines[index + 1].start_ms;
        if next > lines[index].start_ms {
            lines[index].end_ms = next;
        }
    }
    lines
}

/// Parses QRC word timings returned by the QQ provider.
fn parse_qrc_lyrics(source: &str) -> Vec<TimedLine> {
    let body = source
        .find("LyricContent=\"")
        .and_then(|index| {
            let from = index + "LyricContent=\"".len();
            source[from..]
                .find('"')
                .map(|end| &source[from..from + end])
        })
        .unwrap_or(source);
    let body = xml_unescape(body);
    let mut lines: Vec<TimedLine> = Vec::new();
    for raw in body.lines() {
        let raw = raw.trim();
        if !raw.starts_with('[') {
            continue;
        }
        let Some(close) = raw.find(']') else {
            continue;
        };
        let header = &raw[1..close];
        let Some((start, duration)) = header.split_once(',') else {
            continue;
        };
        let (Ok(start), Ok(duration)) = (start.parse::<i64>(), duration.parse::<i64>()) else {
            continue;
        };
        let rest = &raw[close + 1..];
        let mut words = Vec::new();
        let mut text_from = 0;
        let mut cursor = 0;
        while let Some(index) = rest[cursor..].find('(') {
            let open = cursor + index;
            let Some(close) = rest[open..].find(')') else {
                break;
            };
            let token = &rest[open + 1..open + close];
            let Some((begin, length)) = token.split_once(',') else {
                cursor = open + close + 1;
                continue;
            };
            if let (Ok(begin), Ok(length)) = (begin.parse::<i64>(), length.parse::<i64>()) {
                let text = rest[text_from..open].to_string();
                if !text.trim().is_empty() {
                    words.push(TimedWord {
                        text,
                        start_ms: begin,
                        end_ms: begin + length,
                    });
                }
                text_from = open + close + 1;
            }
            cursor = open + close + 1;
        }
        let text: String = words.iter().map(|word| word.text.as_str()).collect();
        let lowered = text.to_lowercase();
        if lowered.contains("lyrics by")
            || lowered.contains("composed by")
            || lowered.contains("arranged by")
            || lowered.contains("producer")
            || lowered.contains("作词")
            || lowered.contains("作曲")
        {
            continue;
        }
        if text.trim().is_empty() {
            continue;
        }
        lines.push(TimedLine {
            text: text.trim_end().to_string(),
            start_ms: start,
            end_ms: start + duration,
            words,
        });
    }
    lines.sort_by_key(|line| line.start_ms);
    lines
}

fn yaml_scalar(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        value[1..value.len() - 1].replace("''", "'")
    } else if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

/// Parses the Lyricsfile YAML returned by LRCLIB. Its `words` entries carry
/// real word timings; lines without them stay line-synced.
fn parse_lyricsfile_lyrics(source: &str) -> Vec<TimedLine> {
    let Some(start) = source
        .lines()
        .position(|line| line.trim_start().starts_with("lines:"))
    else {
        return Vec::new();
    };
    let mut lines: Vec<TimedLine> = Vec::new();
    let mut in_words = false;
    for raw in source.lines().skip(start + 1) {
        if raw.trim().is_empty() {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        let text = raw.trim_start();
        if indent == 0 && !text.starts_with('-') {
            break;
        }
        if text == "words:" {
            in_words = true;
            continue;
        }
        if let Some(value) = text.strip_prefix("- text:") {
            if indent == 0 {
                lines.push(TimedLine {
                    text: yaml_scalar(value),
                    start_ms: 0,
                    end_ms: 0,
                    words: Vec::new(),
                });
                in_words = false;
            } else if in_words {
                if let Some(line) = lines.last_mut() {
                    line.words.push(TimedWord {
                        text: yaml_scalar(value),
                        start_ms: 0,
                        end_ms: 0,
                    });
                }
            }
            continue;
        }
        let (value, field) = if let Some(value) = text.strip_prefix("start_ms:") {
            (value, "start")
        } else if let Some(value) = text.strip_prefix("end_ms:") {
            (value, "end")
        } else {
            continue;
        };
        let Ok(ms) = value.trim().parse::<i64>() else {
            continue;
        };
        if in_words && indent >= 4 {
            if let Some(word) = lines.last_mut().and_then(|line| line.words.last_mut()) {
                if field == "start" {
                    word.start_ms = ms;
                } else {
                    word.end_ms = ms;
                }
            }
        } else if !in_words && indent == 2 {
            if let Some(line) = lines.last_mut() {
                if field == "start" {
                    line.start_ms = ms;
                } else {
                    line.end_ms = ms;
                }
            }
        }
    }
    for line in &mut lines {
        for index in 0..line.words.len() {
            let start = line.words[index].start_ms;
            if line.words[index].end_ms <= start {
                let next = line
                    .words
                    .get(index + 1)
                    .map(|word| word.start_ms)
                    .unwrap_or(line.end_ms);
                line.words[index].end_ms = if next > start { next } else { start + 100 };
            }
        }
    }
    lines.sort_by_key(|line| line.start_ms);
    lines
}

/// Refuses empty, unsorted or out-of-range data: it is not usable karaoke.
fn validate_timed_lines(lines: &[TimedLine], duration_ms: Option<i64>) -> bool {
    if lines.len() < 2 {
        return false;
    }
    let mut previous = -1;
    for line in lines {
        if line.text.trim().is_empty()
            || line.start_ms < 0
            || line.end_ms <= line.start_ms
            || line.start_ms < previous
        {
            return false;
        }
        previous = line.start_ms;
        if line
            .words
            .iter()
            .any(|word| word.start_ms < line.start_ms - 200 || word.end_ms <= word.start_ms)
        {
            return false;
        }
        if duration_ms.is_some_and(|duration| line.start_ms > duration + 5_000) {
            return false;
        }
    }
    true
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
    let mut blocks = lyric_blocks(html, "data-lyrics-container=\"true\"");
    if blocks.is_empty() {
        // Some layouts use the container class without the data marker.
        blocks = lyric_blocks(html, "class=\"Lyrics__Container");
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

/// Collects the inner text of every block that starts with `marker`.
fn lyric_blocks(html: &str, marker: &str) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut search_from = 0;
    while let Some(offset) = html[search_from..].find(marker) {
        let marker_at = search_from + offset;
        let Some(open) = html[marker_at..].find('>') else {
            break;
        };
        let content_start = marker_at + open + 1;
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
    blocks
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
        if rest.starts_with("<div") {
            if let Some(open) = rest.find('>') {
                let tag = &rest[..=open];
                if tag_attr(tag, "data-exclude-from-selection").as_deref() == Some("true") {
                    let content_start = index + open + 1;
                    let Some(content_end) = matching_div_end(block, content_start) else {
                        break;
                    };
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    index = content_end.saturating_add(6);
                    continue;
                }
            }
        }
        if rest.starts_with("<script") || rest.starts_with("<style") || rest.starts_with("<svg") {
            let closing = if rest.starts_with("<script") {
                "</script"
            } else if rest.starts_with("<style") {
                "</style"
            } else {
                "</svg"
            };
            let Some(end) = rest.find(closing) else {
                break;
            };
            let after = rest[end..]
                .find('>')
                .map(|offset| end + offset + 1)
                .unwrap_or(rest.len());
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            index += after;
            continue;
        }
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
    let mut genres = genre_names(value);
    if let Some(album) = album {
        genres.extend(genre_names(album));
    }
    let mut seen_genres = HashSet::new();
    genres.retain(|genre| seen_genres.insert(genre.to_lowercase()));
    Some(MusicTrack {
        id,
        source: crate::plugin::services::media::default_source(),
        title: string_value(value, "title").unwrap_or_else(|| "Untitled".to_string()),
        version: string_value(value, "version"),
        isrc: string_value(value, "isrc"),
        artists: artist_names(value),
        genres,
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

fn genre_names(value: &Value) -> Vec<String> {
    ["genre", "genres"]
        .into_iter()
        .filter_map(|key| value.get(key))
        .flat_map(|value| {
            if let Some(genre) = value.as_str() {
                return vec![genre.to_string()];
            }
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    item.as_str()
                        .or_else(|| item.get("name").and_then(Value::as_str))
                        .or_else(|| item.get("id").and_then(Value::as_str))
                        .map(str::to_string)
                })
                .collect()
        })
        .map(|genre| genre.trim().to_string())
        .filter(|genre| !genre.is_empty())
        .collect()
}

fn tracks_from_array(values: &[Value]) -> Vec<MusicTrack> {
    values.iter().filter_map(track_from_value).collect()
}

/// Keeps the first occurrence of each identifier in its original order.
fn unique_ids(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// Restores the identifier order and drops duplicates or unexpected tracks.
/// The batch endpoint is not required to preserve the order of its input.
fn order_tracks(ids: &[String], tracks: Vec<MusicTrack>) -> Vec<MusicTrack> {
    let mut by_id: HashMap<String, MusicTrack> = tracks
        .into_iter()
        .map(|track| (track.id.clone(), track))
        .collect();
    ids.iter().filter_map(|id| by_id.remove(id)).collect()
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
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;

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
    fn genius_lyrics_fall_back_to_class_containers() {
        let html = r#"<div class="Lyrics__Container-sc-1"><p>Line one<br/>Line two</p></div>"#;
        let text = genius_lyrics_from_html(html).expect("lyrics are found");
        assert_eq!(text, "Line one\nLine two");
    }

    #[test]
    fn genius_lyrics_skip_page_chrome() {
        let html = r#"<div data-lyrics-container="true"><div data-exclude-from-selection="true"><p>43 Contributors</p><p>Song description</p></div><p>[Verse 1]<br/>It&#x27;s bugging me</p></div>"#;
        let text = genius_lyrics_from_html(html).expect("lyrics are found");
        assert!(!text.contains("Contributors"));
        assert!(!text.contains("description"));
        assert!(text.contains("[Verse 1]"));
        assert!(text.contains("It's bugging me"));
    }

    #[test]
    fn genius_search_reads_the_current_hit_shape() {
        let body = serde_json::json!({
            "response": {
                "sections": [{
                    "type": "top_hit",
                    "hits": [{
                        "type": "song",
                        "result": {
                            "_type": "song",
                            "id": 77713,
                            "title": "Hysteria",
                            "primary_artist_names": "Muse",
                            "url": "https://genius.com/Muse-hysteria-lyrics",
                            "instrumental": false,
                            "hidden": false,
                            "lyrics_state": "complete"
                        }
                    }]
                }]
            }
        });
        let songs = genius_song_candidates(&body, "Hysteria", "Muse");
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].get("id").and_then(Value::as_i64), Some(77713));
        assert!(genius_song_candidates(&body, "Hysteria", "Another Artist").is_empty());
    }

    #[test]
    fn genius_queries_use_the_primary_artist_and_album() {
        assert_eq!(
            genius_queries("Hysteria", "Muse", None),
            vec!["Hysteria Muse"]
        );
        assert_eq!(
            genius_queries("Hysteria", "Muse, Someone", Some("Absolution")),
            vec!["Hysteria Muse", "Hysteria Muse Absolution"]
        );
    }

    #[test]
    fn genius_search_url_encodes_the_query() {
        let url = genius_search_url("Hysteria Muse & More").expect("a valid URL");
        assert_eq!(
            url,
            "https://genius.com/api/search/multi?q=Hysteria+Muse+%26+More"
        );
    }

    #[test]
    fn lyrics_are_normalized_and_collapsed() {
        let text =
            normalize_lyrics("first\r\nsecond\r\n\r\n\r\nthird  \r\n").expect("lyrics are kept");
        assert_eq!(text, "first\nsecond\n\nthird");
    }

    #[test]
    fn a_title_line_is_separated_into_artist_and_title() {
        let query = lyrics_query("полья, собакой сдохъ - ало я в мясо (hitmos.fm)", "");
        assert_eq!(query.artist, "полья, собакой сдохъ");
        assert_eq!(query.title, "ало я в мясо");
    }

    #[test]
    fn the_artist_tag_wins_over_the_title_line() {
        let query = lyrics_query("Ты че обиделась", "madk1d, тёмный принц");
        assert_eq!(query.artist, "madk1d, тёмный принц");
        assert_eq!(query.title, "Ты че обиделась");
    }

    #[test]
    fn a_line_that_repeats_the_tag_keeps_only_the_title() {
        let query = lyrics_query("Madk1d - Ты че обиделась", "Madk1d");
        assert_eq!(query.artist, "Madk1d");
        assert_eq!(query.title, "Ты че обиделась");
    }

    #[test]
    fn a_site_marker_is_dropped_and_a_version_stays() {
        assert_eq!(
            lyrics_query("Ало я в мясо (hitmos.fm)", "").title,
            "Ало я в мясо"
        );
        assert_eq!(
            lyrics_query("Ало я в мясо [YouTube]", "").title,
            "Ало я в мясо"
        );
        assert_eq!(
            lyrics_query("Ало я в мясо (Official Video)", "").title,
            "Ало я в мясо"
        );
        // A version names another recording, so it stays and the text of the
        // studio version is not taken.
        assert_eq!(
            lyrics_query("Ало я в мясо (Acoustic Version)", "").title,
            "Ало я в мясо (Acoustic Version)"
        );
        // A number is not a site.
        assert_eq!(
            lyrics_query("Ало я в мясо (2007)", "").title,
            "Ало я в мясо (2007)"
        );
    }

    #[test]
    fn a_lyrics_request_without_a_source_belongs_to_yandex() {
        assert_eq!(lyrics_source(&json!({})), YANDEX_SOURCE);
        assert_eq!(lyrics_source(&json!({ "source": "  " })), YANDEX_SOURCE);
        assert_eq!(lyrics_source(&json!({ "source": "local" })), "local");
    }

    #[test]
    fn lyrics_ovh_url_has_no_double_slash() {
        let url = lyrics_ovh_url("Hysteria", "Muse").expect("a valid URL");
        assert_eq!(url.as_str(), "https://api.lyrics.ovh/v1/Muse/Hysteria");
        let url = lyrics_ovh_url("A/B", "C D").expect("a valid URL");
        assert_eq!(url.as_str(), "https://api.lyrics.ovh/v1/C%20D/A%2FB");
    }

    #[test]
    fn lyrics_match_only_the_same_song_version() {
        assert!(lyrics_title_matches("Hysteria", "Hysteria"));
        assert!(lyrics_title_matches(
            "Hysteria (Demo 2002)",
            "Hysteria (Demo 2002)"
        ));
        assert!(!lyrics_title_matches("Hysteria (Demo 2002)", "Hysteria"));
        assert!(!lyrics_title_matches("Hysteria", "Hysteria (Demo 2002)"));
        assert!(!lyrics_title_matches(
            "Muse - Hysteria (Türkçe Çeviri)",
            "Hysteria"
        ));
        assert!(!lyrics_title_matches("Hysteria (Remix)", "Hysteria"));
        assert!(lyrics_title_matches("Hysteria (feat. Someone)", "Hysteria"));
    }

    #[test]
    fn lyrics_match_the_artist_and_release() {
        assert!(lyrics_artist_matches("Muse", "Muse"));
        assert!(lyrics_artist_matches("Muse", "Muse & Someone"));
        assert!(!lyrics_artist_matches("Muse", "Museum"));
        assert!(!lyrics_artist_matches("Muse", "Genius Türkçe Çeviriler"));
        assert!(!lyrics_artist_matches("Кино", "Другой Исполнитель"));
        assert!(lyrics_album_matches("Absolution", "Absolution"));
        assert!(!lyrics_album_matches("Absolution", "Hysteria - Single"));
        assert!(lyrics_duration_matches(240_000, 246_000));
        assert!(!lyrics_duration_matches(240_000, 120_000));
    }

    #[test]
    fn version_markers_block_a_generic_fallback() {
        assert!(lyrics_version_words("Hysteria").is_empty());
        assert!(!lyrics_version_words("Hysteria (Live)").is_empty());
        assert!(!lyrics_version_words("Hysteria (Remix)").is_empty());
    }

    #[test]
    fn ttml_lyrics_keep_word_timings() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
            <p begin="41.020" end="46.039"><span begin="41.020" end="41.384">It's</span> <span begin="41.384" end="46.039">bugging me</span></p>
            <p begin="46.220" end="50.428"><span begin="46.220" end="50.428">twisting</span></p>
            </div></body></tt>"#;
        let lines = parse_ttml_lyrics(ttml);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].start_ms, 41_020);
        assert_eq!(lines[0].text, "It's bugging me");
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].end_ms, 41_384);
        assert_eq!(
            lines[0]
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<String>(),
            lines[0].text
        );
        assert!(validate_timed_lines(&lines, Some(60_000)));
    }

    #[test]
    fn lrc_lyrics_use_real_timestamps() {
        let lrc = "[00:41.16] First line\n[00:43.62] Second line\n";
        let lines = parse_lrc_lyrics(lrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].start_ms, 41_160);
        assert_eq!(lines[0].end_ms, 43_620);
        assert!(lines[0].words.is_empty());
        assert!(validate_timed_lines(&lines, Some(60_000)));
    }

    #[test]
    fn qrc_lyrics_keep_word_timings() {
        let qrc = "<QrcInfos><LyricInfo><Lyric_1 LyricContent=\"[ti:Song]\n\
[5767,324]Wanderlust - (5767,109)Wander (5876,106)lust\n\
[292333,1910]Let (292333,136)it (292469,97)go\n\"/>\"></LyricInfo></QrcInfos>";
        let lines = parse_qrc_lyrics(qrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].start_ms, 5_767);
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[1].words[0].text, "Let ");
        assert!(validate_timed_lines(&lines, Some(300_000)));
    }

    #[test]
    fn lyricsfile_words_use_source_timings() {
        let yaml = r#"version: '1.0'
metadata:
  title: Song
lines:
- text: Yeah
  start_ms: 14280
  end_ms: 15711
  words:
  - text: Yeah
    start_ms: 14319
- text: 'I''ve been tryna call'
  start_ms: 27880
  end_ms: 28978
  words:
  - text: 'I''ve '
    start_ms: 27919
  - text: call
    start_ms: 28910
plain: |-
  Yeah
"#;
        let lines = parse_lyricsfile_lyrics(yaml);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].start_ms, 14_280);
        assert_eq!(lines[0].words[0].text, "Yeah");
        assert_eq!(lines[0].words[0].end_ms, 15_711);
        assert_eq!(lines[1].text, "I've been tryna call");
        assert_eq!(lines[1].words.len(), 2);
        assert_eq!(lines[1].words[1].end_ms, 28_978);
        assert!(validate_timed_lines(&lines, Some(40_000)));
    }

    #[test]
    fn plain_text_is_not_accepted_as_karaoke() {
        assert!(parse_lrc_lyrics("just a plain lyric line").is_empty());
        let lines = vec![TimedLine {
            text: "one line".to_string(),
            start_ms: 0,
            end_ms: 4_000,
            words: Vec::new(),
        }];
        assert!(!validate_timed_lines(&lines, None));
    }

    #[test]
    fn public_provider_flags_default_to_enabled_and_follow_the_config() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-flags-{stamp}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config = Arc::new(ConfigStore::load(&dir).expect("config"));
        let service =
            MusicService::with_config(dir.join("yandex-music.bin"), config.clone()).expect("music");

        assert!(service.lyrics_ovh_enabled());
        assert!(service.genius_enabled());
        assert_eq!(service.public_lyrics_order(), vec!["lyricsovh", "genius"]);

        config
            .update(|config| {
                config.settings.lyrics_ovh = false;
            })
            .expect("update");
        assert!(!service.lyrics_ovh_enabled());
        assert_eq!(service.public_lyrics_order(), vec!["genius"]);

        config
            .update(|config| {
                config.settings.lyrics_genius = false;
            })
            .expect("update");
        assert!(!service.genius_enabled());
        assert!(service.public_lyrics_order().is_empty());
    }

    #[test]
    fn a_cached_text_is_served_after_a_restart() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-lyrics-service-{stamp}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("lyrics.json");
        let key = LyricsCache::key("hitmoz", "abc123");
        let basis = LyricsBasis::new("Song", "Artist", None, None);
        {
            let cache = LyricsCache::open(path.clone());
            cache.store_plain(&key, &basis, Some("genius"), Some("First line"), None);
        }

        let config = Arc::new(ConfigStore::load(&dir).expect("config"));
        let service =
            MusicService::with_config_and_lyrics(dir.join("yandex-music.bin"), config, path)
                .expect("music");
        let answer = service
            .lyrics(&json!({
                "trackId": "abc123",
                "source": "hitmoz",
                "title": "Song",
                "artist": "Artist",
            }))
            .expect("lyrics");
        assert_eq!(answer["source"], "genius");
        assert_eq!(answer["text"], "First line");
    }

    #[test]
    fn a_cached_text_of_a_disabled_provider_is_not_served() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-lyrics-flags-{stamp}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config = Arc::new(ConfigStore::load(&dir).expect("config"));
        let service =
            MusicService::with_config(dir.join("yandex-music.bin"), config.clone()).expect("music");

        assert!(service.plain_source_enabled("yandex"));
        assert!(service.plain_source_enabled("genius"));
        config
            .update(|config| {
                config.settings.lyrics_genius = false;
            })
            .expect("update");
        assert!(service.plain_source_enabled("yandex"));
        assert!(!service.plain_source_enabled("genius"));
        assert!(!service.plain_source_enabled("unknown"));
    }

    #[test]
    fn a_negative_answer_is_not_cached_when_no_provider_is_enabled() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-lyrics-off-{stamp}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config = Arc::new(ConfigStore::load(&dir).expect("config"));
        config
            .update(|config| {
                config.settings.lyrics_ovh = false;
                config.settings.lyrics_genius = false;
            })
            .expect("update");
        let path = dir.join("lyrics.json");
        let service = MusicService::with_config_and_lyrics(
            dir.join("yandex-music.bin"),
            config,
            path.clone(),
        )
        .expect("music");

        let answer = service
            .lyrics(&json!({
                "trackId": "abc123",
                "source": "hitmoz",
                "title": "Song",
                "artist": "Artist",
            }))
            .expect("lyrics");
        assert_eq!(answer["text"], Value::Null);

        let cache = LyricsCache::open(path);
        let key = LyricsCache::key("hitmoz", "abc123");
        assert!(cache
            .plain(&key, &LyricsBasis::new("Song", "Artist", None, None))
            .is_none());
    }

    #[test]
    fn an_unknown_source_is_rejected_before_a_music_operation() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-source-{stamp}"));
        let service = MusicService::new(dir.join("yandex-music.bin")).expect("music");

        let error = service
            .handle("search", &json!({ "query": "muse", "source": "local" }))
            .expect_err("local is not registered in this phase");
        assert_eq!(error.code, "unsupported");
        assert!(error.message.contains("local"));

        let error = service
            .handle(
                "search",
                &json!({ "query": "muse", "source": "Yandex Music" }),
            )
            .expect_err("a display name is not an identifier");
        assert_eq!(error.code, "unsupported");
    }

    #[test]
    fn order_tracks_restores_the_requested_order_without_duplicates() {
        let first = track_from_value(&json!({ "id": "1", "title": "One" })).expect("track");
        let second = track_from_value(&json!({ "id": "2", "title": "Two" })).expect("track");
        let ordered = order_tracks(&["2".to_string(), "1".to_string()], vec![first, second]);
        let ids: Vec<&str> = ordered.iter().map(|track| track.id.as_str()).collect();
        assert_eq!(ids, ["2", "1"]);

        let first = track_from_value(&json!({ "id": "1", "title": "One" })).expect("track");
        let ordered = order_tracks(&["1".to_string(), "1".to_string()], vec![first]);
        assert_eq!(ordered.len(), 1);
    }

    #[test]
    fn music_tracks_carry_the_yandex_source_and_serialize_it() {
        let track = track_from_value(&json!({ "id": "1", "title": "One" })).expect("track");
        assert_eq!(track.source, "yandex");
        let value = serde_json::to_value(&track).expect("serialize");
        assert_eq!(value.get("source").and_then(Value::as_str), Some("yandex"));
    }

    #[test]
    fn repeated_identifiers_are_removed_before_a_page_snapshot() {
        let ids = unique_ids(vec![
            "3".to_string(),
            "1".to_string(),
            "3".to_string(),
            "2".to_string(),
            "1".to_string(),
        ]);
        assert_eq!(ids, ["3", "1", "2"]);
    }

    fn token(access: &str, refresh: Option<&str>, expires_at: i64) -> TokenSet {
        TokenSet {
            access_token: access.to_string(),
            refresh_token: refresh.map(str::to_string),
            expires_at,
        }
    }

    #[test]
    fn oauth_rate_limit_keeps_the_tokens_and_the_delay() {
        let error = parse_refresh_response(
            StatusCode::TOO_MANY_REQUESTS,
            Some(Duration::from_secs(17)),
            "{}",
            1_000,
            "refresh",
        )
        .expect_err("429 is not a definitive rejection");
        assert_eq!(error.code, "rate_limit");
        assert_eq!(error.status, Some(429));
        assert_eq!(error.retry_after, Some(Duration::from_secs(17)));
        assert_eq!(error.retry_after_ms(), Some(17_000));
        assert!(error.is_retryable());
    }

    #[test]
    fn oauth_server_error_is_not_a_logout() {
        let error = parse_refresh_response(StatusCode::BAD_GATEWAY, None, "{}", 1_000, "refresh")
            .expect_err("5xx is not a definitive rejection");
        assert_eq!(error.code, "api");
        assert_eq!(error.status, Some(502));
        assert!(error.is_retryable());
    }

    #[test]
    fn invalid_grant_is_a_definitive_rejection() {
        let parsed = parse_refresh_response(
            StatusCode::BAD_REQUEST,
            None,
            r#"{"error":"invalid_grant"}"#,
            1_000,
            "refresh",
        )
        .expect("the response is parsed");
        assert!(parsed.is_none());
    }

    #[test]
    fn a_transient_refresh_error_does_not_clear_the_session() {
        let lock = Mutex::new(());
        let cleared = AtomicBool::new(false);
        let expired = token("old", Some("refresh"), 500);
        let error = token_flow(
            true,
            1_000,
            &lock,
            || Some(expired.clone()),
            |_| Err(ServiceError::network("oauth is down")),
            || cleared.store(true, Ordering::Relaxed),
        )
        .expect_err("the refresh failure reaches the caller");
        assert_eq!(error.code, "network");
        assert!(!cleared.load(Ordering::Relaxed));
    }

    #[test]
    fn an_oauth_server_error_in_the_flow_does_not_clear_the_session() {
        let lock = Mutex::new(());
        let cleared = AtomicBool::new(false);
        let expired = token("old", Some("refresh"), 500);
        let error = token_flow(
            true,
            1_000,
            &lock,
            || Some(expired.clone()),
            |_| Err(http_error(StatusCode::BAD_GATEWAY, None)),
            || cleared.store(true, Ordering::Relaxed),
        )
        .expect_err("the server failure reaches the caller");
        assert_eq!(error.code, "api");
        assert_eq!(error.status, Some(502));
        assert!(error.is_retryable());
        assert!(!cleared.load(Ordering::Relaxed));
    }

    #[test]
    fn invalid_grant_in_the_flow_clears_the_session() {
        let lock = Mutex::new(());
        let cleared = AtomicBool::new(false);
        let expired = token("old", Some("refresh"), 500);
        let error = token_flow(
            true,
            1_000,
            &lock,
            || Some(expired.clone()),
            |_| Ok(None),
            || cleared.store(true, Ordering::Relaxed),
        )
        .expect_err("the session is gone");
        assert_eq!(error.code, "auth");
        assert!(cleared.load(Ordering::Relaxed));
    }

    #[test]
    fn a_waiter_uses_the_token_refreshed_while_it_waited() {
        let lock = Arc::new(Mutex::new(()));
        let stored = Arc::new(Mutex::new(Some(token("old", Some("refresh"), 500))));
        let refresh_calls = Arc::new(AtomicUsize::new(0));
        let cleared = Arc::new(AtomicBool::new(false));
        let first_load = Arc::new(AtomicBool::new(true));
        let (started_tx, started_rx) = mpsc::channel();

        let thread_lock = lock.clone();
        let thread_stored = stored.clone();
        let thread_refresh_calls = refresh_calls.clone();
        let thread_cleared = cleared.clone();
        let thread_first_load = first_load.clone();
        let guard = lock.lock().expect("the test holds the refresh lock");
        let handle = thread::spawn(move || {
            token_flow(
                true,
                1_000,
                &thread_lock,
                || {
                    if thread_first_load.swap(false, Ordering::SeqCst) {
                        started_tx.send(()).expect("the waiter started");
                    }
                    thread_stored
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clone()
                },
                |_| {
                    thread_refresh_calls.fetch_add(1, Ordering::Relaxed);
                    Ok(None)
                },
                || thread_cleared.store(true, Ordering::Relaxed),
            )
        });

        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the waiter reached the lock");
        // Another request refreshed the token while this one was waiting.
        *stored
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(token("fresh", Some("refresh-2"), 4_000));
        drop(guard);

        let access = handle
            .join()
            .expect("the waiter thread")
            .expect("the waiter succeeds")
            .expect("the token is present");
        assert_eq!(access, "fresh");
        assert_eq!(refresh_calls.load(Ordering::Relaxed), 0);
        assert!(!cleared.load(Ordering::Relaxed));
    }

    #[test]
    fn a_forced_refresh_reuses_a_newer_token() {
        let lock = Mutex::new(());
        let cleared = AtomicBool::new(false);
        let refresh_calls = AtomicUsize::new(0);
        let newer = token("fresh", Some("refresh-2"), 4_000);
        let access = force_refresh_flow(
            1_000,
            "stale",
            &lock,
            || Some(newer.clone()),
            |_| {
                refresh_calls.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            },
            || cleared.store(true, Ordering::Relaxed),
        )
        .expect("the newer token is returned")
        .expect("the token is present");
        assert_eq!(access, "fresh");
        assert_eq!(refresh_calls.load(Ordering::Relaxed), 0);
        assert!(!cleared.load(Ordering::Relaxed));
    }

    #[test]
    fn a_forced_refresh_rotates_an_expired_stale_token() {
        let lock = Mutex::new(());
        let cleared = AtomicBool::new(false);
        let expired = token("old", Some("refresh"), 500);
        let rotated = token("new", Some("refresh-2"), 4_000);
        let access = force_refresh_flow(
            1_000,
            "old",
            &lock,
            || Some(expired.clone()),
            |tokens| {
                assert_eq!(tokens.access_token, "old");
                Ok(Some(rotated.clone()))
            },
            || cleared.store(true, Ordering::Relaxed),
        )
        .expect("the refresh succeeds")
        .expect("the token is present");
        assert_eq!(access, "new");
        assert!(!cleared.load(Ordering::Relaxed));
    }

    #[test]
    fn retry_after_is_capped() {
        assert_eq!(
            parse_retry_after(Some("9999")),
            Some(Duration::from_secs(600))
        );
        assert_eq!(parse_retry_after(Some("0")), Some(Duration::ZERO));
        assert_eq!(parse_retry_after(Some("later")), None);
    }

    #[test]
    fn a_permanent_http_error_is_not_retryable() {
        let not_found = http_error(StatusCode::NOT_FOUND, None);
        assert_eq!(not_found.status, Some(404));
        assert!(!not_found.is_retryable());

        let no_content = http_error(StatusCode::NO_CONTENT, None);
        assert!(!no_content.is_retryable());
    }

    struct CountingLocal {
        calls: AtomicUsize,
        error: bool,
    }

    impl CountingLocal {
        fn new(error: bool) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                error,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl LocalStreamProvider for CountingLocal {
        fn prepare_stream(&self, _track_id: &str) -> Result<PreparedStream, ServiceError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.error {
                return Err(ServiceError::new("unavailable", "local file is missing"));
            }
            Ok(PreparedStream {
                url: "http://asset.localhost/local-test".to_string(),
                preview: false,
            })
        }
    }

    fn local_music_service(name: &str) -> MusicService {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-music-{name}-{stamp}"));
        MusicService::new(dir.join("secrets").join("yandex-music.bin")).expect("music")
    }

    #[test]
    fn a_local_stream_uses_the_local_adapter_and_the_shared_cache() {
        let service = local_music_service("local-stream");
        let provider = Arc::new(CountingLocal::new(false));
        service.attach_local_streams(provider.clone());
        let key = TrackKey::new("local", "a".repeat(64));

        let first = service.stream_url_cached(&key, false).expect("first");
        let second = service.stream_url_cached(&key, false).expect("second");
        assert_eq!(first.url, "http://asset.localhost/local-test");
        assert_eq!(second.url, first.url);
        assert_eq!(provider.calls(), 1, "the second call uses the cache");

        service.stream_url_cached(&key, true).expect("forced");
        assert_eq!(provider.calls(), 2, "a forced refresh asks the adapter");
    }

    #[test]
    fn an_unavailable_local_stream_never_falls_back_to_yandex() {
        let service = local_music_service("local-unavailable");
        let provider = Arc::new(CountingLocal::new(true));
        service.attach_local_streams(provider.clone());
        let key = TrackKey::new("local", "b".repeat(64));

        let error = service
            .stream_url_cached(&key, false)
            .expect_err("the local adapter must report the failure");
        assert_eq!(error.code, "unavailable");
        assert_eq!(provider.calls(), 1);
    }
}
