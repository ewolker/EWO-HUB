//! Supplementary artist metadata from the public Genius catalogue.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::Url;
use serde::Deserialize;

use super::artist::normalized;
use super::genius;
use super::music::ServiceError;

const BASE: &str = "https://genius.com";
const CACHE_TTL: Duration = Duration::from_secs(600);

#[derive(Clone, Deserialize)]
pub(super) struct Artist {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    is_verified: bool,
}

#[derive(Clone, Deserialize)]
pub(super) struct Song {
    pub id: u64,
    pub title: String,
    pub primary_artist: Artist,
    #[serde(default)]
    pub primary_artists: Vec<Artist>,
    #[serde(default)]
    pub featured_artists: Vec<Artist>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Album {
    pub id: u64,
    pub name: String,
    pub cover_art_thumbnail_url: Option<String>,
    pub release_date_components: Option<ReleaseDate>,
}

#[derive(Clone, Deserialize)]
pub(super) struct ReleaseDate {
    pub year: Option<i64>,
}

#[derive(Deserialize)]
struct Envelope<T> {
    response: T,
}

#[derive(Deserialize)]
struct Search {
    sections: Vec<Section>,
}

#[derive(Deserialize)]
struct Section {
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
struct Hit {
    result: Artist,
}

#[derive(Deserialize)]
struct Songs {
    songs: Vec<Song>,
}

#[derive(Deserialize)]
struct Albums {
    albums: Vec<Album>,
}

#[derive(Deserialize)]
struct AlbumTracks {
    tracks: Vec<AlbumTrack>,
    next_page: Option<u32>,
}

#[derive(Deserialize)]
struct AlbumTrack {
    song: Song,
}

pub(super) fn album_tracks(id: &str) -> Result<Vec<Song>, ServiceError> {
    let id = id
        .parse::<u64>()
        .ok()
        .filter(|id| *id != 0)
        .ok_or_else(|| ServiceError::new("input", "invalid Genius album identifier"))?;
    let mut songs = Vec::new();
    let mut page = 1;
    loop {
        let data: AlbumTracks = get(&format!(
            "{BASE}/api/albums/{id}/tracks?per_page=50&page={page}"
        ))?;
        songs.extend(data.tracks.into_iter().map(|track| track.song));
        match data.next_page {
            Some(next) if next > page && next <= 10 => page = next,
            _ => return Ok(songs),
        }
    }
}

#[derive(Clone)]
pub(super) struct Catalog {
    pub artist: Artist,
    pub songs: Vec<Song>,
    pub albums: Vec<Album>,
    pub incomplete: bool,
}

type CachedCatalog = (String, Instant, Option<Catalog>);

#[derive(Default)]
pub(super) struct GeniusCatalog {
    cache: Mutex<VecDeque<CachedCatalog>>,
}

impl GeniusCatalog {
    pub fn find(&self, name: &str) -> Result<Option<Catalog>, ServiceError> {
        let key = normalized(name);
        if let Ok(cache) = self.cache.lock() {
            if let Some((_, _, result)) = cache
                .iter()
                .find(|(cached, at, _)| *cached == key && at.elapsed() < CACHE_TTL)
            {
                return Ok(result.clone());
            }
        }
        let result = fetch_catalog(name)?;
        if result.as_ref().is_none_or(|catalog| !catalog.incomplete) {
            if let Ok(mut cache) = self.cache.lock() {
                cache.retain(|(cached, _, _)| *cached != key);
                if cache.len() >= 16 {
                    cache.pop_front();
                }
                cache.push_back((key, Instant::now(), result.clone()));
            }
        }
        Ok(result)
    }
}

fn fetch_catalog(name: &str) -> Result<Option<Catalog>, ServiceError> {
    let mut search_url = genius::checked_url(&format!("{BASE}/api/search/artist"))
        .map_err(|err| ServiceError::new("api", err))?;
    search_url
        .query_pairs_mut()
        .append_pair("q", name)
        .append_pair("per_page", "10");
    let search: Search = get(search_url.as_str())?;
    let Some(artist) = choose_artist(search, name) else {
        return Ok(None);
    };
    let base = format!("{BASE}/api/artists/{}", artist.id);
    let (songs, albums) = std::thread::scope(|scope| {
        let songs = scope
            .spawn(|| get::<Songs>(&format!("{base}/songs?sort=popularity&per_page=50&page=1")));
        let albums = get::<Albums>(&format!("{base}/albums?per_page=50&page=1"));
        (
            songs
                .join()
                .map_err(|_| ServiceError::new("api", "Genius songs request failed"))
                .and_then(|result| result),
            albums,
        )
    });
    let incomplete = songs.is_err() || albums.is_err();
    let songs = songs.map_or_else(|_| Vec::new(), |page| page.songs);
    let albums = albums.map_or_else(|_| Vec::new(), |page| page.albums);
    Ok(Some(Catalog {
        artist,
        songs,
        albums,
        incomplete,
    }))
}

fn get<T: serde::de::DeserializeOwned>(url: &str) -> Result<T, ServiceError> {
    let response = genius::get(url).map_err(|err| ServiceError::new("network", err))?;
    if !response.is_success() {
        return Err(ServiceError::new(
            "api",
            format!("Genius returned HTTP {}", response.status),
        ));
    }
    serde_json::from_str::<Envelope<T>>(&response.body)
        .map(|data| data.response)
        .map_err(|err| ServiceError::new("api", format!("invalid Genius catalogue: {err}")))
}

fn choose_artist(search: Search, name: &str) -> Option<Artist> {
    let name = normalized(name);
    let mut candidates = search
        .sections
        .into_iter()
        .flat_map(|section| section.hits)
        .map(|hit| hit.result)
        .filter(|artist| {
            normalized(&artist.name) == name
                || (artist.name.ends_with(')')
                    && artist
                        .name
                        .rsplit_once(" (")
                        .is_some_and(|(base, _)| normalized(base) == name))
        })
        .collect::<Vec<_>>();
    candidates.sort_unstable_by_key(|artist| artist.id);
    candidates.dedup_by_key(|artist| artist.id);
    let exact = |artist: &&Artist| normalized(&artist.name) == name;
    if let Some(artist) = unique(candidates.iter().filter(exact)) {
        return Some(artist.clone());
    }
    if candidates.iter().filter(exact).count() > 1 {
        return None;
    }
    unique(candidates.iter().filter(|artist| artist.is_verified))
        .or_else(|| unique(candidates.iter()))
        .cloned()
}

fn unique<'a>(mut candidates: impl Iterator<Item = &'a Artist>) -> Option<&'a Artist> {
    match (candidates.next(), candidates.next()) {
        (Some(artist), None) => Some(artist),
        _ => None,
    }
}

pub(super) fn cover_url(value: &str) -> Option<String> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some("images.genius.com")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_artist_is_preferred_to_a_translation_page() {
        let search = serde_json::from_value(serde_json::json!({"sections": [{"hits": [
            {"result": {"id": 5186885, "name": "Автостопом по фазе сна (Hitchhiking through the sleep phase)", "is_verified": false}},
            {"result": {"id": 1699751, "name": "Автостопом по фазе сна (Avtostopom po faze sna)", "is_verified": true}}
        ]}]})).expect("Genius artist search response");
        let artist = choose_artist(search, "Автостопом по фазе сна").expect("verified match");
        assert_eq!(artist.id, 1699751);
    }

    #[test]
    fn ambiguous_exact_artist_names_are_not_joined() {
        let search = serde_json::from_value(serde_json::json!({"sections": [{"hits": [
            {"result": {"id": 1, "name": "Echo", "is_verified": true}},
            {"result": {"id": 2, "name": "Echo", "is_verified": true}}
        ]}]}))
        .expect("Genius artist search response");
        assert!(choose_artist(search, "Echo").is_none());
    }
}
