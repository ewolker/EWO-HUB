use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use serde::Deserialize;

use crate::core::error::{AppError, AppResult};

use super::artist::normalized;
use super::music::ServiceError;

const PAGE_SIZE: usize = 100;
const MAX_RESPONSE: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
struct ArtistSearch {
    artists: Vec<ArtistHit>,
}

#[derive(Deserialize)]
struct ArtistHit {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct RecordingPage {
    recordings: Vec<Recording>,
    #[serde(rename = "recording-count")]
    count: usize,
}

#[derive(Clone, Deserialize)]
pub(super) struct Recording {
    pub id: String,
    pub title: String,
    pub length: Option<i64>,
    #[serde(default)]
    pub disambiguation: String,
    #[serde(default)]
    pub isrcs: Vec<String>,
    #[serde(rename = "artist-credit")]
    pub credits: Vec<Credit>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Credit {
    pub name: String,
}

#[derive(Clone)]
pub(super) struct Catalog {
    pub id: String,
    pub recordings: Vec<Recording>,
    pub next_offset: Option<usize>,
}

type CachedCatalog = (String, Instant, Option<Catalog>);
type CachedPage = (String, usize, Instant, Catalog);

pub(super) struct MusicBrainz {
    client: Client,
    last_request: Mutex<Option<Instant>>,
    first_pages: Mutex<Vec<CachedCatalog>>,
    pages: Mutex<Vec<CachedPage>>,
}

impl MusicBrainz {
    pub fn new() -> AppResult<Self> {
        let client = Client::builder()
            .user_agent(concat!(
                "EWO-HUB/",
                env!("CARGO_PKG_VERSION"),
                " ( https://github.com/ewolker/EWO-HUB )"
            ))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|err| AppError::Config(format!("MusicBrainz HTTP client: {err}")))?;
        Ok(Self {
            client,
            last_request: Mutex::new(None),
            first_pages: Mutex::new(Vec::new()),
            pages: Mutex::new(Vec::new()),
        })
    }

    pub fn find(&self, name: &str) -> Result<Option<Catalog>, ServiceError> {
        let key = normalized(name);
        if let Ok(cache) = self.first_pages.lock() {
            if let Some((_, _, result)) = cache
                .iter()
                .find(|(cached, at, _)| *cached == key && at.elapsed() < Duration::from_secs(600))
            {
                return Ok(result.clone());
            }
        }
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        let query = format!("artist:\"{escaped}\"");
        let response: ArtistSearch = self.get("artist", &[("query", &query), ("limit", "25")])?;
        let mut exact = response
            .artists
            .into_iter()
            .filter(|hit| normalized(&hit.name) == key);
        let result = match (exact.next(), exact.next()) {
            (Some(hit), None) => Some(self.page(&hit.id, 0)?),
            _ => None,
        };
        if let Ok(mut cache) = self.first_pages.lock() {
            cache.retain(|(cached, _, _)| *cached != key);
            if cache.len() >= 16 {
                cache.remove(0);
            }
            cache.push((key, Instant::now(), result.clone()));
        }
        Ok(result)
    }

    pub fn page(&self, id: &str, offset: usize) -> Result<Catalog, ServiceError> {
        if id.len() != 36 || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(ServiceError::new("input", "invalid MusicBrainz artist ID"));
        }
        if let Ok(cache) = self.pages.lock() {
            if let Some((_, _, _, page)) = cache.iter().find(|(artist, start, at, _)| {
                artist == id && *start == offset && at.elapsed() < Duration::from_secs(600)
            }) {
                return Ok(page.clone());
            }
        }
        let page: RecordingPage = self.get(
            "recording",
            &[
                ("artist", id),
                ("limit", &PAGE_SIZE.to_string()),
                ("offset", &offset.to_string()),
                ("inc", "artist-credits+isrcs"),
            ],
        )?;
        let next = offset.saturating_add(page.recordings.len());
        let result = Catalog {
            id: id.to_owned(),
            next_offset: (next > offset && next < page.count).then_some(next),
            recordings: page.recordings,
        };
        if let Ok(mut cache) = self.pages.lock() {
            cache.retain(|(artist, start, _, _)| artist != id || *start != offset);
            if cache.len() >= 32 {
                cache.remove(0);
            }
            cache.push((id.to_owned(), offset, Instant::now(), result.clone()));
        }
        Ok(result)
    }

    fn get<T: serde::de::DeserializeOwned>(
        &self,
        resource: &str,
        query: &[(&str, &str)],
    ) -> Result<T, ServiceError> {
        let mut last = self
            .last_request
            .lock()
            .map_err(|_| ServiceError::new("network", "MusicBrainz request state unavailable"))?;
        if let Some(at) = *last {
            std::thread::sleep(Duration::from_secs(1).saturating_sub(at.elapsed()));
        }
        *last = Some(Instant::now());
        let response = self
            .client
            .get(format!("https://musicbrainz.org/ws/2/{resource}"))
            .query(&[("fmt", "json")])
            .query(query)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|err| ServiceError::new("network", format!("MusicBrainz: {err}")))?;
        drop(last);
        let mut bytes = Vec::new();
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| ServiceError::new("network", format!("MusicBrainz: {err}")))?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(ServiceError::new(
                "api",
                "MusicBrainz response is too large",
            ));
        }
        serde_json::from_slice(&bytes)
            .map_err(|err| ServiceError::new("api", format!("MusicBrainz: {err}")))
    }
}
