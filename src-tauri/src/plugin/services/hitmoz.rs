//! The HitMoz source: whole recordings from the Hitmo catalogue.
//!
//! The catalogue is a public site. Its search page is rendered on the server
//! and every track page links the files of the delivery network, which serves
//! whole MP3 records with range support. Nothing here needs an account, a key
//! or a module: the source belongs to the shell like the local library.
//!
//! The site redistributes music without a licence, so the source is read only:
//! the shell never uploads anything and never writes to the catalogue.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::blocking::Client;
use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, RANGE, REFERER};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

use crate::core::error::{AppError, AppResult};

use super::local_store;
use super::music::ServiceError;
use super::source::HITMOZ_SOURCE;
use super::stream_cache::PreparedStream;

/// The catalogue site.
const SITE: &str = "https://rus.hitmos.fm";
const BACKUP_SITE: &str = "https://hitmos.fm";
/// A request must not hang the interface.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Search results are reused for a short time.
const SEARCH_TTL: Duration = Duration::from_secs(600);
/// How many search results are kept.
const SEARCH_CAPACITY: usize = 24;
/// Resolved file links are kept between runs: the delivery network serves a
/// file by a stable address that names the recording, so a known link does not
/// cost a page request and a probe on the next start.
const LINKS_VERSION: u32 = 1;
/// How many resolved links are kept. One entry is about two hundred bytes, so
/// the whole cache stays a small document even when it is full.
const LINKS_CAPACITY: usize = 512;
/// The site returns more rows than the interface shows.
const MAX_RESULTS: usize = 50;
/// A page larger than this is refused instead of read into memory.
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
/// The smallest number of bytes per millisecond a whole recording can have.
/// A cut of the first thirty seconds is much shorter than the whole track.
const MIN_BYTES_PER_MS: i64 = 12;
/// The smallest size accepted when the duration of the track is unknown.
const MIN_UNKNOWN_BYTES: u64 = 512 * 1024;
/// The origin every request of the core names.
///
/// The site answers only a request that comes from the catalogue itself.
fn referer_headers() -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(REFERER, reqwest::header::HeaderValue::from_static(SITE));
    headers
}

/// The range used to ask a file about itself without downloading it.
///
/// The block holds the head of the file, so the bitrate can be read from the
/// first frame and the length of the recording can be calculated.
const PROBE_RANGE: &str = "bytes=0-65535";
/// How much of the expected length a file must reach to count as the whole
/// recording. A file of a lower bitrate is shorter in bytes, a variable
/// bitrate makes it longer.
const MIN_DURATION_RATIO: i64 = 70;

/// What a query of the catalogue is about.
///
/// The site searches titles and artists at once. The mode tells the adapter
/// which field of the result decides the order of the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    /// The name of the track.
    Title,
    /// The name of the artist.
    Artist,
}

impl SearchMode {
    /// Reads the mode of a request. An unknown value is a title search: a
    /// broken request must not silently become a search for something else.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "artist" => Self::Artist,
            _ => Self::Title,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Artist => "artist",
        }
    }
}

/// One track of the HitMoz catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HitMozTrack {
    /// Always the source identifier of this catalogue.
    pub source: String,
    /// The identifier of the track on the site.
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: Option<i64>,
    pub cover_url: Option<String>,
    /// The page of the track on the site.
    pub page_url: String,
}

/// What the delivery network says about a file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AudioInfo {
    content_type: String,
    /// The size of the whole file, when the server reports it.
    total: Option<u64>,
    /// The bitrate of the first frame, when the head of the file was read.
    bitrate: Option<u64>,
}

impl AudioInfo {
    /// True when the file is a whole recording of a track of this length.
    ///
    /// A preview is shorter than the track it belongs to, so the size decides
    /// whether the file is the recording or only a cut of it. When the head of
    /// the file names the bitrate, the length of the recording is calculated
    /// from the size instead of being guessed.
    fn is_whole_recording(&self, duration_ms: Option<i64>) -> bool {
        if !self.content_type.starts_with("audio/") {
            return false;
        }
        let Some(total) = self.total else {
            return false;
        };
        match duration_ms {
            Some(ms) if ms > 0 => {
                if let Some(bitrate) = self.bitrate {
                    let implied = total.saturating_mul(8) / bitrate;
                    let floor = (ms.saturating_mul(MIN_DURATION_RATIO) / 100) as u64;
                    return implied >= floor;
                }
                total >= ms.saturating_mul(MIN_BYTES_PER_MS) as u64
            }
            _ => total >= MIN_UNKNOWN_BYTES,
        }
    }
}

/// A file link that the adapter already confirmed as a whole recording.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedLink {
    url: String,
    saved_at: i64,
}

/// The persistent part of the link cache.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct LinkState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    links: HashMap<String, CachedLink>,
}

impl Default for LinkState {
    fn default() -> Self {
        Self {
            version: LINKS_VERSION,
            links: HashMap::new(),
        }
    }
}

/// The HitMoz source of the shell.
pub struct HitMozService {
    client: Client,
    cache: Mutex<HashMap<String, (Instant, Vec<HitMozTrack>)>>,
    /// Where resolved links are kept between runs. `None` is an in-memory
    /// adapter for tests and probes.
    links_path: Option<PathBuf>,
    links: Mutex<LinkState>,
}

impl HitMozService {
    pub fn new() -> AppResult<Self> {
        Self::build(None)
    }

    /// Creates the adapter with a persistent cache of resolved file links.
    pub fn with_cache(path: PathBuf) -> AppResult<Self> {
        Self::build(Some(path))
    }

    fn build(links_path: Option<PathBuf>) -> AppResult<Self> {
        let client = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent("EWO-HUB/1.0 (https://github.com/ewolker/EWO-HUB)")
            // The site refuses a request that names another address as its
            // origin. The request comes from the page of the catalogue, so
            // the request says so.
            .default_headers(referer_headers())
            // The catalogue is a public site without an account. A local
            // proxy that cannot reach it would only disable the source, and
            // the browser plays the file directly anyway, so the request of
            // the core goes straight to the site.
            .no_proxy()
            .build()
            .map_err(|err| AppError::Config(format!("http client: {err}")))?;
        let mut links: LinkState = match links_path.as_deref() {
            Some(path) => local_store::load(path)
                .map_err(AppError::Config)?
                .unwrap_or_default(),
            None => LinkState::default(),
        };
        let changed = sanitize_links(&mut links);
        let service = Self {
            client,
            cache: Mutex::new(HashMap::new()),
            links_path,
            links: Mutex::new(links),
        };
        if changed {
            // A cache that cannot be rewritten is not a reason to disable the
            // catalogue: the next resolve simply asks the site again.
            let _ = service.save_links();
        }
        Ok(service)
    }

    /// The source identifier of this catalogue.
    pub fn source(&self) -> &'static str {
        HITMOZ_SOURCE
    }

    /// Searches the catalogue by title or by artist.
    ///
    /// The result is cached for a short time, so typing the same query twice
    /// does not ask the site twice. The rows that match the query directly are
    /// listed first: the site itself returns a mixed ranking.
    pub fn search(
        &self,
        query: &str,
        mode: SearchMode,
        limit: usize,
    ) -> Result<Vec<HitMozTrack>, ServiceError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, MAX_RESULTS);
        let key = format!("{}:{}", mode.as_str(), query.to_lowercase());
        if let Some(cached) = self.cached(&key) {
            return Ok(cached.into_iter().take(limit).collect());
        }
        let url = search_url(query)?;
        let html = self.get(&url)?;
        let mut tracks = rank(parse_search(&html), query, mode);
        tracks.truncate(MAX_RESULTS);
        self.remember(key, tracks.clone());
        tracks.truncate(limit);
        Ok(tracks)
    }

    /// The metadata of one track of the catalogue.
    pub fn track(&self, track_id: &str) -> Result<HitMozTrack, ServiceError> {
        let id = valid_track_id(track_id)?;
        let html = self.get(&format!("{SITE}/song/{id}"))?;
        parse_track_page(&html, &id).ok_or_else(|| {
            ServiceError::new("not_found", "HitMoz has no track with this identifier")
        })
    }

    /// Resolves a track into a link that plays the whole recording.
    ///
    /// A link that was confirmed earlier is returned without a request. A
    /// forced resolve ignores the cache: the player asks for it when a stored
    /// link stopped working, so a removed file must never be returned twice.
    ///
    /// The page of the track lists several files. A cut of the track is
    /// skipped, and the first file that the delivery network confirms as a
    /// whole recording is used. Nothing is returned before the file answered.
    pub fn prepare_stream(
        &self,
        track_id: &str,
        force: bool,
    ) -> Result<PreparedStream, ServiceError> {
        let url = self.resolve_link(track_id, force)?;
        Ok(PreparedStream {
            url,
            preview: false,
        })
    }

    /// The files of the delivery network that the page of a track lists.
    ///
    /// The page names several mirrors of the same recording. The adapter uses
    /// them one after another, so a mirror that is down does not stop the
    /// playback.
    pub fn files(&self, track_id: &str) -> Result<Vec<String>, ServiceError> {
        let id = valid_track_id(track_id)?;
        let html = self.get(&format!("{SITE}/song/{id}"))?;
        Ok(parse_audio_links(&html))
    }

    /// The address of the page of a track on the site.
    ///
    /// The address is built from the identifier, so the page of a track is
    /// known without asking the site.
    pub fn page_url(&self, track_id: &str) -> Result<String, ServiceError> {
        let id = valid_track_id(track_id)?;
        Ok(format!("{SITE}/song/{id}"))
    }

    /// The direct link to the file of a track.
    ///
    /// It is the same file that the player uses: the link is confirmed as a
    /// whole recording before it is handed out, so a cut is never offered as
    /// a download.
    pub fn download_link(&self, track_id: &str) -> Result<String, ServiceError> {
        self.resolve_link(track_id, false)
    }

    /// Finds the file of a track and confirms that it is a whole recording.
    ///
    /// The page of the track is read once: it holds both the metadata and the
    /// files of the delivery network. A confirmed link is remembered, so the
    /// next play of the same track does not touch the site.
    fn resolve_link(&self, track_id: &str, force: bool) -> Result<String, ServiceError> {
        let id = valid_track_id(track_id)?;
        let previous = self.cached_link(&id);
        if force {
            let removed = self.links().links.remove(&id).is_some();
            if removed {
                let _ = self.save_links();
            }
        } else {
            if let Some(url) = previous.as_ref() {
                return Ok(url.clone());
            }
        }
        let html = self.get(&format!("{SITE}/song/{id}"))?;
        let track = parse_track_page(&html, &id).ok_or_else(|| {
            ServiceError::new("not_found", "HitMoz has no track with this identifier")
        })?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut links = parse_audio_links(&html);
        links.sort_by_key(|link| previous.as_ref() == Some(link));
        for link in links {
            if link.contains("/cuts/") {
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ServiceError::new(
                    "timeout",
                    "HitMoz audio checks timed out",
                ));
            }
            match self.probe(&link, remaining.min(Duration::from_secs(2))) {
                Ok(info) if info.is_whole_recording(track.duration_ms) => {
                    self.remember_link(&id, &link);
                    return Ok(link);
                }
                Ok(_) => continue,
                Err(_) => continue,
            }
        }
        Err(ServiceError::new(
            "unavailable",
            "HitMoz has no whole recording of this track",
        ))
    }

    fn links(&self) -> MutexGuard<'_, LinkState> {
        self.links
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn cached_link(&self, track_id: &str) -> Option<String> {
        self.links()
            .links
            .get(track_id)
            .filter(|entry| now_ms().saturating_sub(entry.saved_at) < 24 * 60 * 60 * 1000)
            .map(|entry| entry.url.clone())
    }

    fn remember_link(&self, track_id: &str, url: &str) {
        let mut state = self.links();
        state.version = LINKS_VERSION;
        if state.links.len() >= LINKS_CAPACITY && !state.links.contains_key(track_id) {
            let oldest = state
                .links
                .iter()
                .min_by_key(|(_, entry)| entry.saved_at)
                .map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                state.links.remove(&oldest);
            }
        }
        state.links.insert(
            track_id.to_string(),
            CachedLink {
                url: url.to_string(),
                saved_at: now_ms(),
            },
        );
        let snapshot = state.clone();
        drop(state);
        if let Some(path) = self.links_path.as_ref() {
            // A play must not fail because the cache is read-only. The next
            // run simply resolves the track again.
            let _ = local_store::save(path, &snapshot, "the HitMoz links");
        }
    }

    fn save_links(&self) -> Result<(), ServiceError> {
        let Some(path) = self.links_path.as_ref() else {
            return Ok(());
        };
        let snapshot = self.links().clone();
        local_store::save(path, &snapshot, "the HitMoz links")
    }

    /// Reads a page of the site.
    fn get(&self, url: &str) -> Result<String, ServiceError> {
        let path = url
            .strip_prefix(SITE)
            .filter(|path| path.starts_with('/'))
            .ok_or_else(|| ServiceError::new("input", "invalid HitMoz URL"))?;
        self.page(SITE, path)
            .or_else(|_| self.page(BACKUP_SITE, path))
    }

    fn page(&self, site: &str, path: &str) -> Result<String, ServiceError> {
        let response = self
            .client
            .get(format!("{site}{path}"))
            .header(reqwest::header::REFERER, site)
            .timeout(Duration::from_secs(3))
            .send()
            .map_err(|err| ServiceError::network(format!("cannot reach HitMoz: {err}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(ServiceError::api(format!(
                "HitMoz returned HTTP {}",
                status.as_u16()
            )));
        }
        let body = response
            .text()
            .map_err(|err| ServiceError::network(format!("cannot read the HitMoz page: {err}")))?;
        if body.len() > MAX_PAGE_BYTES {
            return Err(ServiceError::api("the HitMoz page is too large"));
        }
        Ok(body)
    }

    /// Asks the delivery network about a file without downloading it.
    fn probe(&self, url: &str, timeout: Duration) -> Result<AudioInfo, ServiceError> {
        let response = self
            .client
            .get(url)
            .timeout(timeout)
            .header(RANGE, PROBE_RANGE)
            .send()
            .map_err(|err| ServiceError::network(format!("cannot reach the HitMoz file: {err}")))?;
        let status = response.status();
        if status != StatusCode::PARTIAL_CONTENT {
            return Err(ServiceError::api(format!(
                "the HitMoz file returned HTTP {}",
                status.as_u16()
            )));
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let total = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_content_range_total);
        // The head of the file names the bitrate, so the length of the
        // recording can be calculated instead of guessed.
        let mut head = Vec::new();
        response
            .take(65_536)
            .read_to_end(&mut head)
            .map_err(|err| ServiceError::network(format!("cannot read the HitMoz file: {err}")))?;
        Ok(AudioInfo {
            content_type,
            total,
            bitrate: frame_bitrate(&head),
        })
    }

    fn cache(&self) -> MutexGuard<'_, HashMap<String, (Instant, Vec<HitMozTrack>)>> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn cached(&self, key: &str) -> Option<Vec<HitMozTrack>> {
        let mut cache = self.cache();
        match cache.get(key) {
            Some((at, tracks)) if at.elapsed() < SEARCH_TTL => Some(tracks.clone()),
            Some(_) => {
                cache.remove(key);
                None
            }
            None => None,
        }
    }

    fn remember(&self, key: String, tracks: Vec<HitMozTrack>) {
        let mut cache = self.cache();
        if cache.len() >= SEARCH_CAPACITY {
            let oldest = cache
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                cache.remove(&oldest);
            }
        }
        cache.insert(key, (Instant::now(), tracks));
    }
}

/// Checks the identifier of a track of the catalogue.
///
/// The identifier is a number of the site. It is placed into the address of
/// the page, so anything else is rejected before the request is made.
fn valid_track_id(track_id: &str) -> Result<String, ServiceError> {
    let id = track_id.trim();
    if id.is_empty() || id.len() > 12 || !id.chars().all(|value| value.is_ascii_digit()) {
        return Err(ServiceError::new(
            "input",
            "the HitMoz track identifier is invalid",
        ));
    }
    Ok(id.to_string())
}

/// Checks a link before it is kept or reused.
///
/// The link comes from the catalogue itself, but the cache is a file on disk:
/// a damaged or edited entry must not turn into a source of playback.
fn valid_cached_link(url: &str) -> bool {
    url.len() <= 2048
        && url.starts_with("https://")
        && url.ends_with(".mp3")
        && !url
            .chars()
            .any(|value| value.is_control() || value.is_whitespace())
}

/// Drops entries that no longer look like a file link and caps the cache.
/// Returns true when the stored document changed.
fn sanitize_links(state: &mut LinkState) -> bool {
    let changed = state.version != LINKS_VERSION;
    state.version = LINKS_VERSION;
    let before = state.links.len();
    state
        .links
        .retain(|id, entry| valid_track_id(id).is_ok() && valid_cached_link(&entry.url));
    if state.links.len() > LINKS_CAPACITY {
        let mut order: Vec<(String, i64)> = state
            .links
            .iter()
            .map(|(id, entry)| (id.clone(), entry.saved_at))
            .collect();
        order.sort_by_key(|(_, saved_at)| *saved_at);
        for (id, _) in order.into_iter().take(state.links.len() - LINKS_CAPACITY) {
            state.links.remove(&id);
        }
    }
    changed || state.links.len() != before
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

/// Puts the rows that match the query first.
///
/// The site returns a mixed ranking, so a search by an artist can start with
/// rows of other artists. The order is stable: rows of one group keep the
/// order of the site. A search by artist keeps only the rows of that artist:
/// the question is "which tracks does this artist have", and the rows of other
/// artists are noise for it. Without a single matching row the ranking of the
/// site is returned unchanged.
fn rank(mut tracks: Vec<HitMozTrack>, query: &str, mode: SearchMode) -> Vec<HitMozTrack> {
    let needle = query.to_lowercase();
    let mut matched = Vec::with_capacity(tracks.len());
    let mut rest = Vec::with_capacity(tracks.len());
    for track in tracks.drain(..) {
        let field = match mode {
            SearchMode::Title => &track.title,
            SearchMode::Artist => &track.artist,
        };
        if field.to_lowercase().contains(&needle) {
            matched.push(track);
        } else {
            rest.push(track);
        }
    }
    if mode == SearchMode::Artist && !matched.is_empty() {
        return matched;
    }
    matched.extend(rest);
    matched
}

/// Builds the search address of the catalogue.
fn search_url(query: &str) -> Result<String, ServiceError> {
    let mut url = reqwest::Url::parse(&format!("{SITE}/search"))
        .map_err(|err| ServiceError::network(format!("invalid HitMoz URL: {err}")))?;
    url.query_pairs_mut().append_pair("q", query);
    Ok(url.to_string())
}

/// The bitrate of the first MPEG frame of a file.
///
/// The catalogue publishes plain MP3 files. The head of a file can start with
/// a tag that holds the picture of the record, so the tag is skipped before
/// the frame is looked for.
pub fn frame_bitrate(head: &[u8]) -> Option<u64> {
    const BITRATES: [u64; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    let bytes = head.get(audio_start(head)..)?;
    let position = bytes
        .windows(2)
        .position(|pair| pair[0] == 0xFF && (pair[1] & 0xE0) == 0xE0)?;
    let bytes = &bytes[position..];
    if bytes.len() < 4 {
        return None;
    }
    let version = (bytes[1] >> 3) & 0x03;
    let layer = (bytes[1] >> 1) & 0x03;
    // Layer III of MPEG-1, MPEG-2 and MPEG-2.5 only.
    if layer != 1 || version == 1 {
        return None;
    }
    let bitrate = BITRATES[((bytes[2] >> 4) & 0x0F) as usize];
    if bitrate == 0 {
        return None;
    }
    Some(bitrate)
}

/// The length of a file in milliseconds, calculated from its first frame.
///
/// The size of the file and the bitrate of the frame give the length of the
/// recording without decoding it.
pub fn file_duration_ms(head: &[u8], total: u64) -> Option<i64> {
    let bitrate = frame_bitrate(head)?;
    if bitrate == 0 {
        return None;
    }
    Some((total * 8 / bitrate) as i64)
}

/// The place where the audio of a file starts.
///
/// A file of the catalogue can start with an ID3 tag that holds the picture
/// of the record. The size of the tag is written in its header.
pub(super) fn audio_start(head: &[u8]) -> usize {
    if head.len() < 10 || &head[..3] != b"ID3" {
        return 0;
    }
    let size = ((head[6] as usize & 0x7F) << 21)
        | ((head[7] as usize & 0x7F) << 14)
        | ((head[8] as usize & 0x7F) << 7)
        | (head[9] as usize & 0x7F);
    let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
    10 + size + footer
}

/// Reads the total size of a file from a range answer.
fn parse_content_range_total(value: &str) -> Option<u64> {
    let total = value.rsplit('/').next()?.trim();
    total.parse::<u64>().ok()
}

/// Reads the rows of the search page.
fn parse_search(html: &str) -> Vec<HitMozTrack> {
    let mut tracks: Vec<HitMozTrack> = Vec::new();
    for chunk in html.split("class=\"track-item\"").skip(1) {
        let Some(track) = parse_result(chunk) else {
            continue;
        };
        if !tracks.iter().any(|known| known.id == track.id) {
            tracks.push(track);
        }
    }
    tracks
}

/// Reads one row of the search page.
fn parse_result(chunk: &str) -> Option<HitMozTrack> {
    const MARKER: &str = "href=\"/song/";
    let start = chunk.find(MARKER)? + MARKER.len();
    let rest = &chunk[start..];
    let id: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if id.is_empty() {
        return None;
    }
    let after_id = &rest[id.len()..];
    let open = after_id.find('>')? + 1;
    let close = after_id[open..].find("</a>")? + open;
    let title = unescape(after_id[open..close].trim());
    if title.is_empty() {
        return None;
    }
    let artist = aria_artist_credit(chunk, &title)
        .or_else(|| class_text(chunk, "track-item__artist"))
        .unwrap_or_default();
    let duration_ms =
        class_text(chunk, "track-item__duration").and_then(|value| parse_duration(&value));
    Some(HitMozTrack {
        source: HITMOZ_SOURCE.to_string(),
        id: id.clone(),
        title,
        artist,
        duration_ms,
        cover_url: cover_url(chunk),
        page_url: format!("{SITE}/song/{id}"),
    })
}

fn aria_artist_credit(chunk: &str, title: &str) -> Option<String> {
    let label = unescape(chunk.split_once("aria-label=\"")?.1.split_once('"')?.0);
    let (_, credit_and_title) = label.split_once(": ")?;
    let credit = credit_and_title
        .strip_suffix(title)?
        .strip_suffix(" — ")?
        .trim();
    (!credit.is_empty()).then(|| credit.to_owned())
}

/// The cover of the row.
fn cover_url(chunk: &str) -> Option<String> {
    let mut rest = chunk;
    while let Some(index) = rest.find("src=\"") {
        let tail = &rest[index + 5..];
        let end = tail.find('"')?;
        let value = &tail[..end];
        if value.starts_with("https://") {
            return Some(value.to_string());
        }
        rest = &tail[end..];
    }
    None
}

/// Reads the text of one element: the part between the marker and the end of
/// the tag.
fn element_text(html: &str, marker: &str) -> Option<String> {
    text_before_close(html.split_once(marker)?.1)
}

fn class_text(html: &str, class: &str) -> Option<String> {
    for (start, attribute) in html.match_indices(" class=\"") {
        let after_class = &html[start + attribute.len()..];
        let Some((classes, rest)) = after_class.split_once('"') else {
            continue;
        };
        if classes.split_ascii_whitespace().any(|name| name == class) {
            return text_before_close(rest.split_once('>')?.1);
        }
    }
    None
}

fn text_before_close(html: &str) -> Option<String> {
    let text = html.split_once("</")?.0.trim();
    if text.is_empty() {
        None
    } else {
        Some(unescape(text))
    }
}

/// Reads "mm:ss" or "h:mm:ss" into milliseconds.
fn parse_duration(value: &str) -> Option<i64> {
    let mut total: i64 = 0;
    let mut parts = 0;
    for part in value.trim().split(':') {
        let seconds = part.trim().parse::<i64>().ok()?;
        total = total.checked_mul(60)?.checked_add(seconds)?;
        parts += 1;
    }
    if parts == 0 {
        return None;
    }
    Some(total * 1000)
}

/// Reads the track page of the catalogue.
fn parse_track_page(html: &str, id: &str) -> Option<HitMozTrack> {
    let title = element_text(html, "song-title\">").unwrap_or_default();
    let artist = element_text(html, "song-artist\">").unwrap_or_default();
    let duration_ms =
        element_text(html, "song-duration\">").and_then(|value| parse_duration(&value));
    Some(HitMozTrack {
        source: HITMOZ_SOURCE.to_string(),
        id: id.to_string(),
        title,
        artist,
        duration_ms,
        cover_url: cover_url(html),
        page_url: format!("{SITE}/song/{id}"),
    })
}

/// Reads the files of the delivery network from a track page.
fn parse_audio_links(html: &str) -> Vec<String> {
    let mut links: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(index) = rest.find("//dw") {
        let tail = &rest[index..];
        let end = tail
            .find(|value: char| value == '"' || value == '\\' || value.is_whitespace())
            .unwrap_or(tail.len());
        let value = &tail[..end];
        if value.ends_with(".mp3") {
            let link = format!("https:{value}");
            if !links.contains(&link) {
                links.push(link);
            }
        }
        // The search continues behind the match, so a link is read once and
        // the scan cannot leave the text.
        rest = &rest[index + 4..];
    }
    links
}

/// Decodes the entities of the site markup.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        let Some(end) = rest.find(';') else {
            break;
        };
        let entity = &rest[1..end];
        let replacement = match entity {
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "nbsp" => Some(' '),
            _ => numeric_entity(entity),
        };
        match replacement {
            Some(value) => {
                out.push(value);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Decodes a numeric entity such as a decimal or a hexadecimal code point.
fn numeric_entity(entity: &str) -> Option<char> {
    let number = entity.strip_prefix('#')?;
    let code = match number.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => number.parse::<u32>().ok()?,
    };
    char::from_u32(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: &str = r#"<div class="track-item"><img class="track-item__cover" src="https://static.hitmos.fm/collection/000/151/150/404797_large.jpg?w=98"/><span class="track-item__text"><a class="track-item__truncate track-item__title track-item__link track-item__link--above-play" href="/song/16854308">ало я в мясо</a> <span class="track-item__truncate track-item__artist">полья, собакой сдохъ</span></span> <div class="track-item__meta"><span class="track-item__duration">02:10</span></div></div>"#;

    #[test]
    fn artist_search_keeps_tracks_with_a_linked_artist_credit() {
        let html = r#"<div class="track-item">
            <a href="/song/42">Таблетки</a>
            <a class="track-item__truncate track-item__artist track-item__link track-item__link--above-play" href="/artist/7269589">Автостопом по фазе сна</a>
            <span class="track-item__duration track-item__meta-value">03:01</span>
        </div><div class="track-item">
            <a href="/song/43">Другой трек</a><span class="track-item__artist">Другой исполнитель</span>
        </div>"#;
        let tracks = rank(
            parse_search(html),
            "Автостопом по фазе сна",
            SearchMode::Artist,
        );
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "Таблетки");
        assert_eq!(tracks[0].artist, "Автостопом по фазе сна");
        assert_eq!(tracks[0].duration_ms, Some(181_000));
    }

    #[test]
    fn a_search_row_is_read_with_its_identifier_and_metadata() {
        let track = parse_result(ROW).expect("a track");
        assert_eq!(track.id, "16854308");
        assert_eq!(track.title, "ало я в мясо");
        assert_eq!(track.artist, "полья, собакой сдохъ");
        assert_eq!(track.duration_ms, Some(130_000));
        assert_eq!(track.source, HITMOZ_SOURCE);
        assert_eq!(
            track.cover_url.as_deref(),
            Some("https://static.hitmos.fm/collection/000/151/150/404797_large.jpg?w=98")
        );
    }

    #[test]
    fn search_keeps_the_complete_credit_when_the_artist_links_are_nested() {
        let row = r#"<button aria-label="Слушать: Первый, Второй — Запись"></button>
            <a href="/song/42">Запись</a><span class="track-item__artist"><a>Первый</a>, <a>Второй</a></span>"#;
        assert_eq!(parse_result(row).expect("track").artist, "Первый, Второй");
    }

    #[test]
    fn a_search_page_gives_every_row_once() {
        let page = format!("<html>{ROW}{ROW}</html>");
        let tracks = parse_search(&page);
        assert_eq!(tracks.len(), 1);
    }

    #[test]
    fn a_duration_is_read_in_milliseconds() {
        assert_eq!(parse_duration("02:10"), Some(130_000));
        assert_eq!(parse_duration("1:02:10"), Some(3_730_000));
        assert_eq!(parse_duration("nonsense"), None);
    }

    #[test]
    fn a_cut_is_not_a_whole_recording() {
        let whole = AudioInfo {
            content_type: "audio/mpeg".to_string(),
            total: Some(5_224_489),
            bitrate: Some(320),
        };
        let cut = AudioInfo {
            content_type: "audio/mpeg".to_string(),
            total: Some(320_000),
            bitrate: Some(320),
        };
        assert!(whole.is_whole_recording(Some(130_612)));
        assert!(!cut.is_whole_recording(Some(130_612)));
        let page = AudioInfo {
            content_type: "text/html".to_string(),
            total: Some(5_224_489),
            bitrate: Some(320),
        };
        assert!(!page.is_whole_recording(Some(130_612)));
    }

    #[test]
    fn a_file_without_a_frame_is_judged_by_its_size() {
        let file = AudioInfo {
            content_type: "audio/mpeg".to_string(),
            total: Some(5_224_489),
            bitrate: None,
        };
        assert!(file.is_whole_recording(Some(130_612)));
        let cut = AudioInfo {
            content_type: "audio/mpeg".to_string(),
            total: Some(320_000),
            bitrate: None,
        };
        assert!(!cut.is_whole_recording(Some(130_612)));
    }

    #[test]
    fn the_bitrate_is_read_from_the_first_frame() {
        // A frame of MPEG-1 Layer III, 320 kbps, 44100 Hz.
        let head = [0xFF, 0xFB, 0xE0, 0x00];
        assert_eq!(frame_bitrate(&head), Some(320));
        // The same frame behind a tag of two hundred bytes.
        let mut tagged = vec![b'I', b'D', b'3', 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC8];
        tagged.extend(std::iter::repeat_n(0, 200));
        tagged.extend_from_slice(&head);
        assert_eq!(frame_bitrate(&tagged), Some(320));
        assert_eq!(file_duration_ms(&head, 5_224_489), Some(130_612));
        assert_eq!(frame_bitrate(&[0x00, 0x01, 0x02]), None);
    }

    #[test]
    fn the_audio_files_of_a_track_page_are_read_once() {
        let html = r#"<a href="//dw1.hitmos.fm/a/b.mp3">x</a><a href="//dw1.hitmos.fm/a/b.mp3">y</a><a href="//dw2.hitmos.fm/c/d.mp3">z</a>"#;
        let links = parse_audio_links(html);
        assert_eq!(links.len(), 2);
        assert!(links[0].starts_with("https://dw1.hitmos.fm/"));
        assert!(links[1].starts_with("https://dw2.hitmos.fm/"));
    }

    #[test]
    fn every_mirror_of_a_page_is_found() {
        // A real page names many mirrors of the same recording. The scan must
        // read them all and must never step behind the end of the text.
        let mut html = String::new();
        for index in 1..=16 {
            html.push_str(&format!(
                "<a href=\"//dw{index}.hitmos.fm/{index}/{index}.mp3\">{index}</a>"
            ));
        }
        let links = parse_audio_links(&html);
        assert_eq!(links.len(), 16);
        assert!(links[0].starts_with("https://dw1.hitmos.fm/"));
        assert!(links[15].starts_with("https://dw16.hitmos.fm/"));
    }

    #[test]
    fn the_size_of_a_file_is_read_from_the_range_answer() {
        assert_eq!(
            parse_content_range_total("bytes 0-1/5224489"),
            Some(5_224_489)
        );
        assert_eq!(parse_content_range_total("bytes 0-1/*"), None);
    }

    #[test]
    fn the_rows_that_match_the_query_come_first() {
        let page = format!(
            "<html>{ROW}<div class=\"track-item\"><a href=\"/song/1\">Другой</a>             <span class=\"track-item__artist\">полья, собакой сдохъ</span></div></html>"
        );
        let tracks = parse_search(&page);
        let ranked = rank(tracks, "ало я в мясо", SearchMode::Title);
        assert_eq!(ranked[0].title, "ало я в мясо");
        assert_eq!(ranked.len(), 2);

        let tracks = parse_search(&page);
        let ranked = rank(tracks, "полья", SearchMode::Artist);
        assert_eq!(ranked[0].artist, "полья, собакой сдохъ");
    }

    #[test]
    fn a_search_by_artist_keeps_only_the_rows_of_that_artist() {
        let page = format!(
            "<html>{ROW}<div class=\"track-item\"><a href=\"/song/1\">Другой</a>             <span class=\"track-item__artist\">совсем другой</span></div></html>"
        );
        let tracks = parse_search(&page);
        let ranked = rank(tracks, "полья", SearchMode::Artist);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].artist, "полья, собакой сдохъ");

        // Without a matching row the ranking of the site is kept.
        let tracks = parse_search(&page);
        let ranked = rank(tracks, "никого нет", SearchMode::Artist);
        assert_eq!(ranked.len(), 2);
    }

    #[test]
    fn a_track_identifier_is_checked_before_the_request() {
        assert_eq!(valid_track_id("16854308").expect("valid"), "16854308");
        assert!(valid_track_id("").is_err());
        assert!(valid_track_id("../secret").is_err());
        assert!(valid_track_id("12a").is_err());
        assert!(valid_track_id(&"9".repeat(13)).is_err());
    }

    #[test]
    fn the_entities_of_the_markup_are_decoded() {
        assert_eq!(unescape("a &amp; b"), "a & b");
        assert_eq!(unescape("&#39;quoted&#39;"), "'quoted'");
        assert_eq!(unescape("&#x27;quoted&#x27;"), "'quoted'");
        assert_eq!(unescape("&unknown;"), "&unknown;");
    }

    fn temp_file(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-hitmoz-{name}-{stamp}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("hitmoz_links.json")
    }

    #[test]
    fn a_confirmed_link_survives_a_restart() {
        let path = temp_file("restart");
        {
            let service = HitMozService::with_cache(path.clone()).expect("service");
            service.remember_link("16854308", "https://dw1.hitmos.fm/a/b.mp3");
            assert_eq!(
                service.cached_link("16854308").as_deref(),
                Some("https://dw1.hitmos.fm/a/b.mp3")
            );
        }
        let reopened = HitMozService::with_cache(path).expect("reopen");
        assert_eq!(
            reopened.cached_link("16854308").as_deref(),
            Some("https://dw1.hitmos.fm/a/b.mp3")
        );
    }

    #[test]
    fn a_damaged_link_cache_is_moved_aside() {
        let path = temp_file("corrupt");
        std::fs::write(&path, b"{oops").expect("write");
        let service = HitMozService::with_cache(path.clone()).expect("open");
        assert!(service.cached_link("1").is_none());
        assert!(path.with_extension("corrupt.json").exists());
    }

    #[test]
    fn a_link_that_is_not_a_file_is_dropped() {
        let mut state = LinkState::default();
        state.links.insert(
            "1".to_string(),
            CachedLink {
                url: "file:///c:/evil.mp3".to_string(),
                saved_at: 1,
            },
        );
        state.links.insert(
            "2".to_string(),
            CachedLink {
                url: "https://dw1.hitmos.fm/a/b.mp3".to_string(),
                saved_at: 2,
            },
        );
        assert!(sanitize_links(&mut state));
        assert!(!state.links.contains_key("1"));
        assert!(state.links.contains_key("2"));
    }

    #[test]
    fn the_link_cache_keeps_the_newest_entries() {
        let mut state = LinkState::default();
        for index in 0..=LINKS_CAPACITY {
            state.links.insert(
                index.to_string(),
                CachedLink {
                    url: format!("https://dw1.hitmos.fm/{index}.mp3"),
                    saved_at: index as i64,
                },
            );
        }
        assert!(sanitize_links(&mut state));
        assert_eq!(state.links.len(), LINKS_CAPACITY);
        assert!(!state.links.contains_key("0"));
    }
}
