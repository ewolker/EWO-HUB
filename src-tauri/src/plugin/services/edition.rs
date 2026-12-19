use ewo_music_core::{is_edited_recording, matches_original_recording, TrackSearchEdition};

use super::collection::CollectionTrack;
use super::hitmoz::SearchMode;
use super::media::MediaTrack;
use super::music::{MusicService, ServiceError};
use super::replacements::{is_synthetic, Feed};
use super::source::{DRIVEMUSIC_SOURCE, HITMOZ_SOURCE, YANDEX_SOURCE};
use super::stream_cache::PreparedStream;
use super::track::TrackKey;

pub const ORIGINAL_UNAVAILABLE: &str = "original_version_unavailable";

pub(super) struct EditionStream {
    pub stream: PreparedStream,
    pub key: super::track::TrackKey,
    pub marked: bool,
}

impl MusicService {
    pub(super) fn has_indexed_audio(&self, origin: &TrackKey) -> bool {
        let Some(index) = &self.replacements else {
            return false;
        };
        let Some(id) = indexed_id(origin) else {
            return false;
        };
        index.has_audio(Feed::FkCensor, id)
            || (!is_synthetic(id) && index.has_audio(Feed::Liberty, id))
    }

    pub(super) fn indexed_stream(
        &self,
        origin: &TrackKey,
        skip: Option<&TrackKey>,
        force: bool,
    ) -> Option<EditionStream> {
        let index = self.replacements.as_ref()?;
        let id = indexed_id(origin)?;
        let source = origin.source();
        index.warm();
        let preferred = Feed::for_source(source).unwrap_or(Feed::FkCensor);
        let mirror = if preferred == Feed::FkCensor {
            Feed::Liberty
        } else {
            Feed::FkCensor
        };
        [preferred, mirror].into_iter().find_map(|feed| {
            if is_synthetic(id) && feed != preferred {
                return None;
            }
            let key = TrackKey::new(feed.source(), id);
            if skip == Some(&key) || !index.may_have_audio(feed, id) {
                return None;
            }
            // A community mapping names a replacement, but does not verify the audio edition.
            self.edition_stream(key, false, force)
        })
    }

    pub(super) fn original_stream(
        &self,
        track: &MediaTrack,
        force: bool,
    ) -> Result<EditionStream, ServiceError> {
        if let Some(stream) = self.indexed_stream(&track.key(), None, force) {
            return Ok(stream);
        }
        self.external_original_stream(track, force)
    }

    pub(super) fn external_original_stream(
        &self,
        track: &MediaTrack,
        force: bool,
    ) -> Result<EditionStream, ServiceError> {
        let edition = TrackSearchEdition::Uncensored;
        let external = matches!(track.source.as_str(), HITMOZ_SOURCE | DRIVEMUSIC_SOURCE);
        let marked = edition.accepts(&track.title, track.version.as_deref());
        if external && marked {
            if let Some(stream) = self.edition_stream(track.key(), true, force) {
                return Ok(stream);
            }
        }

        let credit = track.artists.join(" ");
        if !credit.trim().is_empty() && !track.title.trim().is_empty() {
            let query = format!("{credit} {}", ewo_music_core::original_title(&track.title));
            let marked_query = if marked {
                query.clone()
            } else {
                format!("{query} без цензуры")
            };
            let (mut candidates, standard) = std::thread::scope(|scope| {
                let standard = scope.spawn(|| self.edition_candidates(&query));
                let marked =
                    (query != marked_query).then(|| self.edition_candidates(&marked_query));
                (
                    marked.unwrap_or_default(),
                    standard.join().unwrap_or_default(),
                )
            });
            candidates.extend(standard);
            candidates.sort_by_key(|candidate| {
                !edition.accepts(&candidate.title, candidate.version.as_deref())
            });
            let mut seen = std::collections::HashSet::new();
            for candidate in candidates
                .iter()
                .filter(|candidate| {
                    original_candidate(track, candidate) && seen.insert(candidate.key())
                })
                .take(4)
            {
                let marked = edition.accepts(&candidate.title, candidate.version.as_deref());
                if let Some(stream) = self.edition_stream(candidate.key(), marked, force) {
                    return Ok(stream);
                }
            }
            // Only after normal candidates fail. A known alternate cut still
            // needs a full stream probe and has no verified edition label.
            if let Some(candidate) = candidates.iter().find(|c| alternate_cut(track, c)) {
                if let Some(stream) = self.edition_stream(candidate.key(), false, force) {
                    return Ok(stream);
                }
            }
        }

        if external && !marked && !is_edited_recording(&track.title, track.version.as_deref()) {
            if let Some(stream) = self.edition_stream(track.key(), false, force) {
                return Ok(stream);
            }
        }
        Err(ServiceError::new(
            ORIGINAL_UNAVAILABLE,
            ORIGINAL_UNAVAILABLE,
        ))
    }

    fn edition_stream(
        &self,
        key: super::track::TrackKey,
        marked: bool,
        force: bool,
    ) -> Option<EditionStream> {
        let stream = self.stream_url_cached(&key, force).ok()?;
        (!stream.preview).then_some(EditionStream {
            stream,
            key,
            marked,
        })
    }

    pub(super) fn standard_external_stream(&self, track: &MediaTrack) -> Option<EditionStream> {
        self.replacements.as_ref()?;
        if track.artists.is_empty() || track.title.trim().is_empty() {
            return None;
        }
        let credit = track.artists.join(" ");
        let query = format!("{credit} {}", track.title);
        self.edition_candidates(&query).into_iter()
            .filter(|candidate| candidate.version == track.version
                && matches_original_recording(&track.title, &track.artists, &candidate.title, &candidate.artists)
                && matches!((track.duration_ms, candidate.duration_ms), (Some(a), Some(b)) if a > 0 && b > 0 && a.abs_diff(b) <= 5_000))
            .take(4)
            .find_map(|candidate| self.edition_stream(candidate.key(), false, false))
    }

    fn edition_candidates(&self, query: &str) -> Vec<CollectionTrack> {
        std::thread::scope(|scope| {
            let drive = scope.spawn(|| self.drivemusic.search(query, SearchMode::Title, 20));
            let hitmoz = self
                .hitmoz()
                .and_then(|catalog| catalog.search(query, SearchMode::Title, 20).ok())
                .unwrap_or_default();
            hitmoz
                .into_iter()
                .map(CollectionTrack::from_hitmoz)
                .chain(
                    drive
                        .join()
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default()
                        .into_iter()
                        .map(CollectionTrack::from_drivemusic),
                )
                .collect()
        })
    }
}

fn indexed_id(origin: &TrackKey) -> Option<&str> {
    let source = origin.source();
    let id = if source == YANDEX_SOURCE {
        // An album-qualified Yandex key still addresses the same recording.
        let id = origin.track_id().split(':').next()?;
        if is_synthetic(id) {
            return None;
        }
        id
    } else {
        Feed::for_source(source)?;
        origin.track_id()
    };
    (!id.is_empty() && id.len() <= 16 && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

fn alternate_cut(track: &MediaTrack, candidate: &CollectionTrack) -> bool {
    let credits =
        |artists: &[String]| artists.len() == 1 && artists[0].eq_ignore_ascii_case("plohoyparen");
    // The 101 s Deezer release and the 89 s cut have different ISRCs.
    // Never use this playback fallback for catalogue deduplication.
    (track.source == "yandex" || (track.source == "deezer" && track.id == "3879292341"))
        && track.title.to_lowercase() == "таблетка"
        && credits(&track.artists)
        && track
            .duration_ms
            .is_some_and(|d| d.abs_diff(102_000) <= 1_000)
        && candidate.source == HITMOZ_SOURCE
        && candidate.id == "11680858"
        && candidate.available
        && candidate.title.to_lowercase() == "таблетка"
        && credits(&candidate.artists)
        && candidate.duration_ms == Some(89_000)
        && candidate.version.is_none()
        && track
            .version
            .as_deref()
            .is_none_or(|v| v.is_empty() || v.eq_ignore_ascii_case("explicit"))
}

pub(super) fn original_candidate(track: &MediaTrack, candidate: &CollectionTrack) -> bool {
    if is_edited_recording(&candidate.title, candidate.version.as_deref())
        || !matches_original_recording(
            &track.title,
            &track.artists,
            &candidate.title,
            &candidate.artists,
        )
    {
        return false;
    }
    let edition = TrackSearchEdition::Uncensored;
    let same_version = track.version == candidate.version
        || (candidate.version.is_none()
            && track.version.as_deref().is_some_and(|version| {
                is_edited_recording("", Some(version))
                    || version.eq_ignore_ascii_case("explicit")
                    || edition.accepts(&track.title, Some(version))
            }))
        || (track.version.is_none()
            && edition.accepts(&candidate.title, candidate.version.as_deref()));
    let duration_matches = match (track.duration_ms, candidate.duration_ms) {
        (Some(left), Some(right)) if left > 0 && right > 0 => left.abs_diff(right) <= 5_000,
        _ => edition.accepts(&candidate.title, candidate.version.as_deref()),
    };
    same_version && duration_matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabletka_alternate_is_unverified_and_does_not_change_duration_rules() {
        let track = MediaTrack {
            title: "Таблетка".into(),
            artists: vec!["PLOHOYPAREN".into()],
            duration_ms: Some(102_000),
            ..Default::default()
        };
        let mut candidate = CollectionTrack::from_hitmoz(super::super::hitmoz::HitMozTrack {
            source: HITMOZ_SOURCE.into(),
            id: "11680858".into(),
            title: track.title.clone(),
            artist: "Plohoyparen".into(),
            duration_ms: Some(89_000),
            cover_url: None,
            page_url: String::new(),
        });
        assert!(!original_candidate(&track, &candidate));
        assert!(alternate_cut(&track, &candidate));
        let mut release = track.clone();
        release.source = "deezer".into();
        release.id = "3879292341".into();
        release.duration_ms = Some(101_000);
        assert!(alternate_cut(&release, &candidate));
        release.id = "1442403992".into();
        assert!(!alternate_cut(&release, &candidate));
        assert!(!TrackSearchEdition::Uncensored.accepts(&candidate.title, None));
        candidate.duration_ms = Some(30_000);
        assert!(!alternate_cut(&track, &candidate));
        candidate.duration_ms = Some(89_000);
        candidate.version = Some("Clean".into());
        assert!(!alternate_cut(&track, &candidate));
        candidate.version = None;
        candidate.id = "123".into();
        assert!(!alternate_cut(&track, &candidate));
    }

    #[test]
    fn an_unmarked_external_match_needs_the_same_recording_and_duration() {
        let track = MediaTrack {
            title: "Самый лучший день".into(),
            artists: vec!["Кишлак".into()],
            duration_ms: Some(93_000),
            ..Default::default()
        };
        let mut candidate = CollectionTrack::from_hitmoz(super::super::hitmoz::HitMozTrack {
            source: HITMOZ_SOURCE.into(),
            id: "11888881".into(),
            title: track.title.clone(),
            artist: "Кишлак".into(),
            duration_ms: track.duration_ms,
            cover_url: None,
            page_url: String::new(),
        });
        assert!(original_candidate(&track, &candidate));
        candidate.version = Some("Clean".into());
        assert!(!original_candidate(&track, &candidate));
        candidate.version = None;
        candidate.duration_ms = Some(70_000);
        assert!(!original_candidate(&track, &candidate));
        candidate.duration_ms = None;
        assert!(!original_candidate(&track, &candidate));
        candidate.title.push_str(" (без цензуры)");
        assert!(original_candidate(&track, &candidate));
    }
}
