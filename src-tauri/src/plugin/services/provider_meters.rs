//! Small in-memory counters for the public lyrics providers.
//!
//! The counters exist for the local diagnostics page. They never leave the
//! machine and never contain a query, a track title, a token or a response
//! body: only the provider name, the result category and the elapsed time.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::core::diagnostics::ProviderStat;

/// Providers are listed explicitly so the diagnostics view keeps a stable
/// order instead of the random order of a hash map.
pub const PROVIDERS: [&str; 6] = [
    "yandex",
    "betterlyrics",
    "unison",
    "lrclib",
    "lyricsovh",
    "genius",
];

/// What one provider call produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderOutcome {
    /// The provider returned a usable text or timed lyrics.
    Success,
    /// The provider answered normally but had nothing for this track.
    Empty,
    /// The provider answered with an unexpected status or invalid body.
    Error,
    /// The provider asked the client to slow down.
    RateLimited,
    /// The provider could not be reached at all.
    Unavailable,
}

#[derive(Debug, Clone, Default)]
struct Counters {
    calls: u64,
    successes: u64,
    empty: u64,
    errors: u64,
    rate_limited: u64,
    unavailable: u64,
    total_ms: u64,
    last_ms: u64,
}

/// One call in progress. Dropping it records `empty` unless `finish` set a
/// different outcome, so every early return is still counted.
pub struct ProviderProbe<'a> {
    meters: &'a ProviderMeters,
    provider: &'static str,
    started: Instant,
    outcome: Option<ProviderOutcome>,
}

impl ProviderProbe<'_> {
    pub fn finish(&mut self, outcome: ProviderOutcome) {
        self.outcome = Some(outcome);
    }
}

impl Drop for ProviderProbe<'_> {
    fn drop(&mut self) {
        let outcome = self.outcome.unwrap_or(ProviderOutcome::Empty);
        self.meters
            .record(self.provider, outcome, self.started.elapsed());
    }
}

/// Thread-safe counters shared by all lyric requests.
#[derive(Default)]
pub struct ProviderMeters {
    inner: Mutex<HashMap<&'static str, Counters>>,
}

impl ProviderMeters {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a call and counts it immediately, even if the caller returns
    /// before a response arrives.
    pub fn start(&self, provider: &'static str) -> ProviderProbe<'_> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.entry(provider).or_default().calls += 1;
        ProviderProbe {
            meters: self,
            provider,
            started: Instant::now(),
            outcome: None,
        }
    }

    fn record(&self, provider: &'static str, outcome: ProviderOutcome, elapsed: Duration) {
        let millis = elapsed.as_millis().min(u128::from(u64::MAX)) as u64;
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let counters = inner.entry(provider).or_default();
        match outcome {
            ProviderOutcome::Success => counters.successes += 1,
            ProviderOutcome::Empty => counters.empty += 1,
            ProviderOutcome::Error => counters.errors += 1,
            ProviderOutcome::RateLimited => counters.rate_limited += 1,
            ProviderOutcome::Unavailable => counters.unavailable += 1,
        }
        counters.total_ms = counters.total_ms.saturating_add(millis);
        counters.last_ms = millis;
    }

    /// Returns a stable snapshot for the diagnostics command.
    pub fn snapshot(&self) -> Vec<ProviderStat> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        PROVIDERS
            .iter()
            .map(|provider| {
                let counters = inner.get(*provider).cloned().unwrap_or_default();
                ProviderStat {
                    provider: (*provider).to_string(),
                    calls: counters.calls,
                    successes: counters.successes,
                    empty: counters.empty,
                    errors: counters.errors,
                    rate_limited: counters.rate_limited,
                    unavailable: counters.unavailable,
                    total_ms: counters.total_ms,
                    last_ms: counters.last_ms,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_call_is_counted_once() {
        let meters = ProviderMeters::new();
        {
            let mut probe = meters.start("lyricsovh");
            probe.finish(ProviderOutcome::Success);
        }
        {
            let mut probe = meters.start("lyricsovh");
            probe.finish(ProviderOutcome::RateLimited);
        }
        {
            let _probe = meters.start("lyricsovh");
        }
        let stats = meters.snapshot();
        let lyricsovh = stats
            .iter()
            .find(|stat| stat.provider == "lyricsovh")
            .expect("the provider is always listed");
        assert_eq!(lyricsovh.calls, 3);
        assert_eq!(lyricsovh.successes, 1);
        assert_eq!(lyricsovh.rate_limited, 1);
        assert_eq!(lyricsovh.empty, 1);
    }

    #[test]
    fn unknown_providers_do_not_break_the_snapshot() {
        let meters = ProviderMeters::new();
        drop(meters.start("yandex"));
        let stats = meters.snapshot();
        assert_eq!(stats.len(), PROVIDERS.len());
        assert!(stats.iter().all(|stat| stat.calls <= 1));
    }
}
