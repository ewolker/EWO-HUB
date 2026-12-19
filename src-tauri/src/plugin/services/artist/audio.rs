//! Resolve one album row without joining slow providers on the playback path.
use super::*;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_secs(8);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// Blocking HTTP requests already on the wire may outlive their caller. Cap
/// those requests as well as preventing further work once the session changes.
struct Permit;
impl Permit {
    fn acquire() -> Option<Self> {
        if ACTIVE.fetch_add(1, Ordering::Relaxed) < 12 {
            return Some(Self);
        }
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
        None
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Job {
    music: Arc<MusicService>,
    row: ArtistTrack,
    deadline: Instant,
    done: AtomicBool,
    prefer_original: bool,
}

enum Event {
    Full(CollectionTrack),
    Preview(CollectionTrack),
    Partial(CollectionTrack),
    Searched,
    YandexFinished,
    Error(ServiceError),
}

impl Job {
    fn marked(&self, track: &CollectionTrack) -> bool {
        TrackSearchEdition::Uncensored.accepts(&track.title, track.version.as_deref())
    }

    fn search_marked(&self, source: &str, tx: &mpsc::Sender<Event>) {
        let target = &self.row.track;
        if target.artists.is_empty() || self.stopped() {
            return;
        }
        let query = format!(
            "{} {} без цензуры",
            target.artists.join(" "),
            ewo_music_core::original_title(genius_title(&target.title)),
        );
        let metadata = CollectionService::queue_metadata(target);
        if let Ok(candidates) = self.search(source, &query) {
            for candidate in candidates.iter().filter(|candidate| {
                self.marked(candidate)
                    && super::super::edition::original_candidate(&metadata, candidate)
            }) {
                if self.probe(candidate, tx) {
                    break;
                }
            }
        }
    }

    fn stopped(&self) -> bool {
        self.done.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }

    fn search(&self, source: &str, query: &str) -> Result<Vec<CollectionTrack>, ServiceError> {
        if source == YANDEX_SOURCE {
            let data = self
                .music
                .handle("search", &json!({"query":query,"type":"track"}))?;
            return Ok(rows(&data, "tracks")
                .iter()
                .filter_map(|v| yandex_track(v, false))
                .filter(|track| track.available)
                .collect());
        }
        if source == HITMOZ_SOURCE {
            let service = self
                .music
                .hitmoz()
                .ok_or_else(|| ServiceError::new("unavailable", "HitMoz unavailable"))?;
            Ok(service
                .search(query, SearchMode::Title, 50)?
                .into_iter()
                .map(CollectionTrack::from_hitmoz)
                .collect())
        } else {
            Ok(self
                .music
                .drivemusic
                .search(query, SearchMode::Title, 50)?
                .into_iter()
                .map(CollectionTrack::from_drivemusic)
                .collect())
        }
    }

    fn probe(&self, track: &CollectionTrack, tx: &mpsc::Sender<Event>) -> bool {
        if self.stopped() {
            return true;
        }
        if self.prefer_original
            && (track.source == YANDEX_SOURCE
                || ewo_music_core::is_edited_recording(&track.title, track.version.as_deref()))
        {
            return false;
        }
        if let Ok(stream) = self.music.stream_url_cached(&track.key(), false) {
            if !stream.preview {
                let _ = tx.send(Event::Full(track.clone()));
                return true;
            }
            // Only a preview explicitly present in the selected row may be
            // offered. A catalogue fallback must be a complete stream.
            if !self.prefer_original && self.row.sources.iter().any(|t| t.key() == track.key()) {
                let _ = tx.send(Event::Preview(track.clone()));
            }
        }
        false
    }

    fn provider(&self, source: &str, tx: &mpsc::Sender<Event>) {
        let target = &self.row.track;
        if source == FKCENSOR {
            if let Some(stream) = self
                .row
                .replacement_origin()
                .and_then(|origin| self.music.indexed_stream(&origin, None, false))
            {
                let mut candidate = target.clone();
                candidate.id = stream.key.track_id().to_owned();
                candidate.source = stream.key.source().to_owned();
                candidate.available = true;
                let _ = tx.send(Event::Full(candidate));
            }
            return;
        }
        if source == YANDEX_SOURCE && target.source == FKCENSOR {
            if self.music.has_yandex_session() {
                let mut candidate = target.clone();
                candidate.source = YANDEX_SOURCE.to_owned();
                self.probe(&candidate, tx);
            }
            return;
        }
        let mut checked = HashSet::new();
        for track in self
            .row
            .sources
            .iter()
            .chain(std::iter::once(target))
            .filter(|t| t.source == source && t.available)
            .take(3)
        {
            if checked.insert(track.key()) && self.probe(track, tx) {
                return;
            }
        }
        if source == super::super::audius::SOURCE
            || (source == YANDEX_SOURCE
                && (target.source == YANDEX_SOURCE
                    || (self.prefer_original
                        && !matches!(target.source.as_str(), deezer::SOURCE | GENIUS))))
        {
            return;
        }
        let title = genius_title(&target.title);
        let mut queries = external_audio_queries(&target.artists, title);
        if queries.is_empty() {
            return;
        }
        if source == YANDEX_SOURCE {
            queries.truncate(1);
        }
        if source == DRIVEMUSIC_SOURCE && target.artists.len() > 1 {
            queries.rotate_right(1);
        }
        for query in queries {
            if self.stopped() {
                return;
            }
            let mut candidates = match self.search(source, &query) {
                Ok(list) => list,
                Err(err) => {
                    let _ = tx.send(Event::Error(err));
                    return;
                }
            };
            if self.stopped() || tx.send(Event::Searched).is_err() {
                return;
            }
            if self.prefer_original {
                candidates.sort_by_key(|track| !self.marked(track));
            }
            for track in candidates {
                if external_match(target, &track) {
                    if checked.insert(track.key()) && self.probe(&track, tx) {
                        return;
                    }
                } else if source != YANDEX_SOURCE && partial_credit_matches(target, &track) {
                    let _ = tx.send(Event::Partial(track));
                }
            }
        }
    }

    fn run(
        self: &Arc<Self>,
        stale: impl Fn() -> bool,
    ) -> Result<Option<CollectionTrack>, ServiceError> {
        let (tx, rx) = mpsc::channel();
        let mut providers = Vec::new();
        for source in [
            YANDEX_SOURCE,
            HITMOZ_SOURCE,
            DRIVEMUSIC_SOURCE,
            super::super::audius::SOURCE,
        ] {
            if self
                .row
                .sources
                .iter()
                .any(|t| t.source == source && t.available)
            {
                providers.push(source);
            }
        }
        if self.prefer_original {
            providers.retain(|source| *source != YANDEX_SOURCE);
        }
        let listed = providers.len();
        if !self.prefer_original
            && self.row.replacement_origin().is_some()
            && self.music.replacements.is_some()
        {
            providers.push(FKCENSOR);
        }
        for source in [HITMOZ_SOURCE, DRIVEMUSIC_SOURCE] {
            if !providers.contains(&source) {
                providers.push(source);
            }
        }
        if !self.prefer_original
            && !(self.row.track.source == FKCENSOR
                && super::super::replacements::is_synthetic(&self.row.track.id))
            && !providers.contains(&YANDEX_SOURCE)
        {
            providers.push(YANDEX_SOURCE);
        }
        let mut yandex_pending = false;
        for (i, source) in providers.into_iter().enumerate() {
            if stale() {
                return Err(ServiceError::new("stale", "playback changed"));
            }
            let Some(permit) = Permit::acquire() else {
                let _ = tx.send(Event::Error(ServiceError::new(
                    "network",
                    "audio providers busy",
                )));
                break;
            };
            let job = self.clone();
            let sender = tx.clone();
            std::thread::Builder::new()
                .name("album-audio".into())
                .spawn(move || {
                    let _permit = permit;
                    if listed != 0 && i >= listed {
                        std::thread::sleep(Duration::from_millis(180));
                    }
                    if !job.stopped() {
                        job.provider(source, &sender);
                    }
                    if source == YANDEX_SOURCE {
                        let _ = sender.send(Event::YandexFinished);
                    }
                })
                .map_err(|_| ServiceError::new("network", "audio worker unavailable"))?;
            yandex_pending |= source == YANDEX_SOURCE && !self.prefer_original;
        }
        if self.prefer_original {
            for source in [HITMOZ_SOURCE, DRIVEMUSIC_SOURCE] {
                if let Some(permit) = Permit::acquire() {
                    let job = self.clone();
                    let sender = tx.clone();
                    let _ = std::thread::Builder::new()
                        .name("album-edition".into())
                        .spawn(move || {
                            let _permit = permit;
                            job.search_marked(source, &sender);
                        });
                }
            }
        }
        drop(tx);
        self.wait(rx, stale, yandex_pending)
    }

    fn wait(
        self: &Arc<Self>,
        mut rx: mpsc::Receiver<Event>,
        stale: impl Fn() -> bool,
        mut yandex_pending: bool,
    ) -> Result<Option<CollectionTrack>, ServiceError> {
        let mut partial = PartialCreditMatch::default();
        let mut preview = None;
        let mut fallback = None;
        let mut wait_until = self.deadline;
        let mut error = None;
        let mut searched = false;
        loop {
            if stale() {
                return Err(ServiceError::new("stale", "playback changed"));
            }
            if fallback.is_some() && Instant::now() >= wait_until {
                return Ok(fallback);
            }
            if self.stopped() {
                if preview.is_some() {
                    return Ok(preview);
                }
                return Err(ServiceError::new("timeout", "album audio timed out"));
            }
            let remaining = wait_until.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining.min(Duration::from_millis(75))) {
                Ok(Event::Full(track)) => {
                    if self.prefer_original && track.source == YANDEX_SOURCE {
                        continue;
                    }
                    if yandex_pending && track.source != YANDEX_SOURCE {
                        fallback.get_or_insert(track);
                        continue;
                    }
                    if !self.prefer_original || self.marked(&track) {
                        return Ok(Some(track));
                    }
                    if fallback.is_none() {
                        fallback = Some(track);
                        wait_until = self
                            .deadline
                            .min(Instant::now() + Duration::from_millis(450));
                    }
                }
                Ok(Event::Preview(track)) => preview = Some(track),
                Ok(Event::Partial(track)) => partial.consider(&track),
                Ok(Event::Searched) => searched = true,
                Ok(Event::YandexFinished) => {
                    yandex_pending = false;
                    if !self.prefer_original && fallback.is_some() {
                        return Ok(fallback);
                    }
                }
                Ok(Event::Error(err)) => error = Some(err),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    if fallback.is_some() {
                        return Ok(fallback);
                    }
                    if let Some(track) = std::mem::take(&mut partial).unique() {
                        let job = self.clone();
                        let (sender, receiver) = mpsc::channel();
                        let permit = Permit::acquire()
                            .ok_or_else(|| ServiceError::new("network", "audio providers busy"))?;
                        std::thread::Builder::new()
                            .name("album-alternate".into())
                            .spawn(move || {
                                let _permit = permit;
                                job.probe(&track, &sender);
                            })
                            .map_err(|_| {
                                ServiceError::new("network", "audio worker unavailable")
                            })?;
                        rx = receiver;
                        continue;
                    }
                    if !searched && preview.is_none() {
                        if let Some(err) = error {
                            return Err(err);
                        }
                    }
                    return Ok(preview);
                }
            }
        }
    }
}

pub(super) fn resolve(
    music: Arc<MusicService>,
    row: ArtistTrack,
    stale: impl Fn() -> bool,
) -> Result<Option<CollectionTrack>, ServiceError> {
    let prefer_original = music.music_edition() == TrackSearchEdition::Uncensored;
    let job = Arc::new(Job {
        music,
        row,
        deadline: Instant::now() + BUDGET,
        done: AtomicBool::new(false),
        prefer_original,
    });
    let answer = job.run(stale);
    job.done.store(true, Ordering::Relaxed);
    answer
}

#[derive(Default)]
pub(super) struct KnownAudio(std::sync::Mutex<Vec<CollectionTrack>>);

impl KnownAudio {
    pub(super) fn remember(&self, rows: &[ArtistTrack]) {
        let mut known = self.0.lock().unwrap_or_else(|e| e.into_inner());
        known.clear();
        known.extend(
            rows.iter()
                .flat_map(|r| &r.sources)
                .filter(|t| {
                    t.available
                        && matches!(
                            t.source.as_str(),
                            HITMOZ_SOURCE | DRIVEMUSIC_SOURCE | YANDEX_SOURCE
                        )
                })
                .take(256)
                .cloned(),
        );
    }

    pub(super) fn attach(
        &self,
        rows: &mut [ArtistTrack],
        recent: impl Iterator<Item = CollectionTrack>,
    ) {
        let mut known = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        known.extend(recent);
        let mut by_title = std::collections::HashMap::<_, Vec<_>>::new();
        for t in &known {
            if t.available {
                by_title.entry(normalized(&t.title)).or_default().push(t);
            }
        }
        for row in rows {
            let Some(list) = by_title.get(&normalized(genius_title(&row.track.title))) else {
                continue;
            };
            let matches: Vec<_> = list
                .iter()
                .copied()
                .filter(|t| external_match(&row.track, t))
                .collect();
            // A title without timing cannot disambiguate distinct cuts.
            let Some(first) = matches.first() else {
                continue;
            };
            if row.track.duration_ms.is_none() && matches.iter().any(|t| !same_metadata(t, first)) {
                continue;
            }
            for t in matches {
                if row.sources.len() < 32 && !row.sources.iter().any(|s| s.key() == t.key()) {
                    row.sources.push(t.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_audio_wins_without_joining_slow_provider_and_wait_is_cancellable() {
        let track = CollectionTrack::from_hitmoz(super::super::super::hitmoz::HitMozTrack {
            source: HITMOZ_SOURCE.into(),
            id: "1".into(),
            artist: "Artist".into(),
            title: "Song".into(),
            duration_ms: Some(130000),
            cover_url: None,
            page_url: String::new(),
        });
        let mut rows = Vec::new();
        add_album_row(&mut rows, track.clone(), vec![], true);
        let job = Arc::new(Job {
            music: Arc::new(
                MusicService::new(std::env::temp_dir().join("ewo-no-account")).expect("music"),
            ),
            row: rows.remove(0),
            deadline: Instant::now() + Duration::from_secs(2),
            done: AtomicBool::new(false),
            prefer_original: false,
        });
        let (tx, rx) = mpsc::channel();
        tx.send(Event::Preview(track.clone())).expect("preview");
        tx.send(Event::Full(track.clone())).expect("full");
        assert_eq!(
            job.wait(rx, || false, false)
                .expect("result")
                .expect("full track")
                .id,
            track.id
        );
        drop(tx);
        let (_tx, rx) = mpsc::channel();
        assert_eq!(
            job.wait(rx, || true, false).expect_err("stale").code,
            "stale"
        );
        job.done.store(true, Ordering::Relaxed);
        let (_tx, rx) = mpsc::channel();
        assert_eq!(
            job.wait(rx, || false, false).expect_err("timeout").code,
            "timeout"
        );
    }

    #[test]
    fn original_mode_prefers_a_full_external_stream_to_marked_yandex_audio() {
        let external = CollectionTrack::from_hitmoz(super::super::super::hitmoz::HitMozTrack {
            id: "1".into(),
            source: HITMOZ_SOURCE.into(),
            title: "Song".into(),
            artist: "Artist".into(),
            duration_ms: Some(130000),
            cover_url: None,
            page_url: String::new(),
        });
        let mut yandex = external.clone();
        yandex.source = YANDEX_SOURCE.into();
        yandex.version = Some("uncensored".into());
        let mut rows = Vec::new();
        add_album_row(&mut rows, yandex.clone(), vec![], true);
        let job = Arc::new(Job {
            music: Arc::new(
                MusicService::new(std::env::temp_dir().join("ewo-edition-priority"))
                    .expect("music"),
            ),
            row: rows.remove(0),
            deadline: Instant::now() + Duration::from_secs(2),
            done: AtomicBool::new(false),
            prefer_original: true,
        });
        for expected in [None, Some(&external)] {
            let (tx, rx) = mpsc::channel();
            tx.send(Event::Full(yandex.clone())).expect("Yandex");
            if let Some(expected) = expected {
                tx.send(Event::Full(expected.clone())).expect("external");
            }
            drop(tx);
            assert_eq!(
                job.wait(rx, || false, false)
                    .expect("result")
                    .as_ref()
                    .map(CollectionTrack::key),
                expected.map(CollectionTrack::key)
            );
        }
        let standard = Arc::new(Job {
            music: job.music.clone(),
            row: job.row.clone(),
            deadline: Instant::now() + Duration::from_secs(2),
            done: AtomicBool::new(false),
            prefer_original: false,
        });
        for expected in [yandex.clone(), external.clone()] {
            let (tx, rx) = mpsc::channel();
            tx.send(Event::Full(external.clone()))
                .expect("external first");
            if expected.source == YANDEX_SOURCE {
                tx.send(Event::Full(yandex.clone())).expect("Yandex");
            } else {
                tx.send(Event::Preview(yandex.clone()))
                    .expect("Yandex preview");
            }
            tx.send(Event::YandexFinished).expect("Yandex finished");
            assert_eq!(
                standard
                    .wait(rx, || false, true)
                    .expect("result")
                    .expect("track")
                    .key(),
                expected.key()
            );
        }
    }
}
