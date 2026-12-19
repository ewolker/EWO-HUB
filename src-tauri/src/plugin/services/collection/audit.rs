use super::{merge_likes_with_order, CollectionService, CollectionTrack, YANDEX_LIKED_PAGE};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

const LIMIT: usize = 100;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    done: bool,
    total: usize,
    checked: usize,
    full: usize,
    preview: usize,
    unverified: usize,
    errors: BTreeMap<String, usize>,
    sources: BTreeMap<String, usize>,
    substitutions: BTreeMap<String, usize>,
    account_connected: bool,
    account_read_failed: bool,
}

fn persist(path: &Path, report: &Report) {
    if let Ok(bytes) = serde_json::to_vec_pretty(report) {
        let _ = std::fs::write(path, bytes);
    }
}

impl CollectionService {
    /// Resolve and probe the same stream a collection click would use.
    /// Deliberately never invokes playback, the like writer or the history writer.
    pub(crate) fn audit_liked_audio(&self, path: &Path) {
        let (account, mut provider, _) = self.yandex_liked();
        let mut cursor = account.next_cursor;
        let local = self.local.list();
        let likes: Vec<_> = self
            .likes
            .list()
            .iter()
            .map(|record| (self.liked_record_track(record, &local), record.liked_at))
            .collect();
        let mut report = Report {
            account_connected: account.connected,
            account_read_failed: account.warning.is_some(),
            ..Default::default()
        };
        let mut rows = merge_likes_with_order(&self.order, likes.clone(), &provider, false)
            .unwrap_or_default();
        while rows.len() < LIMIT {
            let Some(previous) = cursor.take() else { break };
            let Ok(page) = self.music.handle(
                "likedPage",
                &json!({
                    "cursor":previous, "limit":YANDEX_LIKED_PAGE
                }),
            ) else {
                report.account_read_failed = true;
                break;
            };
            let Some(items) = page.get("items").and_then(serde_json::Value::as_array) else {
                break;
            };
            if items.is_empty() {
                break;
            }
            provider.extend(
                items
                    .iter()
                    .filter_map(|item| super::yandex_track(item, true)),
            );
            rows = merge_likes_with_order(&self.order, likes.clone(), &provider, false)
                .unwrap_or_default();
            cursor = page
                .get("nextCursor")
                .and_then(serde_json::Value::as_str)
                .filter(|next| *next != previous)
                .map(str::to_owned);
        }
        rows.truncate(LIMIT);
        report.total = rows.len();
        persist(path, &report);
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(8))
            .build();
        let Ok(client) = client else {
            report.errors.insert("probe_client".into(), 1);
            report.done = true;
            persist(path, &report);
            return;
        };
        let report = Mutex::new(report);
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    while let Some(track) = rows.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let outcome = self.probe_liked_audio(track, &client);
                        let mut report = report.lock().unwrap_or_else(|e| e.into_inner());
                        report.checked += 1;
                        match outcome {
                            Ok((source, true, _)) => {
                                report.preview += 1;
                                *report
                                    .sources
                                    .entry(format!("{source} (preview)"))
                                    .or_default() += 1;
                            }
                            Ok((source, false, unverified)) => {
                                report.full += 1;
                                report.unverified += usize::from(unverified);
                                if source != track.source {
                                    *report
                                        .substitutions
                                        .entry(format!("{} → {source}", track.source))
                                        .or_default() += 1;
                                }
                                *report.sources.entry(source).or_default() += 1;
                            }
                            Err(error) => *report.errors.entry(error).or_default() += 1,
                        }
                        persist(path, &report);
                    }
                });
            }
        });
        let mut report = report.into_inner().unwrap_or_else(|e| e.into_inner());
        report.done = true;
        persist(path, &report);
    }

    fn probe_liked_audio(
        &self,
        track: &CollectionTrack,
        client: &reqwest::blocking::Client,
    ) -> Result<(String, bool, bool), String> {
        let (key, stream, unverified) = self
            .media
            .inspect_collection_audio(&self.collection_media_track(track))
            .map_err(|error| error.code.to_owned())?;
        if key.source() != "local" {
            let mut response = client
                .get(&stream.url)
                .header(reqwest::header::RANGE, "bytes=0-1023")
                .send()
                .map_err(|_| "audio_network".to_owned())?;
            if !response.status().is_success() {
                return Err(format!("audio_http_{}", response.status().as_u16()));
            }
            if response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/"))
                || response.read(&mut [0_u8; 1]).ok() != Some(1)
            {
                return Err("invalid_audio_response".into());
            }
        }
        Ok((key.source().to_owned(), stream.preview, unverified))
    }
}
