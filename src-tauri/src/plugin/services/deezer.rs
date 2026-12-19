//! Release and track metadata from the public Deezer catalogue.

use std::io::Read;
use std::time::Duration;

use reqwest::blocking::Client;
use serde::Deserialize;

use crate::core::error::{AppError, AppResult};

use super::artist::normalized;
use super::music::ServiceError;

pub(super) const SOURCE: &str = "deezer";
const BASE: &str = "https://api.deezer.com";
const MAX_RESPONSE: u64 = 2 * 1024 * 1024;

pub(super) struct Deezer(Client);

#[derive(Deserialize)]
struct Artists {
    data: Vec<Artist>,
}

#[derive(Deserialize)]
struct Artist {
    id: u64,
    name: String,
}

fn unique_artist(results: Artists, name: &str) -> Option<u64> {
    let key = normalized(name);
    let mut hits = results
        .data
        .into_iter()
        .filter(|hit| normalized(&hit.name) == key);
    let id = hits.next()?.id;
    hits.all(|hit| hit.id == id).then_some(id)
}

#[derive(Deserialize)]
struct Search {
    data: Vec<AlbumHit>,
}

#[derive(Deserialize)]
struct AlbumHit {
    id: u64,
    title: String,
    artist: Credit,
}

#[derive(Deserialize)]
pub(super) struct Release {
    pub id: u64,
    pub title: String,
    pub release_date: Option<String>,
    pub cover_medium: Option<String>,
}

#[derive(Deserialize)]
struct Releases {
    data: Vec<Release>,
}

#[derive(Deserialize)]
pub(super) struct Credit {
    pub name: String,
}

#[derive(Deserialize)]
struct Album {
    title: String,
    artist: Credit,
    release_date: String,
    nb_tracks: usize,
    tracks: TrackPage,
}

#[derive(Deserialize)]
struct TrackPage {
    data: Vec<Track>,
}

#[derive(Deserialize)]
pub(super) struct Track {
    pub id: u64,
    pub title: String,
    pub duration: i64,
    pub artist: Credit,
    #[serde(default)]
    pub contributors: Vec<Credit>,
    pub isrc: Option<String>,
}

impl Deezer {
    pub fn new() -> AppResult<Self> {
        Client::builder()
            .timeout(Duration::from_secs(7))
            .build()
            .map(Self)
            .map_err(|err| AppError::Config(format!("Deezer HTTP client: {err}")))
    }

    pub fn related(&self, name: &str) -> Result<Vec<String>, ServiceError> {
        let hits: Artists = self.get("/search/artist", &[("q", name), ("limit", "15")])?;
        let Some(id) = unique_artist(hits, name) else {
            return Ok(Vec::new());
        };
        let artists: Artists = self.get(&format!("/artist/{id}/related"), &[("limit", "20")])?;
        Ok(artists
            .data
            .into_iter()
            .filter(|artist| artist.id != id && artist.name.len() <= 256)
            .map(|artist| artist.name)
            .collect())
    }

    pub fn suggest(&self, name: &str) -> Result<Vec<String>, ServiceError> {
        if !(2..=128).contains(&name.len()) {
            return Ok(vec![]);
        }
        let hits: Artists = self.get("/search/artist", &[("q", name), ("limit", "10")])?;
        Ok(hits
            .data
            .into_iter()
            .map(|a| a.name)
            .filter(|n| !n.trim().is_empty() && n.len() <= 256)
            .take(10)
            .collect())
    }

    pub fn releases(&self, name: &str) -> Result<Vec<Release>, ServiceError> {
        if name.trim().is_empty() || name.len() > 256 {
            return Ok(vec![]);
        }
        let hits: Artists = self.get("/search/artist", &[("q", name), ("limit", "15")])?;
        let Some(id) = unique_artist(hits, name) else {
            return Ok(vec![]);
        };
        let hits: Releases = self.get(&format!("/artist/{id}/albums"), &[("limit", "100")])?;
        Ok(hits.data)
    }

    pub fn album_tracks(
        &self,
        title: &str,
        artist: &str,
        year: Option<i64>,
        selected: Option<u64>,
    ) -> Result<Vec<Track>, ServiceError> {
        let matches = |album_title: &str, credit: &str| {
            normalized(album_title) == normalized(title) && normalized(credit) == normalized(artist)
        };
        let mut ids = if let Some(id) = selected {
            vec![id]
        } else {
            let search: Search = self.get("/search/album", &[("q", title), ("limit", "50")])?;
            search
                .data
                .into_iter()
                .filter(|hit| matches(&hit.title, &hit.artist.name))
                .map(|hit| hit.id)
                .collect::<Vec<_>>()
        };
        ids.sort_unstable();
        ids.dedup();
        // Without a year there is no reliable way to choose between editions.
        if ids.len() > 3 || (ids.len() > 1 && year.is_none()) {
            return Ok(Vec::new());
        }
        let mut matched = None;
        for id in ids {
            let album: Album = self.get(&format!("/album/{id}"), &[])?;
            let release_year = album
                .release_date
                .get(..4)
                .and_then(|year| year.parse().ok());
            if !matches(&album.title, &album.artist.name)
                || year.is_some_and(|year| Some(year) != release_year)
            {
                continue;
            }
            if matched.is_some() {
                return Ok(Vec::new());
            }
            matched = Some((id, album));
        }
        let Some((id, album)) = matched else {
            return Ok(Vec::new());
        };
        // The dedicated endpoint includes ISRCs, which the embedded list omits.
        let path = format!("/album/{id}/tracks");
        let limit = album.nb_tracks.min(250);
        let mut tracks = Vec::with_capacity(limit);
        while tracks.len() < limit {
            let index = tracks.len().to_string();
            let page: TrackPage = match self.get(&path, &[("index", &index), ("limit", "100")]) {
                Ok(page) => page,
                Err(_) if !album.tracks.data.is_empty() => break,
                Err(error) => return Err(error),
            };
            if page.data.is_empty() {
                break;
            }
            tracks.extend(page.data);
        }
        if tracks.len() < album.tracks.data.len() {
            // Keep numbering from the original release if it returned more rows.
            let mut known = tracks
                .into_iter()
                .map(|track| (track.id, track))
                .collect::<std::collections::HashMap<_, _>>();
            tracks = album
                .tracks
                .data
                .into_iter()
                .map(|track| known.remove(&track.id).unwrap_or(track))
                .collect();
        }
        tracks.truncate(250);
        Ok(tracks)
    }

    fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, ServiceError> {
        let response = self
            .0
            .get(format!("{BASE}{path}"))
            .query(query)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|err| ServiceError::new("network", format!("Deezer: {err}")))?;
        let mut bytes = Vec::new();
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| ServiceError::new("network", format!("Deezer: {err}")))?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(ServiceError::new("api", "Deezer response is too large"));
        }
        serde_json::from_slice(&bytes)
            .map_err(|err| ServiceError::new("api", format!("Deezer: {err}")))
    }
}

#[test]
fn namesakes_are_not_silently_merged() {
    let artist = |id| Artist {
        id,
        name: "Полья".into(),
    };
    assert_eq!(
        unique_artist(
            Artists {
                data: vec![artist(1)]
            },
            "полья"
        ),
        Some(1)
    );
    assert_eq!(
        unique_artist(
            Artists {
                data: vec![artist(1), artist(2)]
            },
            "полья"
        ),
        None
    );
}
