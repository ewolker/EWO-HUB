mod audio;
mod recovered;

use std::sync::Arc;

use ewo_music_core::TrackSearchEdition;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::core::error::AppResult;

use super::collection::{yandex_track, CollectionService, CollectionTrack};
use super::deezer::{self, Deezer};
use super::genius_catalog::{self, GeniusCatalog};
use super::hitmoz::{HitMozService, SearchMode};
use super::local_music::LocalMusicService;
use super::music::{lyrics_version_words, MusicService, ServiceError};
use super::musicbrainz::{MusicBrainz, Recording};
use super::replacements::{Feed, FKCENSOR};
use super::source::{DRIVEMUSIC_SOURCE, HITMOZ_SOURCE, LOCAL_SOURCE, YANDEX_SOURCE};

const MUSICBRAINZ: &str = "musicbrainz";
const GENIUS: &str = "genius";
const DURATION_TOLERANCE_MS: u64 = 2_000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistPage {
    name: String,
    cover_url: Option<String>,
    yandex_id: Option<String>,
    musicbrainz_id: Option<String>,
    more_recordings: bool,
    albums: Vec<ArtistAlbum>,
    tracks: Vec<ArtistTrack>,
    failed_sources: Vec<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistAlbum {
    source: &'static str,
    id: String,
    title: String,
    artist: String,
    year: Option<i64>,
    cover_url: Option<String>,
    genius_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistTrack {
    #[serde(default, skip_serializing)]
    preferred: Option<super::track::TrackKey>,
    track: CollectionTrack,
    sources: Vec<CollectionTrack>,
    isrcs: Vec<String>,
    popular: bool,
}

/// Host-only context for one visible row. A weak reference avoids retaining the player.
#[derive(Debug)]
pub struct ArtistRecording {
    service: std::sync::Weak<ArtistService>,
    row: ArtistTrack,
}

impl ArtistRecording {
    pub(super) fn yandex_like_key(
        &self,
        snapshot: &super::likes::LikeSnapshot,
    ) -> Option<super::track::TrackKey> {
        self.row
            .sources
            .iter()
            .find(|candidate| {
                candidate.source == YANDEX_SOURCE
                    && snapshot.same_recording(&super::media::like_snapshot(
                        &CollectionService::queue_metadata(candidate),
                    ))
            })
            .map(CollectionTrack::key)
    }
    pub(super) fn preferred(&self, original: bool) -> Option<super::media::MediaTrack> {
        let key = self.row.preferred.as_ref()?;
        let candidate = self
            .row
            .sources
            .iter()
            .find(|candidate| candidate.key() == *key)?;
        if let Some(feed) = Feed::for_source(&candidate.source) {
            let origin = self.row.replacement_origin()?;
            let id = origin.track_id().split(':').next()?;
            let service = self.service.upgrade()?;
            return (candidate.id == id
                && service.music.replacements.as_ref()?.has_audio(feed, id))
            .then(|| CollectionService::queue_metadata(candidate));
        }
        if !matches!(candidate.source.as_str(), HITMOZ_SOURCE | DRIVEMUSIC_SOURCE)
            || !candidate.available
            || !same_metadata(&self.row.track, candidate)
        {
            return None;
        }
        if original
            && !super::edition::original_candidate(
                &CollectionService::queue_metadata(&self.row.track),
                candidate,
            )
        {
            return None;
        }
        Some(CollectionService::queue_metadata(candidate))
    }

    pub(super) fn alternatives<'a>(
        &'a self,
        track: &'a super::media::MediaTrack,
        failed: &'a str,
        original: bool,
    ) -> impl Iterator<Item = (super::track::TrackKey, bool)> + 'a {
        self.row.sources.iter().filter_map(move |candidate| {
            if candidate.source == failed
                || !candidate.available
                || !matches!(candidate.source.as_str(), HITMOZ_SOURCE | DRIVEMUSIC_SOURCE)
            {
                return None;
            }
            if original {
                let marked = TrackSearchEdition::Uncensored
                    .accepts(&candidate.title, candidate.version.as_deref());
                super::edition::original_candidate(track, candidate)
                    .then(|| (candidate.key(), !marked))
            } else {
                same_metadata(&self.row.track, candidate).then(|| (candidate.key(), false))
            }
        })
    }

    pub(super) fn origin(&self) -> super::track::TrackKey {
        self.row.track.key()
    }

    pub(super) fn replacement_origin(&self) -> Option<super::track::TrackKey> {
        self.row.replacement_origin()
    }

    pub(super) fn resolve(
        &self,
        stale: impl Fn() -> bool,
    ) -> Result<super::media::MediaTrack, ServiceError> {
        let service = self
            .service
            .upgrade()
            .ok_or_else(|| ServiceError::new("stale", "artist service unavailable"))?;
        let track = service
            .resolve_current(self.row.clone(), stale)?
            .ok_or_else(|| ServiceError::new("unavailable", "artist_audio_unavailable"))?;
        Ok(service.collection.media_track_for(&track))
    }
}

impl ArtistTrack {
    fn replacement_origin(&self) -> Option<super::track::TrackKey> {
        if self.track.source == YANDEX_SOURCE || self.track.source == FKCENSOR {
            return Some(self.track.key());
        }
        self.sources
            .iter()
            .find(|track| {
                (track.source == YANDEX_SOURCE && same_metadata(&self.track, track))
                    || (track.source == FKCENSOR && same_credit_and_title(&self.track, track))
            })
            .map(CollectionTrack::key)
    }
}

pub struct ArtistService {
    music: Arc<MusicService>,
    hitmoz: Arc<HitMozService>,
    local: Arc<LocalMusicService>,
    collection: Arc<CollectionService>,
    musicbrainz: MusicBrainz,
    genius: GeniusCatalog,
    deezer: Deezer,
    known_audio: audio::KnownAudio,
}

impl ArtistService {
    fn decorate_row_likes(&self, rows: &mut [ArtistTrack]) {
        for row in rows {
            self.collection.decorate_like(&mut row.track);
            for source in &mut row.sources {
                self.collection.decorate_like(source);
                if source.liked
                    && super::media::like_snapshot(&CollectionService::queue_metadata(source))
                        .same_recording(&super::media::like_snapshot(
                            &CollectionService::queue_metadata(&row.track),
                        ))
                {
                    row.track.liked = true;
                }
            }
        }
    }
    pub fn external_search(
        &self,
        query: &str,
        mode: SearchMode,
        limit: usize,
    ) -> Result<Vec<ArtistTrack>, ServiceError> {
        self.search_external_edition(query, mode, limit, TrackSearchEdition::Standard)
    }

    pub fn search_external_edition(
        &self,
        query: &str,
        mode: SearchMode,
        limit: usize,
        edition: TrackSearchEdition,
    ) -> Result<Vec<ArtistTrack>, ServiceError> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        if let Some(index) = &self.music.replacements {
            index.warm();
        }
        let result = self.search_web_edition(query, mode, limit, edition);
        let mut recovered = Vec::new();
        self.recovered_search(query, mode, limit, &mut recovered);
        let web = match result {
            Ok(web) => web,
            Err(error) if recovered.is_empty() => return Err(error),
            Err(_) => {
                self.decorate_row_likes(&mut recovered);
                return Ok(recovered);
            }
        };
        for row in web {
            for track in row.sources {
                add_track(&mut recovered, track, Vec::new(), row.popular);
            }
        }
        recovered.truncate(limit);
        self.decorate_row_likes(&mut recovered);
        Ok(recovered)
    }

    fn search_web_edition(
        &self,
        query: &str,
        mode: SearchMode,
        limit: usize,
        edition: TrackSearchEdition,
    ) -> Result<Vec<ArtistTrack>, ServiceError> {
        if edition == TrackSearchEdition::Standard {
            return self.search_external_once(query, mode, limit, edition);
        }
        if edition.accepts(query, None) {
            return self.search_external_once(query, mode, limit, edition);
        }
        let marked_query = format!("{query} без цензуры");
        let (marked, regular) = std::thread::scope(|scope| {
            let marked =
                scope.spawn(|| self.search_external_once(&marked_query, mode, limit, edition));
            let regular = self.search_external_once(query, mode, limit, edition);
            let marked = marked
                .join()
                .unwrap_or_else(|_| Err(ServiceError::new("network", "edition search failed")));
            (marked, regular)
        });
        let (mut rows, extra) = match (marked, regular) {
            (Err(error), Err(_)) => return Err(error),
            (marked, regular) => (marked.unwrap_or_default(), regular.unwrap_or_default()),
        };
        let mut seen: std::collections::HashSet<_> =
            rows.iter().map(|row| row.track.key()).collect();
        rows.extend(extra.into_iter().filter(|row| seen.insert(row.track.key())));
        rows.sort_by_key(|row| !edition.accepts(&row.track.title, row.track.version.as_deref()));
        rows.truncate(limit);
        Ok(rows)
    }

    fn search_external_once(
        &self,
        query: &str,
        mode: SearchMode,
        limit: usize,
        edition: TrackSearchEdition,
    ) -> Result<Vec<ArtistTrack>, ServiceError> {
        let (hitmoz, drive) = std::thread::scope(|scope| {
            let drive = scope.spawn(|| self.music.drivemusic.search(query, mode, limit));
            let hitmoz = self.hitmoz.search(query, mode, limit);
            (
                hitmoz,
                drive.join().unwrap_or_else(|_| {
                    Err(ServiceError::new("network", "DriveMusic search failed"))
                }),
            )
        });
        let (hitmoz, drive) = match (hitmoz, drive) {
            (Err(error), Err(_)) => return Err(error),
            (hitmoz, drive) => (hitmoz.unwrap_or_default(), drive.unwrap_or_default()),
        };
        let mut rows = Vec::new();
        let mut hitmoz = hitmoz.into_iter().map(CollectionTrack::from_hitmoz);
        let mut drive = drive.into_iter().map(CollectionTrack::from_drivemusic);
        loop {
            let (left, right) = (hitmoz.next(), drive.next());
            if left.is_none() && right.is_none() {
                break;
            }
            for track in left.into_iter().chain(right) {
                if edition.matches_query(query, &track.title, &track.artists) {
                    add_track(&mut rows, track, Vec::new(), false);
                }
            }
        }
        rows.truncate(limit);
        Ok(rows)
    }

    pub fn external_page(&self, source: &str, id: &str) -> Result<String, ServiceError> {
        match source {
            HITMOZ_SOURCE => self.hitmoz.page_url(id),
            DRIVEMUSIC_SOURCE => self.music.drivemusic.page_url(id),
            _ => Err(ServiceError::new("input", "unknown external source")),
        }
    }

    pub fn external_download(&self, source: &str, id: &str) -> Result<String, ServiceError> {
        match source {
            HITMOZ_SOURCE => self.hitmoz.download_link(id),
            DRIVEMUSIC_SOURCE => self
                .music
                .stream_url_cached(&super::track::TrackKey::new(source, id), false)
                .map(|stream| stream.url),
            _ => Err(ServiceError::new("input", "unknown external source")),
        }
    }

    pub fn new(
        music: Arc<MusicService>,
        hitmoz: Arc<HitMozService>,
        local: Arc<LocalMusicService>,
        collection: Arc<CollectionService>,
    ) -> AppResult<Self> {
        Ok(Self {
            music,
            hitmoz,
            local,
            collection,
            musicbrainz: MusicBrainz::new()?,
            genius: GeniusCatalog::default(),
            deezer: Deezer::new()?,
            known_audio: audio::KnownAudio::default(),
        })
    }

    pub fn page(
        &self,
        name: &str,
        yandex_id: Option<&str>,
        musicbrainz_id: Option<&str>,
        pages: usize,
    ) -> Result<ArtistPage, ServiceError> {
        let name = name.trim();
        if name.len() > 512 || (name.is_empty() && yandex_id.is_none()) {
            return Err(ServiceError::new("input", "invalid artist name"));
        }
        let mut page = ArtistPage {
            name: name.to_owned(),
            cover_url: None,
            yandex_id: None,
            musicbrainz_id: None,
            more_recordings: false,
            albums: Vec::new(),
            tracks: Vec::new(),
            failed_sources: Vec::new(),
        };
        if let Some(id) = musicbrainz_id {
            if !ewo_music_core::ArtistKey::MusicBrainz(id.to_owned()).is_valid() {
                return Err(ServiceError::new("input", "invalid MusicBrainz artist ID"));
            }
            page.musicbrainz_id = Some(id.to_owned());
            let mut offset = 0;
            for _ in 0..pages.clamp(1, 10) {
                let catalog = self.musicbrainz.page(id, offset)?;
                page.more_recordings = catalog.next_offset.is_some() && pages < 10;
                for recording in catalog.recordings {
                    if let Some((track, isrcs)) = metadata_track(recording) {
                        add_track(&mut page.tracks, track, isrcs, false);
                    }
                }
                let Some(next) = catalog.next_offset else {
                    break;
                };
                offset = next;
            }
            self.recovered_page(&mut page);
            self.decorate_row_likes(&mut page.tracks);
            return Ok(page);
        }
        match self.yandex_page(name, yandex_id) {
            Ok(Some(data)) => add_yandex(&mut page, &data),
            Ok(None) => {}
            Err(error) if name.is_empty() => return Err(error),
            Err(_) => page.failed_sources.push(YANDEX_SOURCE),
        }
        let (hitmoz, musicbrainz, genius) = std::thread::scope(|scope| {
            let hitmoz = scope.spawn(|| self.external_search(&page.name, SearchMode::Artist, 50));
            let genius = scope.spawn(|| self.genius.find(&page.name));
            let musicbrainz = self.musicbrainz.find(&page.name);
            (hitmoz.join(), musicbrainz, genius.join())
        });
        match musicbrainz {
            Ok(Some(mut catalog)) => {
                page.musicbrainz_id = Some(catalog.id.clone());
                let pages = pages.clamp(1, 10);
                for index in 0..pages {
                    for recording in catalog.recordings {
                        if let Some((track, isrcs)) = metadata_track(recording) {
                            add_track(&mut page.tracks, track, isrcs, false);
                        }
                    }
                    page.more_recordings = catalog.next_offset.is_some() && index < 9;
                    let Some(offset) = catalog.next_offset.filter(|_| index + 1 < pages) else {
                        break;
                    };
                    match self.musicbrainz.page(&catalog.id, offset) {
                        Ok(next) => catalog = next,
                        Err(_) => {
                            page.failed_sources.push(MUSICBRAINZ);
                            break;
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(_) => page.failed_sources.push(MUSICBRAINZ),
        }
        match hitmoz {
            Ok(Ok(tracks)) => {
                for row in tracks {
                    for track in row.sources {
                        if track
                            .artists
                            .iter()
                            .any(|artist| has_artist(artist, &page.name))
                        {
                            add_track(&mut page.tracks, track, Vec::new(), false);
                        }
                    }
                }
            }
            _ => page.failed_sources.push(HITMOZ_SOURCE),
        }
        for track in self.local_tracks(|artist| has_artist(artist, &page.name), 200) {
            add_track(&mut page.tracks, track, Vec::new(), false);
        }
        match genius {
            Ok(Ok(Some(catalog))) => add_genius(&mut page, catalog),
            Ok(Ok(None)) => {}
            _ => page.failed_sources.push(GENIUS),
        }
        self.recovered_page(&mut page);
        self.known_audio.remember(&page.tracks);
        page.tracks.sort_by_key(|row| {
            (
                !row.popular,
                !row.sources.iter().any(|track| track.available),
            )
        });
        self.decorate_row_likes(&mut page.tracks);
        Ok(page)
    }

    pub fn suggestions(&self, query: &str) -> Result<Vec<String>, ServiceError> {
        self.deezer.suggest(query)
    }

    pub fn releases(&self, artist: &str) -> Result<Vec<ArtistAlbum>, ServiceError> {
        Ok(self
            .deezer
            .releases(artist)?
            .into_iter()
            .take(100)
            .filter(|a| !a.title.trim().is_empty() && a.title.len() <= 512)
            .map(|a| ArtistAlbum {
                source: super::deezer::SOURCE,
                id: a.id.to_string(),
                artist: artist.to_owned(),
                title: a.title,
                year: a
                    .release_date
                    .as_deref()
                    .and_then(|d| d.get(..4))
                    .and_then(|year| year.parse().ok()),
                cover_url: a.cover_medium.filter(|url| {
                    url.starts_with("https://cdn-images.dzcdn.net/")
                        || url.starts_with("https://e-cdns-images.dzcdn.net/")
                }),
                genius_id: None,
            })
            .collect())
    }

    pub fn album_tracks(
        &self,
        source: &str,
        id: &str,
        genius_id: Option<&str>,
        title: &str,
        artist: &str,
        year: Option<i64>,
    ) -> Result<Vec<ArtistTrack>, ServiceError> {
        if [title, artist]
            .iter()
            .any(|text| text.trim().is_empty() || text.len() > 512)
        {
            return Err(ServiceError::new("input", "invalid album metadata"));
        }
        if source == FKCENSOR {
            let mut rows = Vec::new();
            self.recovered_album(source, id, title, artist, year, &mut rows);
            if rows.is_empty() {
                return Err(ServiceError::new(
                    "not_found",
                    "recovered album unavailable",
                ));
            }
            self.known_audio
                .attach(&mut rows, self.collection.recent_audio());
            self.decorate_row_likes(&mut rows);
            return Ok(rows);
        }
        if source == super::deezer::SOURCE {
            let deezer_id = id
                .parse::<u64>()
                .map_err(|_| ServiceError::new("input", "Invalid album ID"))?;
            let mut rows = Vec::new();
            for song in self
                .deezer
                .album_tracks(title, artist, year, Some(deezer_id))?
            {
                let codes = song.isrc.clone().into_iter().collect();
                add_album_row(&mut rows, deezer_track(song), codes, true);
            }
            self.recovered_album(source, id, title, artist, year, &mut rows);
            self.known_audio
                .attach(&mut rows, self.collection.recent_audio());
            self.decorate_row_likes(&mut rows);
            return Ok(rows);
        }
        let (yandex_id, genius_id) = match source {
            GENIUS => (None, Some(id)),
            YANDEX_SOURCE => (Some(id), genius_id),
            _ => return Err(ServiceError::new("input", "unknown album source")),
        };
        let (yandex, deezer, genius) = std::thread::scope(|scope| {
            let deezer = scope.spawn(|| self.deezer.album_tracks(title, artist, year, None));
            let genius = scope.spawn(|| genius_id.map(genius_catalog::album_tracks).transpose());
            let yandex = self.yandex_album(yandex_id, title, artist, year);
            let failed = || ServiceError::new("api", "album catalogue request failed");
            (
                yandex,
                deezer.join().unwrap_or_else(|_| Err(failed())),
                genius.join().unwrap_or_else(|_| Err(failed())),
            )
        });
        let mut error = None;
        let mut tracks = Vec::new();
        match yandex {
            Ok(Some(data)) => {
                for value in rows(&data, "tracks") {
                    if let Some(track) = yandex_track(value, false) {
                        let isrcs = text(value, "isrc").map(str::to_owned).into_iter().collect();
                        add_album_row(&mut tracks, track, isrcs, true);
                    }
                }
            }
            Ok(None) => {}
            Err(failure) => error = Some(failure),
        }
        match deezer {
            Ok(list) => {
                let primary = tracks.is_empty();
                for song in list {
                    let isrcs = song.isrc.clone().into_iter().collect();
                    add_album_row(&mut tracks, deezer_track(song), isrcs, primary);
                }
            }
            Err(failure) => error = Some(failure),
        }
        match genius {
            Ok(Some(songs)) => {
                let primary = tracks.is_empty();
                for song in songs {
                    if let Some(track) = genius_track(song, None) {
                        add_album_row(&mut tracks, track, Vec::new(), primary);
                    }
                }
            }
            Ok(None) => {}
            Err(failure) => error = Some(failure),
        }
        self.recovered_album(source, id, title, artist, year, &mut tracks);
        self.known_audio
            .attach(&mut tracks, self.collection.recent_audio());
        self.decorate_row_likes(&mut tracks);
        match error {
            Some(error) if tracks.is_empty() => Err(error),
            _ => Ok(tracks),
        }
    }

    fn yandex_album(
        &self,
        id: Option<&str>,
        title: &str,
        artist: &str,
        year: Option<i64>,
    ) -> Result<Option<Value>, ServiceError> {
        if let Some(id) = id {
            return self.music.handle("album", &json!({ "id": id })).map(Some);
        }
        let data = self.music.handle(
            "search",
            &json!({ "type": "album", "query": format!("{artist} {title}") }),
        )?;
        let mut matches = rows(&data, "albums").iter().filter(|album| {
            text(album, "title").is_some_and(|candidate| normalized(candidate) == normalized(title))
                && rows(album, "artists").iter().any(|credit| {
                    credit
                        .as_str()
                        .is_some_and(|name| normalized(name) == normalized(artist))
                })
                && year.is_none_or(|year| album.get("year").and_then(Value::as_i64) == Some(year))
        });
        match (
            matches.next().and_then(|album| text(album, "id")),
            matches.next(),
        ) {
            (Some(id), None) => self.yandex_album(Some(id), title, artist, year),
            _ => Ok(None),
        }
    }

    fn yandex_page(&self, name: &str, id: Option<&str>) -> Result<Option<Value>, ServiceError> {
        if let Some(id) = id {
            return self.music.handle("artist", &json!({ "id": id })).map(Some);
        }
        let data = self
            .music
            .handle("search", &json!({ "type": "artist", "query": name }))?;
        let mut matches = rows(&data, "artists").iter().filter(|artist| {
            text(artist, "name").is_some_and(|candidate| normalized(candidate) == normalized(name))
        });
        match (
            matches.next().and_then(|artist| text(artist, "id")),
            matches.next(),
        ) {
            (Some(id), None) => self.yandex_page(name, Some(id)),
            _ => Ok(None),
        }
    }

    fn local_tracks(
        &self,
        matches: impl Fn(&str) -> bool,
        limit: usize,
    ) -> impl Iterator<Item = CollectionTrack> + '_ {
        self.local
            .matching_tracks(matches, limit)
            .into_iter()
            .map(|view| self.collection.local_track(&view, false))
    }

    /// Capture the displayed order and defer resolution to the player's current and next rows.
    pub fn play_rows(
        self: &Arc<Self>,
        rows: Vec<ArtistTrack>,
        index: usize,
    ) -> Result<super::media::MediaState, ServiceError> {
        if index >= rows.len() || rows.len() > super::collection::MAX_COLLECTION_QUEUE {
            return Err(ServiceError::new("input", "invalid artist queue"));
        }
        let mut queue = Vec::with_capacity(rows.len());
        for mut row in rows {
            if row.sources.len() > 32 {
                return Err(ServiceError::new("input", "too many sources"));
            }
            for item in std::iter::once(&row.track).chain(&row.sources) {
                if item.id.is_empty()
                    || item.id.len() > 128
                    || item.id.bytes().any(|b| b.is_ascii_control())
                    || item.title.len() > 512
                    || item.artists.len() > 16
                    || item.artists.iter().any(|name| name.len() > 512)
                    || !matches!(
                        item.source.as_str(),
                        "local"
                            | "yandex"
                            | "hitmoz"
                            | "drivemusic"
                            | "audius"
                            | "genius"
                            | "musicbrainz"
                            | "deezer"
                            | FKCENSOR
                            | super::replacements::LIBERTY
                    )
                {
                    return Err(ServiceError::new("input", "invalid artist row"));
                }
            }
            row.track = row.track.clean();
            row.sources = row
                .sources
                .into_iter()
                .map(CollectionTrack::clean)
                .collect();
            row.isrcs.clear();
            let mut item = CollectionService::queue_metadata(&row.track);
            item.artist_row = Some(Arc::new(ArtistRecording {
                service: Arc::downgrade(self),
                row,
            }));
            queue.push(item);
        }
        Ok(self.collection.play_queue(queue, index))
    }

    pub fn resolve(&self, row: ArtistTrack) -> Result<Option<CollectionTrack>, ServiceError> {
        self.resolve_current(row, || false)
    }

    fn resolve_current(
        &self,
        row: ArtistTrack,
        stale: impl Fn() -> bool,
    ) -> Result<Option<CollectionTrack>, ServiceError> {
        if row.track.title.len() > 512
            || row.track.artists.len() > 16
            || row.sources.len() > 32
            || row.track.artists.iter().any(|artist| artist.len() > 512)
        {
            return Err(ServiceError::new("input", "invalid recording metadata"));
        }
        // Prefer the exact selected file over a namesake from the same library.
        if row.track.source == LOCAL_SOURCE
            && self
                .music
                .stream_url_cached(&row.track.key(), false)
                .is_ok()
        {
            return Ok(Some(row.track));
        }
        if self.music.music_edition() == TrackSearchEdition::Uncensored {
            if let Some(stream) = row
                .replacement_origin()
                .and_then(|origin| self.music.indexed_stream(&origin, None, false))
            {
                let mut result = row.track;
                result.id = stream.key.track_id().to_owned();
                result.source = stream.key.source().to_owned();
                result.available = true;
                return Ok(Some(result));
            }
        }
        if stale() {
            return Err(ServiceError::new("stale", "playback changed"));
        }
        let credit = normalized(&row.track.artists.join(", "));
        if let Some(track) = self
            .local_tracks(|artist| normalized(artist) == credit, usize::MAX)
            .filter(|track| {
                track.available
                    && (row.sources.iter().any(|source| source.key() == track.key())
                        || same_metadata(&row.track, track))
            })
            .find(|track| self.music.stream_url_cached(&track.key(), false).is_ok())
        {
            return Ok(Some(track));
        }
        audio::resolve(self.music.clone(), row, stale)
    }
}

fn external_audio_queries(artists: &[String], title: &str) -> Vec<String> {
    let full = format!("{} {title}", artists.join(" "));
    let mut queries = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let individual = artists
        .iter()
        .take(4)
        .map(|artist| format!("{artist} {title}"));
    for query in std::iter::once(full)
        .chain(individual)
        .chain(std::iter::once(title.to_owned()))
    {
        let query = query.trim();
        if !query.is_empty() && seen.insert(normalized(query)) {
            queries.push(query.to_owned());
        }
    }
    queries
}

fn artist_credits(track: &CollectionTrack) -> std::collections::BTreeSet<String> {
    // Genius provides a list; HitMoz can put the entire credit in one string.
    track
        .artists
        .iter()
        .flat_map(|credit| ewo_music_core::split_credits(credit))
        .map(|name| normalized(&name))
        .filter(|credit| !credit.is_empty())
        .collect()
}

#[derive(Default)]
struct PartialCreditMatch {
    first: Option<CollectionTrack>,
    ambiguous: bool,
}

impl PartialCreditMatch {
    fn consider(&mut self, track: &CollectionTrack) {
        match &self.first {
            Some(first) if first.source != track.source || first.id != track.id => {
                self.ambiguous = true
            }
            Some(_) => {}
            None => self.first = Some(track.clone()),
        }
    }

    fn unique(self) -> Option<CollectionTrack> {
        if self.ambiguous {
            None
        } else {
            self.first
        }
    }
}

fn partial_credit_matches(target: &CollectionTrack, candidate: &CollectionTrack) -> bool {
    if target.source != GENIUS || version(target) != version(candidate) {
        return false;
    }
    let title = normalized(genius_title(&target.title));
    if title.is_empty() || title != normalized(&candidate.title) {
        return false;
    }
    if target.duration_ms.is_some_and(|expected| {
        !candidate.duration_ms.is_some_and(|actual| {
            expected > 0 && actual > 0 && expected.abs_diff(actual) <= DURATION_TOLERANCE_MS
        })
    }) {
        return false;
    }
    let expected = artist_credits(target);
    let actual = artist_credits(candidate);
    !actual.is_empty() && actual.len() < expected.len() && actual.is_subset(&expected)
}

fn external_match(target: &CollectionTrack, candidate: &CollectionTrack) -> bool {
    if same_metadata(target, candidate) {
        return true;
    }
    if target.source != GENIUS
        || target.duration_ms.is_some()
        || version(target) != version(candidate)
    {
        return false;
    }
    let target_title = normalized(genius_title(&target.title));
    let candidate_title = normalized(&candidate.title);
    let credits = artist_credits(target);
    !target_title.is_empty()
        && target_title == candidate_title
        && !credits.is_empty()
        && credits == artist_credits(candidate)
}

fn add_yandex(page: &mut ArtistPage, data: &Value) {
    if let Some(artist) = data.get("artist") {
        if let Some(name) = text(artist, "name") {
            page.name = name.to_owned();
        }
        page.yandex_id = text(artist, "id").map(str::to_owned);
        page.cover_url = text(artist, "coverUrl").map(str::to_owned);
    }
    page.albums = rows(data, "albums")
        .iter()
        .take(60)
        .filter_map(|album| {
            Some(ArtistAlbum {
                source: YANDEX_SOURCE,
                id: text(album, "id")?.to_owned(),
                title: text(album, "title")?.to_owned(),
                artist: rows(album, "artists")
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or(&page.name)
                    .to_owned(),
                year: album.get("year").and_then(Value::as_i64),
                cover_url: text(album, "coverUrl").map(str::to_owned),
                genius_id: None,
            })
        })
        .collect();
    for (index, value) in rows(data, "tracks").iter().take(100).enumerate() {
        if let Some(track) = yandex_track(value, false) {
            let isrcs = text(value, "isrc").map(str::to_owned).into_iter().collect();
            add_track(&mut page.tracks, track, isrcs, index < 10);
        }
    }
}

fn add_genius(page: &mut ArtistPage, catalog: genius_catalog::Catalog) {
    if catalog.incomplete {
        page.failed_sources.push(GENIUS);
    }
    let mut album_ids = std::collections::HashSet::new();
    for album in catalog.albums {
        let title = genius_title(&album.name);
        if title.is_empty() || !album_ids.insert(album.id) {
            continue;
        }
        let year = album.release_date_components.and_then(|date| date.year);
        let mut matches = page.albums.iter_mut().filter(|known| {
            known.source == YANDEX_SOURCE
                && known.genius_id.is_none()
                && year.is_some()
                && year == known.year
                && normalized(title) == normalized(&known.title)
        });
        if let (Some(known), None) = (matches.next(), matches.next()) {
            known.genius_id = Some(album.id.to_string());
        } else {
            page.albums.push(ArtistAlbum {
                source: GENIUS,
                id: album.id.to_string(),
                title: title.to_owned(),
                artist: page.name.clone(),
                year,
                cover_url: album
                    .cover_art_thumbnail_url
                    .as_deref()
                    .and_then(genius_catalog::cover_url),
                genius_id: None,
            });
        }
    }
    for song in catalog.songs {
        if let Some(track) = genius_track(song, Some((catalog.artist.id, &page.name))) {
            add_track(&mut page.tracks, track, Vec::new(), false);
        }
    }
}

fn genius_track(
    song: genius_catalog::Song,
    artist: Option<(u64, &str)>,
) -> Option<CollectionTrack> {
    let mut primary = song.primary_artists;
    if primary.is_empty() {
        primary.push(song.primary_artist);
    }
    let credits = primary
        .into_iter()
        .chain(song.featured_artists)
        .collect::<Vec<_>>();
    let title = genius_title(&song.title);
    if title.is_empty()
        || artist.is_some_and(|(id, _)| !credits.iter().any(|credit| credit.id == id))
    {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    let artists = credits
        .into_iter()
        .filter(|credit| seen.insert(credit.id))
        .map(|credit| {
            artist.filter(|(id, _)| *id == credit.id).map_or_else(
                || genius_title(&credit.name).to_owned(),
                |(_, name)| name.to_owned(),
            )
        })
        .collect();
    Some(CollectionTrack {
        recording_sources: Vec::new(),
        saved_recording: None,
        source: GENIUS.to_owned(),
        id: song.id.to_string(),
        title: title.to_owned(),
        artists,
        artist_ids: Vec::new(),
        genres: Vec::new(),
        album: None,
        album_id: None,
        duration_ms: None,
        cover_url: None,
        available: false,
        liked: false,
        version: None,
    })
}

fn genius_title(title: &str) -> &str {
    let title = title.trim();
    let Some((base, suffix)) = title
        .strip_suffix(')')
        .and_then(|title| title.rsplit_once(" ("))
    else {
        return title;
    };
    let translated_demo = matches!(
        base.split_whitespace()
            .next()
            .map(str::to_lowercase)
            .as_deref(),
        Some("дэмо" | "демо")
    ) && lyrics_version_words(suffix) == ["demo"];
    if base.chars().any(is_cyrillic)
        && suffix.chars().any(|ch| ch.is_ascii_alphabetic())
        && !suffix.chars().any(is_cyrillic)
        && (lyrics_version_words(suffix).is_empty() || translated_demo)
    {
        base.trim_end()
    } else {
        title
    }
}

fn is_cyrillic(ch: char) -> bool {
    ('\u{0400}'..='\u{052f}').contains(&ch)
}

fn deezer_track(song: deezer::Track) -> CollectionTrack {
    let mut artists: Vec<_> = song
        .contributors
        .into_iter()
        .map(|credit| credit.name)
        .collect();
    if artists.is_empty() {
        artists.push(song.artist.name);
    }
    CollectionTrack {
        recording_sources: Vec::new(),
        saved_recording: None,
        source: deezer::SOURCE.to_owned(),
        id: song.id.to_string(),
        title: song.title,
        artists,
        artist_ids: Vec::new(),
        genres: Vec::new(),
        album: None,
        album_id: None,
        duration_ms: song
            .duration
            .checked_mul(1000)
            .filter(|duration| *duration > 0),
        cover_url: None,
        available: false,
        liked: false,
        version: None,
    }
}

fn metadata_track(recording: Recording) -> Option<(CollectionTrack, Vec<String>)> {
    if recording.id.is_empty() || recording.title.trim().is_empty() || recording.credits.is_empty()
    {
        return None;
    }
    let track = CollectionTrack {
        recording_sources: Vec::new(),
        saved_recording: None,
        source: MUSICBRAINZ.to_owned(),
        id: recording.id,
        title: recording.title,
        artists: recording
            .credits
            .into_iter()
            .map(|credit| credit.name)
            .collect(),
        artist_ids: Vec::new(),
        genres: Vec::new(),
        album: None,
        album_id: None,
        duration_ms: recording.length,
        cover_url: None,
        available: false,
        liked: false,
        version: (!recording.disambiguation.is_empty()).then_some(recording.disambiguation),
    };
    Some((track, recording.isrcs))
}

fn add_album_row(
    rows: &mut Vec<ArtistTrack>,
    track: CollectionTrack,
    isrcs: Vec<String>,
    primary: bool,
) {
    if primary {
        rows.push(ArtistTrack {
            preferred: None,
            sources: vec![track.clone()],
            track,
            isrcs,
            popular: false,
        });
    } else {
        add_track(rows, track, isrcs, false);
    }
}

fn add_track(
    rows: &mut Vec<ArtistTrack>,
    track: CollectionTrack,
    isrcs: Vec<String>,
    popular: bool,
) {
    let key = track.key();
    let exact = rows
        .iter()
        .position(|row| row.sources.iter().any(|existing| existing.key() == key));
    let matching_isrc = |row: &ArtistTrack| {
        version(&row.track) == version(&track) && isrcs.iter().any(|id| row.isrcs.contains(id))
    };
    let index = exact
        .or_else(|| unique_match(rows, matching_isrc))
        .or_else(|| {
            unique_match(rows, |row| {
                let conflicting_mbid = track.source == MUSICBRAINZ
                    && row.sources.iter().any(|item| item.source == MUSICBRAINZ);
                !conflicting_mbid
                    && (row.isrcs.is_empty() || isrcs.is_empty())
                    && (same_metadata(&row.track, &track)
                        || (track.source == GENIUS
                            && row.track.source != GENIUS
                            && same_credit_and_title(&row.track, &track)))
            })
        });
    if let Some(row) = index.and_then(|index| rows.get_mut(index)) {
        if !row.sources.iter().any(|item| item.key() == track.key()) {
            row.sources.push(track);
        }
        row.isrcs.extend(isrcs);
        row.popular |= popular;
    } else {
        rows.push(ArtistTrack {
            preferred: None,
            sources: vec![track.clone()],
            track,
            isrcs,
            popular,
        });
    }
}

fn unique_match(rows: &[ArtistTrack], matches: impl Fn(&ArtistTrack) -> bool) -> Option<usize> {
    let mut positions = rows.iter().enumerate().filter(|(_, row)| matches(row));
    match (positions.next(), positions.next()) {
        (Some((index, _)), None) => Some(index),
        _ => None,
    }
}

pub(super) fn normalized(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        // Some catalogues send decomposed Cyrillic in artist and release titles.
        .replace("и\u{306}", "й")
        .replace("е\u{308}", "ё")
}

pub(super) fn has_artist(credit: &str, artist: &str) -> bool {
    normalized(credit) == normalized(artist)
        || ewo_music_core::split_credits(credit)
            .iter()
            .any(|part| normalized(part) == normalized(artist))
}

fn version(track: &CollectionTrack) -> String {
    normalized(track.version.as_deref().unwrap_or_default())
}

fn same_metadata(left: &CollectionTrack, right: &CollectionTrack) -> bool {
    same_credit_and_title(left, right)
        && matches!((left.duration_ms, right.duration_ms), (Some(a), Some(b))
            if a > 0 && b > 0 && a.abs_diff(b) <= DURATION_TOLERANCE_MS)
}

fn same_credit_and_title(left: &CollectionTrack, right: &CollectionTrack) -> bool {
    let title = normalized(&left.title);
    let artists = artist_credits(left);
    !title.is_empty()
        && !artists.is_empty()
        && title == normalized(&right.title)
        && artists == artist_credits(right)
        && version(left) == version(right)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
}

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(source: &str, id: &str, title: &str, duration_ms: i64) -> CollectionTrack {
        CollectionTrack {
            recording_sources: Vec::new(),
            saved_recording: None,
            source: source.into(),
            id: id.into(),
            title: title.into(),
            artists: vec!["Artist".into()],
            artist_ids: Vec::new(),
            genres: Vec::new(),
            album: None,
            album_id: None,
            duration_ms: Some(duration_ms),
            cover_url: None,
            available: true,
            liked: false,
            version: None,
        }
    }

    #[test]
    fn alternate_stream_requires_the_same_credit_version_and_duration() {
        let selected = track(HITMOZ_SOURCE, "1", "Song", 127000);
        let mut remix = track(DRIVEMUSIC_SOURCE, "3", "Song", 127000);
        remix.version = Some("Remix".into());
        let mut recording = ArtistRecording {
            service: std::sync::Weak::new(),
            row: ArtistTrack {
                preferred: None,
                track: selected.clone(),
                sources: vec![
                    selected.clone(),
                    track(DRIVEMUSIC_SOURCE, "2", "Song", 128000),
                    remix,
                    track(DRIVEMUSIC_SOURCE, "4", "Song", 31000),
                ],
                isrcs: vec![],
                popular: false,
            },
        };
        let current = CollectionService::queue_metadata(&selected);
        for (index, accepted) in [(1, true), (2, false), (3, false)] {
            recording.row.preferred = Some(recording.row.sources[index].key());
            assert_eq!(recording.preferred(false).is_some(), accepted);
            assert_eq!(recording.preferred(true).is_some(), accepted);
        }
        for original in [false, true] {
            let options: Vec<_> = recording
                .alternatives(&current, HITMOZ_SOURCE, original)
                .collect();
            assert_eq!(options.len(), 1);
            assert_eq!(options[0].0.track_id(), "2");
            assert_eq!(options[0].1, original);
        }
    }

    #[test]
    fn primary_album_preserves_duplicate_occurrences_even_without_yandex() {
        let mut rows = Vec::new();
        for id in ["first", "reprise", "first"] {
            add_album_row(&mut rows, track("deezer", id, id, 100000), vec![], true);
        }
        add_album_row(
            &mut rows,
            track("genius", "42", "reprise", 100000),
            vec![],
            false,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].track.id, rows[2].track.id);
        assert_eq!(rows[1].sources.len(), 2);
    }

    #[test]
    fn album_catalogues_keep_yandex_order_and_merge_deezer_recording_ids() {
        let mut rows = Vec::new();
        add_track(
            &mut rows,
            track(YANDEX_SOURCE, "20", "Opening", 180_500),
            vec!["ISRC-A".into()],
            false,
        );
        add_track(
            &mut rows,
            track(YANDEX_SOURCE, "10", "Closing", 200_000),
            Vec::new(),
            false,
        );
        let song: deezer::Track = serde_json::from_value(json!({
            "id": 200, "title": "Opening", "duration": 180,
            "artist": { "name": "Artist" }, "isrc": "ISRC-A"
        }))
        .expect("Deezer tracklist item");
        let isrcs = song.isrc.clone().into_iter().collect();
        add_track(&mut rows, deezer_track(song), isrcs, false);
        let mut bonus = track(deezer::SOURCE, "300", "Bonus", 120_000);
        bonus.available = false;
        add_track(&mut rows, bonus, Vec::new(), false);
        assert_eq!(
            rows.iter()
                .map(|row| row.track.title.as_str())
                .collect::<Vec<_>>(),
            ["Opening", "Closing", "Bonus"]
        );
        assert_eq!(rows[0].sources.len(), 2);
        assert!(rows[0].track.available);
        assert!(!rows[0].sources[1].available);
    }

    #[test]
    fn genius_translation_merges_into_the_unique_matching_recording() {
        let mut rows = Vec::new();
        let mut genius = track(GENIUS, "2", genius_title("Ма, я лаю (Ma, I Barking)"), 0);
        genius.duration_ms = None;
        genius.available = false;
        add_track(
            &mut rows,
            track(HITMOZ_SOURCE, "1", "Ма, я лаю", 180_000),
            Vec::new(),
            false,
        );
        add_track(&mut rows, genius, Vec::new(), false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].track.source, HITMOZ_SOURCE);
        assert_eq!(rows[0].sources.len(), 2);
        assert_eq!(genius_title("Ма, я лаю (Live)"), "Ма, я лаю (Live)");
    }

    #[test]
    fn partial_credit_accepts_a_unique_collaboration_but_not_competing_recordings() {
        let mut target = track(GENIUS, "1", "2020", 0);
        target.duration_ms = None;
        target.artists = vec!["собакой сдохъ".into(), "полья".into()];
        let mut candidate = track(HITMOZ_SOURCE, "2", "2020", 185_000);
        candidate.artists = vec!["полья".into()];
        assert!(
            external_audio_queries(&target.artists, &target.title).contains(&"полья 2020".into())
        );
        assert!(partial_credit_matches(&target, &candidate));
        assert!(!external_match(&target, &candidate));

        let mut matches = PartialCreditMatch::default();
        matches.consider(&candidate);
        matches.consider(&candidate);
        assert_eq!(matches.unique().map(|track| track.id), Some("2".into()));

        let mut matches = PartialCreditMatch::default();
        matches.consider(&candidate);
        candidate.id = "3".into();
        matches.consider(&candidate);
        assert!(matches.unique().is_none());

        candidate.title = "2020 (Live)".into();
        assert!(!partial_credit_matches(&target, &candidate));
        candidate.title = "2020".into();
        candidate.artists = vec!["другой исполнитель".into()];
        assert!(!partial_credit_matches(&target, &candidate));
        candidate.artists = vec!["полья".into()];
        target.duration_ms = Some(120_000);
        assert!(!partial_credit_matches(&target, &candidate));
    }

    #[test]
    fn album_sources_follow_exact_recording_without_reordering() {
        let known = audio::KnownAudio::default();
        let mut first = track(deezer::SOURCE, "1", "Девочка", 188000);
        first.artists = vec!["Автостопом по фазе сна".into()];
        let mut second = track(GENIUS, "2", "ало я в мясо", 0);
        second.duration_ms = None;
        second.artists = vec!["полья".into(), "собакой сдохъ".into()];
        let mut external = first.clone();
        external.source = HITMOZ_SOURCE.into();
        let mut recent = second.clone();
        recent.source = HITMOZ_SOURCE.into();
        recent.duration_ms = Some(130000);
        recent.artists.reverse();
        let mut wrong = external.clone();
        wrong.id = "3".into();
        wrong.duration_ms = Some(30000);
        let mut card = Vec::new();
        add_track(&mut card, external, vec![], false);
        add_track(&mut card, wrong, vec![], false);
        known.remember(&card);
        let mut album = Vec::new();
        add_album_row(&mut album, first, vec![], true);
        add_album_row(&mut album, second, vec![], true);
        known.attach(&mut album, std::iter::once(recent));
        assert_eq!(album.len(), 2);
        for (index, row) in album.iter().enumerate() {
            assert_eq!(row.track.id, (index + 1).to_string());
            assert_eq!(row.sources.len(), 2);
            assert_eq!(row.sources[1].source, HITMOZ_SOURCE);
        }
    }

    #[test]
    #[ignore = "requires live public music catalogues"]
    fn live_album_recordings() {
        let root = std::env::temp_dir().join(format!("ewo-live-edition-{}", std::process::id()));
        let config = Arc::new(crate::core::config::ConfigStore::load(&root).expect("config"));
        config
            .set_music_edition(TrackSearchEdition::Uncensored)
            .expect("edition");
        let music = Arc::new(MusicService::with_config(root.join("token"), config).expect("music"));
        music.attach_hitmoz(Arc::new(HitMozService::new().expect("public catalogue")));
        for (source, title, artists, duration, expected) in [
            (
                deezer::SOURCE,
                "Девочка",
                vec!["Автостопом по фазе сна"],
                Some(188000),
                188000,
            ),
            (
                GENIUS,
                "ало я в мясо",
                vec!["полья", "собакой сдохъ"],
                None,
                130000,
            ),
        ] {
            let mut item = track(source, "1", title, 0);
            item.artists = artists.into_iter().map(String::from).collect();
            item.duration_ms = duration;
            item.available = false;
            let mut rows = Vec::new();
            add_album_row(&mut rows, item.clone(), vec![], true);
            let start = std::time::Instant::now();
            let found = audio::resolve(music.clone(), rows.remove(0), || false)
                .expect("search")
                .expect("full track");
            assert!(external_match(&item, &found));
            assert!(found
                .duration_ms
                .is_some_and(|n| n.abs_diff(expected) <= 2000));
            assert!(
                !music
                    .stream_url_cached(&found.key(), false)
                    .expect("stream")
                    .preview
            );
            eprintln!(
                "{title}: {} {} {:?}",
                found.source,
                found.id,
                start.elapsed()
            );
        }
    }

    #[test]
    fn external_audio_uses_the_full_credit_and_matches_joint_tracks() {
        for title in ["От ножа", "пауки"] {
            let mut target = track(GENIUS, "1", title, 0);
            target.duration_ms = None;
            target.artists = vec!["полья".into(), "собакой сдохъ".into()];
            let mut candidate = track(HITMOZ_SOURCE, "2", title, 169_000);
            assert_eq!(
                external_audio_queries(&target.artists, title)[0],
                format!("полья собакой сдохъ {title}")
            );
            candidate.artists = vec!["полья, собакой сдохъ".into()];
            assert!(external_match(&target, &candidate));
            candidate.artists = vec!["собакой сдохъ, полья".into()];
            assert!(external_match(&target, &candidate));
            candidate.artists = vec!["полья, другой исполнитель".into()];
            assert!(!external_match(&target, &candidate));
        }
    }

    #[test]
    fn external_audio_matches_translated_genius_demo_title() {
        let mut target = track(GENIUS, "1", "Дэмо номер три (demo number three)", 0);
        target.duration_ms = None;
        let mut candidate = track(DRIVEMUSIC_SOURCE, "2", "Дэмо номер три", 102_000);
        assert!(external_match(&target, &candidate));
        candidate.title.push_str(" (Live)");
        assert!(!external_match(&target, &candidate));
        candidate.title = "Дэмо номер три".into();
        candidate.artists[0] = "Other artist".into();
        assert!(!external_match(&target, &candidate));
    }

    #[test]
    fn genius_without_duration_does_not_pick_between_two_recordings() {
        let mut rows = Vec::new();
        add_track(
            &mut rows,
            track(YANDEX_SOURCE, "1", "Song", 170_000),
            Vec::new(),
            false,
        );
        add_track(
            &mut rows,
            track(HITMOZ_SOURCE, "2", "Song", 200_000),
            Vec::new(),
            false,
        );
        let mut genius = track(GENIUS, "3", "Song", 0);
        genius.duration_ms = None;
        add_track(&mut rows, genius, Vec::new(), false);
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn cross_catalogue_matches_do_not_merge_versions_or_conflicting_isrcs() {
        let mut rows = Vec::new();
        let original = track(YANDEX_SOURCE, "1", "Song", 180_000);
        let same = track(HITMOZ_SOURCE, "2", "  song ", 180_900);
        let mut live = track(YANDEX_SOURCE, "3", "Song", 180_000);
        live.version = Some("Live".into());
        add_track(&mut rows, original, vec!["ISRC-A".into()], true);
        add_track(&mut rows, same, Vec::new(), false);
        add_track(&mut rows, live, Vec::new(), false);
        add_track(
            &mut rows,
            track(MUSICBRAINZ, "4", "Song", 180_100),
            vec!["ISRC-B".into()],
            false,
        );

        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].sources.len(), 2);
        assert!(rows[0].popular);
    }

    #[test]
    fn unknown_duration_or_different_credit_is_not_an_audio_match() {
        let target = track(MUSICBRAINZ, "1", "Song", 180_000);
        let mut candidate = track(HITMOZ_SOURCE, "2", "Song", 180_000);
        candidate.artists.push("Another artist".into());
        assert!(!same_metadata(&target, &candidate));
        candidate.artists.pop();
        candidate.duration_ms = None;
        assert!(!same_metadata(&target, &candidate));
    }
}
