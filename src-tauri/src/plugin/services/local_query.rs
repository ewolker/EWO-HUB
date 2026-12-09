//! Search, filtering and sorting of the local library.
//!
//! The query runs over metadata that is already in memory. It never touches the
//! network, never opens an audio file and never builds a persistent index.

use std::cmp::Ordering;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::local::LocalTrack;

/// One view request of the local library panel.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalQuery {
    pub text: String,
    /// `all`, `available` or `unavailable`.
    pub availability: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    /// `title`, `artist`, `album`, `duration` or `added`.
    pub sort: String,
    /// `asc` or `desc`.
    pub direction: String,
}

/// Facet values of the complete collection, not of the filtered result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalFacets {
    pub artists: Vec<String>,
    pub albums: Vec<String>,
    pub genres: Vec<String>,
}

/// Applies the query to a snapshot. The order is stable: ties fall back to the
/// title and then to the identifier, so equal names do not jump between rows.
pub fn query_tracks(tracks: &[LocalTrack], query: &LocalQuery) -> Vec<LocalTrack> {
    let text = normalize(&query.text);
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let availability = query.availability.as_str();
    let artist = query.artist.as_deref().map(normalize);
    let album = query.album.as_deref().map(normalize);
    let genre = query.genre.as_deref().map(normalize);

    let sort = query.sort.as_str();
    let mut result: Vec<SortRow> = tracks
        .iter()
        .filter(|track| match availability {
            "available" => track.available,
            "unavailable" => !track.available,
            _ => true,
        })
        .filter_map(|track| {
            let metadata = track.effective_metadata();
            if artist
                .as_deref()
                .is_some_and(|value| normalize(&metadata.artist) != value)
            {
                return None;
            }
            if album.as_deref().is_some_and(|value| {
                normalize(metadata.album.as_deref().unwrap_or_default()) != value
            }) {
                return None;
            }
            if genre.as_deref().is_some_and(|value| {
                normalize(metadata.genre.as_deref().unwrap_or_default()) != value
            }) {
                return None;
            }
            if !tokens.is_empty() {
                let haystack = normalize(&format!(
                    "{} {} {} {} {}",
                    metadata.title,
                    metadata.artist,
                    metadata.album.as_deref().unwrap_or_default(),
                    metadata.album_artist.as_deref().unwrap_or_default(),
                    metadata.genre.as_deref().unwrap_or_default()
                ));
                if !tokens.iter().all(|token| haystack.contains(token)) {
                    return None;
                }
            }
            // The sort keys are built once per row: a comparator that
            // lowercases metadata on every comparison is too slow for a big
            // library.
            let primary = match sort {
                "artist" => normalize(&metadata.artist),
                "album" => normalize(metadata.album.as_deref().unwrap_or_default()),
                "duration" | "added" => String::new(),
                _ => normalize(&metadata.title),
            };
            Some(SortRow {
                title: normalize(&metadata.title),
                primary,
                track: track.clone(),
            })
        })
        .collect();

    result.sort_by(|left, right| {
        let order = match sort {
            "duration" => compare_optional(left.track.duration_ms, right.track.duration_ms),
            "added" => left.track.added_at.cmp(&right.track.added_at),
            _ => left.primary.cmp(&right.primary),
        };
        let order = order
            .then_with(|| left.title.cmp(&right.title))
            .then_with(|| left.track.id.cmp(&right.track.id));
        if query.direction == "desc" {
            order.reverse()
        } else {
            order
        }
    });
    result.into_iter().map(|row| row.track).collect()
}

struct SortRow {
    track: LocalTrack,
    /// Normalized sort key except for duration and added, which use numbers.
    primary: String,
    /// Normalized title used as a stable tie-breaker.
    title: String,
}

/// Collects artists, albums and genres of the complete library.
pub fn facets(tracks: &[LocalTrack]) -> LocalFacets {
    let mut artists = HashMap::new();
    let mut albums = HashMap::new();
    let mut genres = HashMap::new();
    for track in tracks {
        let metadata = track.effective_metadata();
        push(&mut artists, &metadata.artist);
        push(&mut albums, metadata.album.as_deref().unwrap_or_default());
        push(&mut genres, metadata.genre.as_deref().unwrap_or_default());
    }
    LocalFacets {
        artists: sorted(artists),
        albums: sorted(albums),
        genres: sorted(genres),
    }
}

fn push(values: &mut HashMap<String, String>, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    let key = normalize(value);
    values.entry(key).or_insert_with(|| value.to_string());
}

fn sorted(values: HashMap<String, String>) -> Vec<String> {
    let mut list: Vec<String> = values.into_values().collect();
    list.sort_by(|left, right| compare_text(left, right));
    list
}

fn compare_text(left: &str, right: &str) -> Ordering {
    normalize(left).cmp(&normalize(right))
}

fn compare_optional(left: Option<i64>, right: Option<i64>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn normalize(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::services::local::TrackMetadata;

    fn track(
        id: &str,
        title: &str,
        artist: &str,
        album: Option<&str>,
        genre: Option<&str>,
    ) -> LocalTrack {
        LocalTrack {
            id: id.to_string(),
            path: format!("C:/music/{id}.mp3"),
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.map(str::to_string),
            album_artist: None,
            track_number: None,
            year: None,
            genre: genre.map(str::to_string),
            duration_ms: Some(180_000),
            cover: None,
            available: true,
            added_at: 1,
            overrides: None,
        }
    }

    fn with_override(mut track: LocalTrack, metadata: TrackMetadata) -> LocalTrack {
        track.overrides = Some(metadata);
        track
    }

    fn query(text: &str) -> LocalQuery {
        LocalQuery {
            text: text.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn search_finds_title_artist_album_and_genre() {
        let tracks = vec![
            track(
                "a",
                "Supermassive Black Hole",
                "Muse",
                Some("Black Holes"),
                Some("Rock"),
            ),
            track(
                "b",
                "Starlight",
                "Muse",
                Some("Black Holes"),
                Some("Alternative"),
            ),
            track(
                "c",
                "Nightcall",
                "Kavinsky",
                Some("OutRun"),
                Some("Electronic"),
            ),
        ];
        assert_eq!(query_tracks(&tracks, &query("supermassive"))[0].id, "a");
        assert_eq!(query_tracks(&tracks, &query("kavinsky"))[0].id, "c");
        assert_eq!(query_tracks(&tracks, &query("outrun"))[0].id, "c");
        assert_eq!(query_tracks(&tracks, &query("alternative"))[0].id, "b");
    }

    #[test]
    fn search_is_case_and_space_insensitive() {
        let tracks = vec![track("a", "Supermassive Black Hole", "Muse", None, None)];
        assert_eq!(query_tracks(&tracks, &query("  MUSE  ")).len(), 1);
        assert_eq!(
            query_tracks(&tracks, &query("SUPERMASSIVE   hole")).len(),
            1
        );
        assert!(query_tracks(&tracks, &query("muse radiohead")).is_empty());
    }

    #[test]
    fn search_uses_user_metadata_overrides() {
        let original = track("a", "Old title", "Old artist", None, None);
        let edited = with_override(
            original,
            TrackMetadata {
                title: Some("New title".to_string()),
                artist: Some("New artist".to_string()),
                ..Default::default()
            },
        );
        assert_eq!(
            query_tracks(std::slice::from_ref(&edited), &query("new title")).len(),
            1
        );
        assert!(query_tracks(&[edited], &query("old title")).is_empty());
    }

    #[test]
    fn availability_and_facet_filters_combine_with_sorting() {
        let mut first = track("a", "Alpha", "Muse", Some("Showbiz"), Some("Rock"));
        first.available = false;
        first.duration_ms = Some(300_000);
        first.added_at = 2;
        let mut second = track("b", "Beta", "Muse", Some("Absolution"), Some("Rock"));
        second.duration_ms = Some(100_000);
        second.added_at = 1;
        let mut third = track("c", "Gamma", "Other", Some("Absolution"), Some("Pop"));
        third.available = false;
        third.duration_ms = Some(200_000);

        let mut request = query("");
        request.availability = "available".to_string();
        request.artist = Some("muse".to_string());
        request.sort = "duration".to_string();
        request.direction = "desc".to_string();
        let result = query_tracks(&[first.clone(), second.clone(), third.clone()], &request);
        assert_eq!(
            result
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );

        request.availability = "all".to_string();
        request.artist = None;
        request.album = Some("Absolution".to_string());
        request.sort = "added".to_string();
        request.direction = "asc".to_string();
        let result = query_tracks(&[first, second, third], &request);
        assert_eq!(
            result
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "c"]
        );
    }

    #[test]
    fn facets_cover_the_complete_collection_case_insensitively() {
        let tracks = vec![
            track("a", "One", "Muse", Some("Showbiz"), Some("Rock")),
            track("b", "Two", "muse", Some("showbiz"), Some("rock")),
            track("c", "Three", "Kavinsky", Some("OutRun"), Some("Electronic")),
        ];
        let facets = facets(&tracks);
        assert_eq!(facets.artists, vec!["Kavinsky", "Muse"]);
        assert_eq!(facets.albums, vec!["OutRun", "Showbiz"]);
        assert_eq!(facets.genres, vec!["Electronic", "Rock"]);
    }
}
