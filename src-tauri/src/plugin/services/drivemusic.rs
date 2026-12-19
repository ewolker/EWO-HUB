//! Search and stream adapter for the public DriveMusic catalogue.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Mutex;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_RANGE, RANGE, REFERER, USER_AGENT};
use serde::{Deserialize, Serialize};

use crate::core::error::{AppError, AppResult};

use super::hitmoz::SearchMode;
use super::music::ServiceError;
use super::source::DRIVEMUSIC_SOURCE;
use super::stream_cache::PreparedStream;

const SITE: &str = "https://drivemusic.me";
const REGIONAL_SITE: &str = "https://ru.drivemusic.me";
const CLUB_SITE: &str = "https://drivemusic.club";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_RESPONSE: u64 = 4 * 1024 * 1024;
const MAX_RESULTS: usize = 50;
const CACHE_TTL: Duration = Duration::from_secs(300);
const LINK_CACHE_CAPACITY: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveMusicTrack {
    pub source: String,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: Option<i64>,
    pub page_url: String,
}

struct Cache {
    searches: HashMap<String, (std::time::Instant, Vec<DriveMusicTrack>)>,
    links: Vec<(String, String)>,
    preferred_site: &'static str,
}

pub struct DriveMusicService {
    client: Client,
    cache: Mutex<Cache>,
}

impl DriveMusicService {
    pub fn new() -> AppResult<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static("EWO-HUB/1.0 (https://github.com/ewolker/EWO-HUB)"),
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("text/html,application/xhtml+xml"),
        );
        headers.insert(REFERER, HeaderValue::from_static("https://drivemusic.me/"));
        let client = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| AppError::Config(format!("DriveMusic HTTP client: {err}")))?;
        Ok(Self {
            client,
            cache: Mutex::new(Cache {
                searches: HashMap::new(),
                links: Vec::new(),
                preferred_site: CLUB_SITE,
            }),
        })
    }

    pub fn search(
        &self,
        query: &str,
        mode: SearchMode,
        limit: usize,
    ) -> Result<Vec<DriveMusicTrack>, ServiceError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, MAX_RESULTS);
        let key = format!("{}:{}", mode.as_str(), query.to_lowercase());
        if let Ok(cache) = self.cache.lock() {
            if let Some((at, rows)) = cache
                .searches
                .get(&key)
                .filter(|(at, _)| at.elapsed() < CACHE_TTL)
            {
                let _ = at;
                return Ok(rows.iter().take(limit).cloned().collect());
            }
        }
        let url = format!(
            "{SITE}/?do=search&subaction=search&story={}",
            encode_component(query)
        );
        let mut rows = parse_search(&self.get_page(&url)?);
        if mode == SearchMode::Artist {
            rows.retain(|row| super::artist::has_artist(&row.artist, query));
        }
        rows.truncate(MAX_RESULTS);
        if let Ok(mut cache) = self.cache.lock() {
            if cache.searches.len() >= 32 {
                cache.searches.clear();
            }
            cache
                .searches
                .insert(key, (std::time::Instant::now(), rows.clone()));
        }
        Ok(rows.into_iter().take(limit).collect())
    }

    /// Resolves a page lazily, so expiring CDN links are never stored in search results.
    pub fn prepare_stream(
        &self,
        track_id: &str,
        force: bool,
    ) -> Result<PreparedStream, ServiceError> {
        let (page_url, cache_id) = track_page(track_id)?;
        if force {
            if let Ok(mut cache) = self.cache.lock() {
                cache.links.retain(|(id, _)| id != &cache_id);
            }
        } else {
            let cached = self.cache.lock().ok().and_then(|cache| {
                cache
                    .links
                    .iter()
                    .find(|(id, _)| id == &cache_id)
                    .map(|(_, url)| url.clone())
            });
            if let Some(url) = cached {
                if self.probe(&url).is_ok() {
                    return Ok(PreparedStream {
                        url,
                        preview: false,
                    });
                }
            }
        }
        let candidates = audio_candidates(&self.get_page(&page_url)?, &page_url);
        if candidates.is_empty() {
            return Err(ServiceError::new(
                "not_found",
                "DriveMusic has no playable audio for this track",
            ));
        }
        let mut last_error = None;
        for url in candidates.into_iter().take(4) {
            match self.probe(&url) {
                Ok(()) => {
                    if let Ok(mut cache) = self.cache.lock() {
                        cache.links.retain(|(id, _)| id != &cache_id);
                        if cache.links.len() >= LINK_CACHE_CAPACITY {
                            cache.links.remove(0);
                        }
                        cache.links.push((cache_id, url.clone()));
                    }
                    return Ok(PreparedStream {
                        url,
                        preview: false,
                    });
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error
            .unwrap_or_else(|| ServiceError::new("unavailable", "DriveMusic audio is unavailable")))
    }

    pub fn page_url(&self, track_id: &str) -> Result<String, ServiceError> {
        track_page(track_id).map(|(url, _)| url)
    }

    fn get_page(&self, url: &str) -> Result<String, ServiceError> {
        let path = url
            .strip_prefix(SITE)
            .filter(|path| path.starts_with('/'))
            .ok_or_else(|| ServiceError::new("input", "invalid DriveMusic path"))?;
        let preferred = self
            .cache
            .lock()
            .map_or(CLUB_SITE, |cache| cache.preferred_site);
        let mut sites = [CLUB_SITE, REGIONAL_SITE, SITE];
        sites.sort_by_key(|site| *site != preferred);
        // Rebuild the original request, including the query. Never follow Location to arbitrary hosts.
        for site in sites {
            let response = self
                .client
                .get(format!("{site}{path}"))
                .header(REFERER, site)
                .send();
            let Ok(response) = response else {
                continue;
            };
            if response.status().is_redirection() || response.status().is_server_error() {
                continue;
            }
            if !response.status().is_success() {
                return Err(ServiceError::api(format!(
                    "DriveMusic HTTP {}",
                    response.status()
                )));
            }
            let Ok(page) = Self::read_page(response) else {
                continue;
            };
            if page.trim().is_empty() {
                continue;
            }
            if let Ok(mut cache) = self.cache.lock() {
                cache.preferred_site = site;
            }
            return Ok(page);
        }
        Err(ServiceError::network("DriveMusic search is unavailable"))
    }

    fn read_page(response: reqwest::blocking::Response) -> Result<String, ServiceError> {
        let mut bytes = Vec::new();
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| {
                ServiceError::network(format!("cannot read DriveMusic response: {err}"))
            })?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(ServiceError::api("DriveMusic response is too large"));
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn probe(&self, url: &str) -> Result<(), ServiceError> {
        let response = self
            .client
            .get(url)
            .header(RANGE, "bytes=0-4095")
            .send()
            .map_err(|err| {
                ServiceError::network(format!("DriveMusic audio probe failed: {err}"))
            })?;
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let range = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let allowed_type = content_type.starts_with("audio/")
            || matches!(
                content_type.split(';').next(),
                Some("application/force-download" | "application/octet-stream")
            );
        if allowed_type
            && status == reqwest::StatusCode::PARTIAL_CONTENT
            && range.starts_with("bytes 0-")
            && range
                .rsplit_once('/')
                .and_then(|(_, n)| n.parse::<u64>().ok())
                .is_some_and(|n| n >= 128 * 1024)
        {
            let mut head = [0; 3];
            if response.take(3).read_exact(&mut head).is_ok()
                && (&head == b"ID3" || (head[0] == 0xff && head[1] & 0xe0 == 0xe0))
            {
                return Ok(());
            }
        }
        Err(ServiceError::new(
            "unavailable",
            "DriveMusic did not confirm an MP3 audio file",
        ))
    }
}

fn encode_component(value: &str) -> String {
    let mut output = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn track_page(track_id: &str) -> Result<(String, String), ServiceError> {
    let (id, path) = track_id
        .split_once('|')
        .ok_or_else(|| ServiceError::new("input", "invalid DriveMusic track identifier"))?;
    if track_id.len() > 128
        || !path.starts_with('/')
        || id.is_empty()
        || id.len() > 16
        || !id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(ServiceError::new(
            "input",
            "invalid DriveMusic track identifier",
        ));
    }
    let url = reqwest::Url::parse(&format!("{SITE}{path}"))
        .map_err(|_| ServiceError::new("input", "invalid DriveMusic track page"))?;
    let path_id = url
        .path()
        .rsplit('/')
        .next()
        .and_then(|name| name.split_once('-'))
        .map(|(prefix, _)| prefix);
    if url.scheme() != "https"
        || url.host_str() != Some("drivemusic.me")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().ends_with(".html")
        || path_id != Some(id)
    {
        return Err(ServiceError::new("input", "invalid DriveMusic track page"));
    }
    Ok((url.to_string(), track_id.to_owned()))
}

fn valid_page_path(value: &str) -> bool {
    reqwest::Url::parse(&format!("{SITE}{value}"))
        .ok()
        .is_some_and(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("drivemusic.me")
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path().starts_with('/')
                && url.path().ends_with(".html")
        })
}

fn valid_audio_url(value: &str) -> bool {
    reqwest::Url::parse(value).ok().is_some_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some_and(|host| {
                host.ends_with(".drivemusic.me")
                    || host
                        .strip_suffix(".drivemusic.club")
                        .and_then(|sub| sub.strip_prefix("cdn"))
                        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            })
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.query().is_none()
            && url.path().ends_with(".mp3")
    })
}

fn parse_search(html: &str) -> Vec<DriveMusicTrack> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for chunk in html.split("class=\"music-popular__item\"").skip(1) {
        let Some(link) = attribute_after(chunk, "popular-play-author", "href=\"")
            .filter(|link| valid_page_path(link))
        else {
            continue;
        };
        let Some(stem) = link
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_suffix(".html"))
        else {
            continue;
        };
        let Some(id) = stem
            .split('-')
            .next()
            .filter(|id| id.len() <= 16 && id.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        let track_id = format!("{id}|{link}");
        if track_page(&track_id).is_err() || !seen.insert(track_id.clone()) {
            continue;
        }
        let title = element_text(chunk, "popular-play-author").unwrap_or_default();
        let artist = nested_credit(chunk, "popular-play-composition").unwrap_or_default();
        let duration_ms =
            element_text(chunk, "popular-download-number").and_then(|value| parse_duration(&value));
        if title.is_empty() || artist.is_empty() {
            continue;
        }
        rows.push(DriveMusicTrack {
            source: DRIVEMUSIC_SOURCE.to_owned(),
            id: track_id,
            title,
            artist,
            duration_ms,
            page_url: format!("{SITE}{link}"),
        });
    }
    rows
}

fn attribute_after<'a>(html: &'a str, marker: &str, attribute: &str) -> Option<&'a str> {
    let start = html.find(marker)?;
    let tag_start = html[..start].rfind('<')?;
    let tag_end = html[start..].find('>')? + start;
    let tag = &html[tag_start..=tag_end];
    Some(tag.split_once(attribute)?.1.split_once('"')?.0)
}

fn element_text(html: &str, class: &str) -> Option<String> {
    let mut rest = html;
    while let Some(offset) = rest.find("class=\"") {
        rest = &rest[offset + 7..];
        let (classes, tail) = rest.split_once('"')?;
        rest = tail;
        if !classes.split_ascii_whitespace().any(|value| value == class) {
            continue;
        }
        let (_, content) = rest.split_once('>')?;
        let content = content.split_once('<')?.0;
        let value = unescape(content).trim().to_owned();
        return (!value.is_empty()).then_some(value);
    }
    None
}

fn nested_credit(html: &str, class: &str) -> Option<String> {
    let (_, tail) = html.split_once(class)?;
    let (_, content) = tail.split_once('>')?;
    let (content, _) = content.split_once("</div>")?;
    let mut inside = false;
    let text: String = content
        .chars()
        .filter(|ch| match ch {
            '<' => {
                inside = true;
                false
            }
            '>' => {
                inside = false;
                false
            }
            _ => !inside,
        })
        .collect();
    Some(unescape(text.trim()))
}

fn unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn audio_candidates(html: &str, page_url: &str) -> Vec<String> {
    let target = page_url.strip_prefix(SITE).unwrap_or_default();
    let mut result = Vec::new();
    for chunk in html.split("class=\"music-popular__item\"").skip(1) {
        let Some(link) = attribute_after(chunk, "popular-play-author", "href=\"") else {
            continue;
        };
        if link != target {
            continue;
        }
        if let Some(url) = attribute_after(chunk, "popular-play__item", "data-url=\"") {
            if valid_audio_url(url) {
                result.push(unescape(url));
            }
        }
    }
    if let Some(href) = attribute_after(html, "class=\"song-author-btn btn-download\"", "href=\"") {
        if valid_audio_url(href) && !result.iter().any(|url| url == href) {
            result.push(unescape(href));
        }
    }
    result.sort();
    result.dedup();
    result
}

fn parse_duration(value: &str) -> Option<i64> {
    let mut seconds = 0i64;
    let mut parts = 0;
    for part in value.trim().split(':') {
        seconds = seconds
            .checked_mul(60)?
            .checked_add(part.trim().parse().ok()?)?;
        parts += 1;
    }
    if parts == 0 || seconds <= 0 {
        return None;
    }
    seconds.checked_mul(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_page_search_with_title_artist_duration_and_stable_identity() {
        let html = r#"<div class="music-popular__item"><button data-url="https://cdn2.drivemusic.me/dl/online/key/1/download_music/2026/sobakojj-sdokh-strekoza.mp3" class="popular-play__item"></button><div class="popular-play-name"><a href="/russian_rap_2024/2638647-sobakojj-sdokh-strekoza.html" class="popular-play-author">Стрекоза</a><div class='popular-play-composition'><a href="/artist/sobakojj-sdokh.html">собакой сдохъ</a></div></div><div class="popular-download-number">02:07</div></div>"#;
        let rows = parse_search(html);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Стрекоза");
        assert_eq!(rows[0].artist, "собакой сдохъ");
        assert_eq!(rows[0].duration_ms, Some(127_000));
        assert_eq!(
            rows[0].id,
            "2638647|/russian_rap_2024/2638647-sobakojj-sdokh-strekoza.html"
        );
        assert_eq!(audio_candidates(html, &rows[0].page_url).len(), 1);
    }

    #[test]
    fn validates_page_identity_and_cdn_host_before_requesting_audio() {
        assert!(
            track_page("2638647|/russian_rap_2024/2638647-sobakojj-sdokh-strekoza.html").is_ok()
        );
        assert!(track_page("2638647|https://evil.test/2638647-sobakojj.html").is_err());
        assert!(!valid_audio_url(
            "https://evil.drivemusic.me.evil.test/song.mp3"
        ));
        assert!(!valid_audio_url("http://cdn.drivemusic.me/song.mp3"));
        assert!(valid_audio_url("https://cdn2.drivemusic.club/song.mp3"));
        assert!(!valid_audio_url(
            "https://cdn2.drivemusic.club.evil.test/song.mp3"
        ));
        assert!(!valid_audio_url("https://evil.drivemusic.club/song.mp3"));
    }
}
