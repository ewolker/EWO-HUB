use super::{
    normalized, source_counts, split_artists, MediaTrack, MixService, SearchMode, Seed,
    EXTERNAL_SEARCH_RESULTS, EXTERNAL_VALIDATION_LIMIT,
};
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc, Arc,
};
use std::time::{Duration, Instant};

struct Permit(Arc<AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl MixService {
    pub(super) fn related_seeds(&self, name: &str, id: Option<&str>) -> Vec<Seed> {
        let key = normalized(name);
        let (yandex, external) = std::thread::scope(|scope| {
            let yandex = scope.spawn(|| self.yandex_related(name, id));
            let external = self.cached_discovery(format!("credits:{key}"), || {
                let deezer = scope.spawn(|| {
                    self.deezer
                        .get_or_init(|| super::super::deezer::Deezer::new().ok())
                        .as_ref()
                        .and_then(|client| client.related(name).ok())
                        .unwrap_or_default()
                });
                let drive = scope.spawn(|| {
                    self.music
                        .drivemusic
                        .search(name, SearchMode::Artist, EXTERNAL_SEARCH_RESULTS)
                        .unwrap_or_default()
                });
                let hitmoz = self
                    .music
                    .hitmoz()
                    .and_then(|catalog| {
                        catalog
                            .search(name, SearchMode::Artist, EXTERNAL_SEARCH_RESULTS)
                            .ok()
                    })
                    .unwrap_or_default();
                let credits = hitmoz.into_iter().map(|t| t.artist).chain(
                    drive
                        .join()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|t| t.artist),
                );
                let mut names = collaborators(name, credits);
                names.extend(deezer.join().unwrap_or_default());
                Ok(names
                    .into_iter()
                    .map(|artist| Seed {
                        artist,
                        genres: Vec::new(),
                        affinity: 2.5,
                    })
                    .collect())
            });
            (yandex.join().unwrap_or_default(), external)
        });
        let mut seen = HashSet::from([key, String::new()]);
        let mut result = Vec::new();
        let mut a = external.into_iter();
        let mut b = yandex.into_iter();
        while a.len() + b.len() > 0 {
            for seed in a.next().into_iter().chain(b.next()) {
                if seen.insert(normalized(&seed.artist)) {
                    result.push(seed);
                }
            }
        }
        result
    }

    // Slow probes may finish in the stream cache after the deadline. The shared
    // limit also counts those workers during subsequent batches.
    pub(super) fn validate(
        &self,
        mut pool: Vec<(bool, MediaTrack)>,
        count: usize,
    ) -> (Vec<(bool, MediaTrack)>, [usize; 3]) {
        pool.truncate(EXTERNAL_VALIDATION_LIMIT);
        let items = Arc::new(pool);
        let deadline = Instant::now() + Duration::from_secs(8);
        let next = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        for _ in 0..items.len().min(4) {
            let permit = Permit(self.workers.clone());
            if self.workers.fetch_add(1, Ordering::Relaxed) >= 6 {
                break;
            }
            let (music, items, next, tx) =
                (self.music.clone(), items.clone(), next.clone(), tx.clone());
            let _ = std::thread::Builder::new()
                .name("mix-probe".into())
                .spawn(move || {
                    let _permit = permit;
                    while Instant::now() < deadline {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((_, track)) = items.get(index) else {
                            break;
                        };
                        let key = track.key();
                        let playable = if super::super::replacements::Feed::for_source(key.source())
                            .is_some()
                        {
                            music.indexed_stream(&key, None, false).is_some()
                        } else if music.music_edition()
                            == ewo_music_core::TrackSearchEdition::Uncensored
                            && ewo_music_core::is_edited_recording(
                                &track.title,
                                track.version.as_deref(),
                            )
                        {
                            false
                        } else {
                            music
                                .stream_url_cached(&key, false)
                                .is_ok_and(|stream| !stream.preview)
                        };
                        if playable && tx.send(index).is_err() {
                            break;
                        }
                    }
                });
        }
        drop(tx);
        let mut kept = Vec::new();
        while let Ok(index) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            kept.push(index);
            if kept.len() >= count + 4 {
                break;
            }
        }
        let checked = source_counts(
            items
                .iter()
                .take(next.load(Ordering::Relaxed))
                .map(|(_, track)| track),
        );
        kept.sort_unstable();
        (
            kept.into_iter().map(|i| items[i].clone()).collect(),
            checked,
        )
    }
}

fn collaborators(name: &str, credits: impl Iterator<Item = String>) -> Vec<String> {
    let key = normalized(name);
    let mut seen = HashSet::from([key.clone(), String::new()]);
    credits
        .map(|s| split_artists(&s))
        .filter(|names| names.iter().any(|name| normalized(name) == key))
        .flatten()
        .filter(|name| name.len() <= 256 && seen.insert(normalized(name)))
        .collect()
}

#[test]
fn collaborators_require_an_exact_credit() {
    let rows = [
        "полья & собакой сдохъ",
        "полья feat. лезвие сеул",
        "польяна & Other",
        "полья, ЛЕЗВИЕ СЕУЛ",
    ];
    assert_eq!(
        collaborators("полья", rows.into_iter().map(String::from)),
        ["собакой сдохъ", "лезвие сеул"]
    );
}
