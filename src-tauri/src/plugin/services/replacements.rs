//! Read-only snapshots of community recording replacements. URLs never come from IPC.
mod index;

use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::header::{CONTENT_RANGE, ETAG, IF_NONE_MATCH, RANGE};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};

use super::local_store;
use super::music::ServiceError;
use super::stream_cache::PreparedStream;

use index::{audio_url, parse, redirect_allowed};
pub(super) use index::{is_synthetic, Album, Index};

pub const FKCENSOR: &str = "fkcensor";
pub const LIBERTY: &str = "liberty";
const MAX_INDEX: u64 = 8 * 1024 * 1024;
const REFRESH: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Feed {
    FkCensor,
    Liberty,
}

impl Feed {
    const ALL: [Self; 2] = [Self::FkCensor, Self::Liberty];

    fn slot(self) -> usize {
        match self {
            Self::FkCensor => 0,
            Self::Liberty => 1,
        }
    }

    pub fn source(self) -> &'static str {
        match self {
            Self::FkCensor => FKCENSOR,
            Self::Liberty => LIBERTY,
        }
    }

    pub fn for_source(source: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|feed| feed.source() == source)
    }

    fn url(self) -> &'static str {
        match self {
            Self::FkCensor => "https://raw.githubusercontent.com/fcensor-data/FkCensorData/refs/heads/main/list_v2.json",
            Self::Liberty => "https://raw.githubusercontent.com/gagayhhad-tech/ym-liberty-db/refs/heads/main/list.json",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct CachedIndex {
    etag: Option<String>,
    pub index: Index,
}

#[derive(Default)]
struct Slot {
    loaded: bool,
    snapshot: Option<Arc<CachedIndex>>,
    refresh_after: Option<Instant>,
}

pub(super) struct Replacements {
    index_client: Client,
    audio_client: Client,
    dir: PathBuf,
    slots: Mutex<[Slot; 2]>,
    ready: Condvar,
    failures: Mutex<[Option<(Instant, u8)>; 2]>,
}

impl Replacements {
    pub fn new(dir: PathBuf) -> crate::core::error::AppResult<Self> {
        let client = |timeout, policy| {
            Client::builder()
                .timeout(timeout)
                .connect_timeout(Duration::from_secs(2))
                .redirect(policy)
                .user_agent("EWO-HUB/1.0 (music catalogues)")
                .build()
                .map_err(|err| crate::core::error::AppError::Config(err.to_string()))
        };
        let none = reqwest::redirect::Policy::none();
        let audio_redirects = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 3 && redirect_allowed(attempt.url(), attempt.previous())
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        Ok(Self {
            index_client: client(Duration::from_secs(8), none)?,
            audio_client: client(Duration::from_secs(3), audio_redirects)?,
            dir,
            slots: Mutex::default(),
            ready: Condvar::new(),
            failures: Mutex::default(),
        })
    }

    fn path(&self, feed: Feed) -> PathBuf {
        self.dir.join(format!("{}-index.json", feed.source()))
    }

    pub fn warm(self: &Arc<Self>) {
        for feed in Feed::ALL {
            self.cached(feed, Duration::ZERO);
        }
    }

    pub fn catalog(self: &Arc<Self>) -> Option<Arc<CachedIndex>> {
        self.cached(Feed::FkCensor, Duration::ZERO)
    }

    pub fn has_audio(self: &Arc<Self>, feed: Feed, id: &str) -> bool {
        self.cached(feed, Duration::ZERO)
            .is_some_and(|cache| cache.index.audio.contains_key(id))
    }

    pub fn may_have_audio(self: &Arc<Self>, feed: Feed, id: &str) -> bool {
        self.cached(feed, Duration::ZERO)
            .is_none_or(|cache| cache.index.audio.contains_key(id))
    }

    fn cached(self: &Arc<Self>, feed: Feed, wait: Duration) -> Option<Arc<CachedIndex>> {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let slot = &mut slots[feed.slot()];
        if !slot.loaded {
            slot.loaded = true;
            // This runs on music requests only. Bounded reads ignore a damaged cache.
            slot.snapshot = std::fs::File::open(self.path(feed))
                .ok()
                .and_then(|file| read_limited(file, MAX_INDEX).ok())
                .and_then(|bytes| serde_json::from_slice::<CachedIndex>(&bytes).ok())
                .filter(|snapshot| !snapshot.index.audio.is_empty())
                .map(Arc::new);
        }
        if slot.refresh_after.is_none_or(|at| at <= Instant::now()) {
            slot.refresh_after = Some(Instant::now() + RETRY);
            let service = self.clone();
            let previous = slot.snapshot.clone();
            let _ = std::thread::Builder::new()
                .name(format!("{}-index", feed.source()))
                .spawn(move || service.refresh(feed, previous));
        }
        if !wait.is_zero() && slots[feed.slot()].snapshot.is_none() {
            slots = self
                .ready
                .wait_timeout_while(slots, wait, |slots| slots[feed.slot()].snapshot.is_none())
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        slots[feed.slot()].snapshot.clone()
    }

    fn refresh(&self, feed: Feed, previous: Option<Arc<CachedIndex>>) {
        let result = self.fetch(feed, previous.as_deref());
        if let Ok(Some(snapshot)) = &result {
            let _ = local_store::save(&self.path(feed), snapshot, "recording index");
        }
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let slot = &mut slots[feed.slot()];
        let delay = if result.is_ok() { REFRESH } else { RETRY };
        if let Ok(Some(snapshot)) = result {
            slot.snapshot = Some(Arc::new(snapshot));
        }
        slot.refresh_after = Some(Instant::now() + delay);
        self.ready.notify_all();
    }

    fn fetch(
        &self,
        feed: Feed,
        previous: Option<&CachedIndex>,
    ) -> Result<Option<CachedIndex>, ServiceError> {
        let mut request = self.index_client.get(feed.url());
        if let Some(etag) = previous.and_then(|cache| cache.etag.as_deref()) {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = request
            .send()
            .map_err(|_| ServiceError::network("recording index unavailable"))?;
        if response.status() == StatusCode::NOT_MODIFIED && previous.is_some() {
            return Ok(None);
        }
        if response.status() != StatusCode::OK {
            return Err(ServiceError::network("recording index unavailable"));
        }
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let index = parse(feed, &read_limited(response, MAX_INDEX)?)?;
        Ok(Some(CachedIndex { etag, index }))
    }

    pub fn prepare(
        self: &Arc<Self>,
        feed: Feed,
        id: &str,
        force: bool,
    ) -> Result<PreparedStream, ServiceError> {
        let snapshot = self
            .cached(feed, Duration::from_millis(400))
            .ok_or_else(unavailable)?;
        let links = snapshot.index.audio.get(id).ok_or_else(unavailable)?;
        if !force
            && self.failures.lock().unwrap_or_else(|e| e.into_inner())[feed.slot()]
                .is_some_and(|(at, count)| count >= 2 && at.elapsed() < Duration::from_secs(30))
        {
            return Err(ServiceError::network(
                "recording host temporarily unavailable",
            ));
        }
        for link in links.iter().take(2) {
            let Some(url) = audio_url(feed, link) else {
                continue;
            };
            let expected = snapshot.index.duration(id);
            match self.probe(url.clone(), expected) {
                Ok(()) => {
                    self.failures.lock().unwrap_or_else(|e| e.into_inner())[feed.slot()] = None;
                    return Ok(PreparedStream {
                        url: url.into(),
                        preview: false,
                    });
                }
                Err(err) if err.is_retryable() => {
                    let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = &mut failures[feed.slot()];
                    let count = entry
                        .filter(|(at, _)| at.elapsed() < Duration::from_secs(30))
                        .map_or(1, |(_, n)| n.saturating_add(1));
                    *entry = Some((Instant::now(), count));
                }
                Err(_) => {}
            }
        }
        Err(unavailable())
    }

    fn probe(&self, url: Url, expected: Option<i64>) -> Result<(), ServiceError> {
        let (head, total) = self.probe_range(&url, 0, 65_536)?;
        let duration = if head.starts_with(b"fLaC") {
            head.get(18..26)
                .and_then(|b| b.try_into().ok())
                .and_then(|b| {
                    let info = u64::from_be_bytes(b);
                    let rate = info >> 44;
                    let samples = info & ((1 << 36) - 1);
                    (samples * 1000).checked_div(rate).map(|ms| ms as i64)
                })
        } else {
            mp3_duration(&head, total, |start| {
                let (frames, reported_total) = self.probe_range(&url, start, 16_384)?;
                (reported_total == total)
                    .then_some(frames)
                    .ok_or_else(unavailable)
            })?
        }
        .ok_or_else(unavailable)?;
        if duration < expected.map_or(35_000, |ms| ms * 7 / 10) || total <= head.len() as u64 {
            return Err(unavailable());
        }
        Ok(())
    }

    fn probe_range(
        &self,
        url: &Url,
        start: u64,
        length: u64,
    ) -> Result<(Vec<u8>, u64), ServiceError> {
        let end = start + length - 1;
        let response = self
            .audio_client
            .get(url.clone())
            .header(RANGE, format!("bytes={start}-{end}"))
            .send()
            .map_err(|_| ServiceError::network("recording host unavailable"))?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS || response.status().is_server_error()
        {
            return Err(ServiceError::network("recording host unavailable"));
        }
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(unavailable());
        }
        let (start_received, end_received, total) = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parsed_range)
            .ok_or_else(unavailable)?;
        if start_received != start || end_received != end.min(total.saturating_sub(1)) {
            return Err(unavailable());
        }
        let bytes = read_limited(response, length)?;
        if end_received - start + 1 != bytes.len() as u64 {
            return Err(unavailable());
        }
        Ok((bytes, total))
    }
}

fn parsed_range(header: &str) -> Option<(u64, u64, u64)> {
    let (range, size) = header.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, size) = (start.parse().ok()?, end.parse().ok()?, size.parse().ok()?);
    (start <= end && end < size && size <= 256 * 1024 * 1024).then_some((start, end, size))
}

fn mp3_duration(
    head: &[u8],
    total: u64,
    after_tag: impl FnOnce(u64) -> Result<Vec<u8>, ServiceError>,
) -> Result<Option<i64>, ServiceError> {
    let start = super::hitmoz::audio_start(head);
    if start as u64 >= total {
        return Ok(None);
    }
    // Large embedded covers can occupy the entire first range.
    let span = total - start as u64;
    if start + 4 <= head.len() {
        return Ok(super::hitmoz::file_duration_ms(head, span));
    }
    if start > 2 * 1024 * 1024 {
        return Ok(None);
    }
    let frames = after_tag(start as u64)?;
    Ok(super::hitmoz::file_duration_ms(&frames, span))
}

fn read_limited(reader: impl Read, max: u64) -> Result<Vec<u8>, ServiceError> {
    let mut bytes = Vec::new();
    reader
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ServiceError::network("incomplete recording response"))?;
    if bytes.len() as u64 > max {
        return Err(ServiceError::api("recording response too large"));
    }
    Ok(bytes)
}

fn unavailable() -> ServiceError {
    ServiceError::new("unavailable", "community recording unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_mp3_cover_larger_than_the_first_range_does_not_hide_the_audio() {
        let mut head = vec![0; 65_536];
        head[..10].copy_from_slice(b"ID3\x03\x00\x00\x00\x05\x27\x76");
        let expected_offset = 87_040;
        let duration = mp3_duration(&head, expected_offset + 4_800_000, |start| {
            assert_eq!(start, expected_offset);
            Ok(vec![0xff, 0xfb, 0xe0, 0])
        })
        .expect("probe");
        assert_eq!(duration, Some(120_000));
    }
}
