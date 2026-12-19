//! Catalog metadata remains available independently of the playback edition.
use super::*;
use crate::plugin::services::replacements::{is_synthetic, Album, Feed, Index, FKCENSOR};

impl ArtistService {
    pub(super) fn recovered_page(&self, page: &mut ArtistPage) {
        let Some(cache) = self
            .music
            .replacements
            .as_ref()
            .and_then(|index| index.catalog())
        else {
            return;
        };
        let index = &cache.index;
        let artist_id = page.yandex_id.as_deref();
        for row in &mut page.tracks {
            self.attach_replacement(row);
        }
        let existing: std::collections::HashSet<_> = page
            .tracks
            .iter()
            .flat_map(|row| {
                row.sources
                    .iter()
                    .filter(|track| track.source == YANDEX_SOURCE)
                    .map(|track| track.id.clone())
            })
            .collect();
        for (id, album) in &index.albums {
            if !album.artists.iter().any(|artist| {
                artist_id
                    .zip(artist.id().as_deref())
                    .is_some_and(|(a, b)| a == b)
                    || (artist_id.is_none() && normalized(&artist.name) == normalized(&page.name))
            }) {
                continue;
            }
            let Some(title) = album
                .title
                .as_deref()
                .filter(|title| !title.trim().is_empty())
            else {
                continue;
            };
            let already_listed = page
                .albums
                .iter()
                .any(|known| known.source == YANDEX_SOURCE && known.id == *id)
                || page
                    .albums
                    .iter()
                    .filter(|known| same_album(album, &known.title, &known.artist, known.year))
                    .take(2)
                    .count()
                    == 1;
            if !already_listed {
                page.albums.push(ArtistAlbum {
                    source: FKCENSOR,
                    id: id.clone(),
                    title: title.to_owned(),
                    artist: page.name.clone(),
                    year: album.year(),
                    cover_url: None,
                    genius_id: None,
                });
            }
            for track_id in album.volumes.iter().flatten() {
                if !existing.contains(track_id)
                    && index
                        .tracks
                        .get(track_id)
                        .is_some_and(|metadata| metadata.title.is_some())
                {
                    add_track(
                        &mut page.tracks,
                        recovered_track(index, track_id, Some(album)),
                        Vec::new(),
                        false,
                    );
                }
            }
        }
        if let Some(ids) = artist_id.and_then(|id| index.insertions.get(id)) {
            for id in ids.iter().filter(|id| {
                index
                    .tracks
                    .get(*id)
                    .is_some_and(|track| track.title.is_some())
            }) {
                if !existing.contains(id) {
                    add_track(
                        &mut page.tracks,
                        recovered_track(index, id, None),
                        Vec::new(),
                        false,
                    );
                }
            }
        }
    }

    pub(super) fn attach_replacement(&self, row: &mut ArtistTrack) {
        let Some(index) = &self.music.replacements else {
            return;
        };
        let Some(origin) = row
            .sources
            .iter()
            .chain(std::iter::once(&row.track))
            .find(|track| track.source == YANDEX_SOURCE || track.source == FKCENSOR)
        else {
            return;
        };
        let mut alternatives = Vec::new();
        let id = origin.id.split(':').next().unwrap_or(&origin.id);
        for feed in [Feed::FkCensor, Feed::Liberty] {
            if (is_synthetic(id) && feed != Feed::FkCensor) || !index.has_audio(feed, id) {
                continue;
            }
            let mut candidate = origin.clone();
            candidate.id = id.to_owned();
            candidate.source = feed.source().to_owned();
            candidate.available = true;
            candidate.liked = false;
            if !row
                .sources
                .iter()
                .any(|track| track.key() == candidate.key())
            {
                alternatives.push(candidate);
            }
        }
        row.sources.extend(alternatives);
    }

    pub(super) fn recovered_album(
        &self,
        source: &str,
        id: &str,
        title: &str,
        artist: &str,
        year: Option<i64>,
        rows: &mut Vec<ArtistTrack>,
    ) {
        if let Some(cache) = self
            .music
            .replacements
            .as_ref()
            .and_then(|index| index.catalog())
        {
            let index = &cache.index;
            let exact = matches!(source, YANDEX_SOURCE | FKCENSOR)
                .then(|| index.albums.get(id))
                .flatten();
            let album = exact.or_else(|| {
                let mut matches = index
                    .albums
                    .values()
                    .filter(|album| same_album(album, title, artist, year));
                let first = matches.next()?;
                matches.next().is_none().then_some(first)
            });
            if let Some(album) = album {
                merge_album(rows, index, album, exact.is_some());
            }
        }
        for row in rows {
            self.attach_replacement(row);
        }
    }

    pub(super) fn recovered_search(
        &self,
        query: &str,
        mode: SearchMode,
        limit: usize,
        rows: &mut Vec<ArtistTrack>,
    ) {
        let Some(cache) = self
            .music
            .replacements
            .as_ref()
            .and_then(|index| index.catalog())
        else {
            return;
        };
        let index = &cache.index;
        for (id, metadata) in &index.tracks {
            let Some(title) = metadata.title.as_deref() else {
                continue;
            };
            let artists = metadata
                .artists
                .iter()
                .map(|artist| artist.name.clone())
                .collect::<Vec<_>>();
            let found = match mode {
                SearchMode::Artist => artists.iter().any(|artist| has_artist(artist, query)),
                SearchMode::Title => {
                    TrackSearchEdition::Uncensored.matches_query(query, title, &artists)
                }
            };
            if found {
                add_track(rows, recovered_track(index, id, None), Vec::new(), false);
                if rows.len() >= limit {
                    break;
                }
            }
        }
    }
}

impl MusicService {
    pub(in crate::plugin::services) fn recovered_for_mix(
        &self,
        name: &str,
        limit: usize,
    ) -> Vec<super::super::media::MediaTrack> {
        let Some(cache) = self.replacements.as_ref().and_then(|index| index.catalog()) else {
            return Vec::new();
        };
        let index = &cache.index;
        index
            .tracks
            .iter()
            .filter(|(id, track)| {
                index.audio.contains_key(*id)
                    && track
                        .title
                        .as_ref()
                        .is_some_and(|title| !title.trim().is_empty())
                    && track
                        .artists
                        .iter()
                        .any(|artist| normalized(&artist.name) == normalized(name))
            })
            .take(limit)
            .map(|(id, _)| CollectionService::queue_metadata(&recovered_track(index, id, None)))
            .collect()
    }
}

fn same_album(album: &Album, title: &str, artist: &str, year: Option<i64>) -> bool {
    album
        .title
        .as_deref()
        .is_some_and(|name| normalized(genius_title(title)) == normalized(name))
        && album
            .artists
            .iter()
            .any(|credit| normalized(&credit.name) == normalized(artist))
        && year.is_some()
        && year == album.year()
}

fn recovered_track(index: &Index, id: &str, album: Option<&Album>) -> CollectionTrack {
    let metadata = index.tracks.get(id);
    let artists = metadata
        .filter(|track| !track.artists.is_empty())
        .map(|track| &track.artists)
        .or_else(|| album.map(|album| &album.artists))
        .into_iter()
        .flatten();
    let (artist_ids, names) = artists
        .filter(|artist| !artist.name.trim().is_empty())
        .map(|artist| (artist.id().unwrap_or_default(), artist.name.clone()))
        .unzip();
    CollectionTrack {
        recording_sources: Vec::new(),
        saved_recording: None,
        source: FKCENSOR.to_owned(),
        id: id.to_owned(),
        title: metadata
            .and_then(|track| track.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| format!("#{id}")),
        artists: names,
        artist_ids,
        genres: Vec::new(),
        album: album.and_then(|album| album.title.clone()),
        album_id: None,
        duration_ms: index.duration(id),
        cover_url: None,
        available: index.audio.contains_key(id),
        liked: false,
        version: metadata.and_then(|track| track.version.clone()),
    }
    .clean()
}

fn merge_album(rows: &mut Vec<ArtistTrack>, index: &Index, album: &Album, exact: bool) {
    let recovered = album
        .volumes
        .iter()
        .flatten()
        .take(300)
        .map(|id| recovered_track(index, id, Some(album)))
        .collect::<Vec<_>>();
    if recovered.is_empty() {
        return;
    }
    let matches = |left: &CollectionTrack, right: &CollectionTrack| {
        (left.source == YANDEX_SOURCE
            && !is_synthetic(&right.id)
            && left.id.split(':').next() == Some(right.id.as_str()))
            || left.key() == right.key()
            || ((left.source == GENIUS || same_metadata(left, right))
                && same_credit_and_title(left, right))
    };
    let mut positions: Vec<_> = rows
        .iter()
        .map(|row| {
            recovered
                .iter()
                .enumerate()
                .filter(|(_, track)| row.sources.iter().any(|source| matches(source, track)))
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        })
        .collect();
    let anchors = positions
        .iter()
        .filter(|positions| !positions.is_empty())
        .count();
    if exact || (anchors >= 2 && anchors * 2 >= rows.len()) {
        // Deezer's album track list can omit featured artists. Only repair a
        // credit inside an already aligned release and at one unique position.
        for (row, positions) in rows.iter().zip(&mut positions) {
            if !positions.is_empty() {
                continue;
            }
            if let Some(index) = unique_recovered_position(&row.track, &recovered) {
                positions.push(index);
            }
        }
    }
    // A partial title match is not enough to combine distinct releases.
    if !exact && positions.iter().any(Vec::is_empty) {
        return;
    }
    let mut slots = vec![None; recovered.len()];
    let mut extras = Vec::new();
    for (row, positions) in std::mem::take(rows).into_iter().zip(positions) {
        if let Some(i) = positions.into_iter().find(|&i| slots[i].is_none()) {
            slots[i] = Some(row);
        } else {
            extras.push(row);
        }
    }
    for (row, recovered) in slots.into_iter().zip(recovered) {
        if let Some(mut row) = row {
            if incomplete_album_credit(&row.track, &recovered) {
                row.track.artists.clone_from(&recovered.artists);
            }
            if !row
                .sources
                .iter()
                .any(|track| track.key() == recovered.key())
            {
                row.sources.push(recovered);
            }
            rows.push(row);
        } else {
            add_album_row(rows, recovered, Vec::new(), true);
        }
    }
    rows.extend(extras);
}

fn unique_recovered_position(
    track: &CollectionTrack,
    recovered: &[CollectionTrack],
) -> Option<usize> {
    let mut matches = recovered
        .iter()
        .enumerate()
        .filter(|(_, candidate)| incomplete_album_credit(track, candidate));
    let (position, _) = matches.next()?;
    matches.next().is_none().then_some(position)
}

fn incomplete_album_credit(track: &CollectionTrack, full: &CollectionTrack) -> bool {
    if track.source != deezer::SOURCE
        || normalized(&track.title) != normalized(&full.title)
        || version(track) != version(full)
        || !matches!((track.duration_ms, full.duration_ms), (Some(a), Some(b)) if a > 0 && b > 0 && a.abs_diff(b) <= DURATION_TOLERANCE_MS)
    {
        return false;
    }
    let partial = artist_credits(track);
    let full = artist_credits(full);
    !partial.is_empty() && partial.len() < full.len() && partial.is_subset(&full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_album_fills_gaps_without_losing_catalogue_ids_or_repeated_positions() {
        let mut index = Index::default();
        index.audio.insert("2".into(), vec!["link".into()]);
        let album = Album {
            volumes: vec![vec!["1".into(), "2".into()], vec!["3".into(), "2".into()]],
            ..Album::default()
        };
        let mut rows = Vec::new();
        for id in ["1", "3"] {
            let mut track = recovered_track(&index, id, None);
            track.source = YANDEX_SOURCE.to_owned();
            add_album_row(&mut rows, track, vec![], true);
        }
        merge_album(&mut rows, &index, &album, true);
        assert_eq!(
            rows.iter()
                .map(|row| row.track.id.as_str())
                .collect::<Vec<_>>(),
            ["1", "2", "3", "2"]
        );
        assert_eq!(rows[2].track.source, YANDEX_SOURCE);
        assert!(rows[1].track.available);
    }

    #[test]
    fn reordered_partial_release_matches_decomposed_cyrillic_titles() {
        let mut index = Index::default();
        let album = Album {
            volumes: vec![vec!["1".into(), "2".into(), "3".into()]],
            ..Album::default()
        };
        index.tracks = serde_json::from_value(json!({
            "1": {"title": "Моя мама пьёт", "artists": [{"name": "CUPSIZE"}], "durationMs": 129_202},
            "2": {"title": "Давай", "artists": [{"name": "CUPSIZE"}], "durationMs": 115_722},
            "3": {"title": "Папик", "artists": [{"name": "CUPSIZE"}, {"name": "17 SEVENTEEN"}], "durationMs": 119_014},
        })).expect("recording metadata");
        let mut second = recovered_track(&index, "2", Some(&album));
        second.source = YANDEX_SOURCE.to_owned();
        let mut first = recovered_track(&index, "1", Some(&album));
        first.source = deezer::SOURCE.to_owned();
        first.id = "11".to_owned();
        first.title = "МОЯ МАМА ПЬЕ\u{308}Т".to_owned();
        first.duration_ms = Some(129_000);
        let mut third = recovered_track(&index, "3", Some(&album));
        third.source = deezer::SOURCE.to_owned();
        third.id = "13".to_owned();
        third.artists.pop();
        third.duration_ms = Some(118_000);
        let mut rows = Vec::new();
        add_album_row(&mut rows, second, vec![], true);
        add_album_row(&mut rows, first, vec![], true);
        add_album_row(&mut rows, third, vec![], true);
        merge_album(&mut rows, &index, &album, false);
        assert_eq!(rows[0].track.id, "11");
        assert_eq!(rows[0].sources[1].id, "1");
        assert_eq!(rows[1].track.id, "2");
        assert_eq!(rows[2].track.id, "13");
        assert_eq!(rows[2].track.artists, ["CUPSIZE", "17 SEVENTEEN"]);
        assert_eq!(rows.len(), 3);
        assert_eq!(normalized("даваи\u{306}"), "давай");
    }
}
