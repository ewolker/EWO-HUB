//! Short-lived cache of prepared stream links.
//!
//! A signed Yandex link costs two network round trips to resolve. During a
//! short network outage the player may ask for the same track more than once,
//! and an explicit retry must never start a second resolution for a track that
//! is already being resolved. This module keeps a small LRU of recent links and
//! collapses concurrent requests for the same track into one resolution.
//!
//! Only successful results are cached. A failure is shared with the callers
//! that are waiting for the same request, but the next call starts a new one,
//! so a temporary outage never sticks to a track.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::music::ServiceError;

/// A playable link resolved by a host service.
#[derive(Debug, Clone)]
pub struct PreparedStream {
    pub url: String,
    /// True when the provider returned a short preview instead of the track.
    pub preview: bool,
}

/// Resolves a stream link on behalf of the shared player.
///
/// The trait keeps the player independent of the concrete music service, so a
/// unit test can simulate a slow or failing resolver without a network call.
pub trait StreamResolver: Send + Sync {
    fn resolve_stream(&self, track_id: &str, force: bool) -> Result<PreparedStream, ServiceError>;
}

struct CacheEntry {
    stream: PreparedStream,
    fetched_at: Instant,
}

/// One resolution in flight. Followers wait on `done` instead of issuing a
/// second request for the same track.
#[derive(Default)]
struct Flight {
    result: Mutex<Option<Result<PreparedStream, ServiceError>>>,
    done: Condvar,
}

struct Inner {
    entries: HashMap<String, CacheEntry>,
    /// Least recently used keys first.
    order: VecDeque<String>,
    flights: HashMap<String, Arc<Flight>>,
    /// Bumped by `clear`; a result fetched before a logout is not inserted
    /// into the cache that belongs to the next account.
    epoch: u64,
}

enum Claim {
    Leader { flight: Arc<Flight>, epoch: u64 },
    Follower(Arc<Flight>),
}

/// Keeps a leader honest even if `fetch` unwinds. Without it a panicking
/// resolver would leave the flight in the registry and every follower would
/// wait forever. In a release build `panic = "abort"` terminates the process
/// instead of unwinding, so the guard is a debug/test safety net; it must never
/// remove a newer flight that was created after a `clear`.
struct FlightGuard<'a> {
    cache: &'a StreamCache,
    track_id: &'a str,
    flight: Arc<Flight>,
    completed: bool,
}

impl FlightGuard<'_> {
    fn complete(&mut self, result: &Result<PreparedStream, ServiceError>, epoch: u64) {
        {
            let mut slot = self
                .flight
                .result
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = Some(result.clone());
            self.flight.done.notify_all();
        }
        let mut inner = self.cache.lock();
        self.remove_if_current(&mut inner);
        if inner.epoch == epoch {
            if let Ok(stream) = result {
                insert_entry(
                    &mut inner,
                    self.track_id,
                    stream.clone(),
                    Instant::now(),
                    self.cache.capacity,
                );
            }
        }
        self.completed = true;
    }

    fn remove_if_current(&self, inner: &mut Inner) {
        if inner
            .flights
            .get(self.track_id)
            .is_some_and(|current| Arc::ptr_eq(current, &self.flight))
        {
            inner.flights.remove(self.track_id);
        }
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        {
            let mut slot = self
                .flight
                .result
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.is_none() {
                *slot = Some(Err(ServiceError::new(
                    "internal",
                    "the stream request was interrupted",
                )));
                self.flight.done.notify_all();
            }
        }
        let mut inner = self.cache.lock();
        self.remove_if_current(&mut inner);
    }
}

/// Bounded LRU of prepared stream links with single-flight resolution.
pub struct StreamCache {
    capacity: usize,
    ttl: Duration,
    inner: Mutex<Inner>,
}

impl StreamCache {
    pub fn new(capacity: usize, ttl: Duration) -> Self {
        Self {
            capacity: capacity.max(1),
            ttl,
            inner: Mutex::new(Inner {
                entries: HashMap::new(),
                order: VecDeque::new(),
                flights: HashMap::new(),
                epoch: 0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Returns a link for `track_id`, using the cache unless `force` is set.
    ///
    /// Concurrent callers for the same track share one call to `fetch`: a
    /// forced caller joins an already running resolution because that request
    /// is fresh by definition. Errors are shared with the current waiters but
    /// are never cached.
    pub fn resolve<F>(
        &self,
        track_id: &str,
        force: bool,
        fetch: F,
    ) -> Result<PreparedStream, ServiceError>
    where
        F: FnOnce() -> Result<PreparedStream, ServiceError>,
    {
        let now = Instant::now();
        let claim = {
            let mut inner = self.lock();
            if force {
                remove_entry(&mut inner, track_id);
            } else if let Some(stream) = touch_entry(&mut inner, track_id, now, self.ttl) {
                return Ok(stream);
            }
            if let Some(flight) = inner.flights.get(track_id).cloned() {
                Claim::Follower(flight)
            } else {
                let flight = Arc::new(Flight::default());
                inner.flights.insert(track_id.to_string(), flight.clone());
                let epoch = inner.epoch;
                Claim::Leader { flight, epoch }
            }
        };

        match claim {
            Claim::Follower(flight) => wait_for_flight(&flight),
            Claim::Leader { flight, epoch } => {
                let mut guard = FlightGuard {
                    cache: self,
                    track_id,
                    flight: flight.clone(),
                    completed: false,
                };
                let result = fetch();
                guard.complete(&result, epoch);
                result
            }
        }
    }

    /// Drops every prepared link and every in-flight request. Called on logout
    /// and on account changes. Waiters that already hold an old flight still
    /// receive its result, but a new call starts a new resolution instead of
    /// joining a request signed for the previous account. The epoch check keeps
    /// the old result out of the new cache.
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.epoch = inner.epoch.wrapping_add(1);
        inner.entries.clear();
        inner.order.clear();
        inner.flights.clear();
    }

    #[cfg(test)]
    fn cached_at(&self, track_id: &str, now: Instant) -> Option<PreparedStream> {
        let mut inner = self.lock();
        touch_entry(&mut inner, track_id, now, self.ttl)
    }

    #[cfg(test)]
    fn insert_at(&self, track_id: &str, stream: PreparedStream, at: Instant) {
        let mut inner = self.lock();
        insert_entry(&mut inner, track_id, stream, at, self.capacity);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().entries.len()
    }
}

fn wait_for_flight(flight: &Flight) -> Result<PreparedStream, ServiceError> {
    let mut slot = flight
        .result
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    while slot.is_none() {
        slot = flight
            .done
            .wait(slot)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
    slot.clone()
        .unwrap_or_else(|| Err(ServiceError::new("api", "the stream request was lost")))
}

fn touch_entry(
    inner: &mut Inner,
    track_id: &str,
    now: Instant,
    ttl: Duration,
) -> Option<PreparedStream> {
    let fresh = inner
        .entries
        .get(track_id)
        .map(|entry| now.saturating_duration_since(entry.fetched_at) < ttl)
        .unwrap_or(false);
    if !fresh {
        remove_entry(inner, track_id);
        return None;
    }
    let stream = inner.entries.get(track_id)?.stream.clone();
    inner.order.retain(|key| key != track_id);
    inner.order.push_back(track_id.to_string());
    Some(stream)
}

fn insert_entry(
    inner: &mut Inner,
    track_id: &str,
    stream: PreparedStream,
    fetched_at: Instant,
    capacity: usize,
) {
    inner
        .entries
        .insert(track_id.to_string(), CacheEntry { stream, fetched_at });
    inner.order.retain(|key| key != track_id);
    inner.order.push_back(track_id.to_string());
    while inner.entries.len() > capacity {
        let Some(oldest) = inner.order.pop_front() else {
            break;
        };
        inner.entries.remove(&oldest);
    }
}

fn remove_entry(inner: &mut Inner, track_id: &str) {
    inner.entries.remove(track_id);
    inner.order.retain(|key| key != track_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::Barrier;
    use std::thread;

    fn stream(id: &str) -> PreparedStream {
        PreparedStream {
            url: format!("https://cdn.test/{id}"),
            preview: false,
        }
    }

    fn error(message: &str) -> ServiceError {
        ServiceError::new("network", message)
    }

    #[test]
    fn a_fresh_link_is_returned_without_a_second_request() {
        let cache = StreamCache::new(8, Duration::from_secs(120));
        let calls = AtomicUsize::new(0);
        let first = cache
            .resolve("a", false, || {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(stream("a"))
            })
            .expect("first");
        let second = cache
            .resolve("a", false, || {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(stream("a"))
            })
            .expect("cached");
        assert_eq!(first.url, second.url);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn an_expired_link_is_resolved_again() {
        let cache = StreamCache::new(8, Duration::from_secs(120));
        let now = Instant::now();
        cache.insert_at("a", stream("old"), now);
        assert!(cache
            .cached_at("a", now + Duration::from_secs(121))
            .is_none());
        let calls = AtomicUsize::new(0);
        let fresh = cache
            .resolve("a", false, || {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(stream("new"))
            })
            .expect("fresh");
        assert_eq!(fresh.url, "https://cdn.test/new");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_forced_request_ignores_the_cache() {
        let cache = StreamCache::new(8, Duration::from_secs(120));
        cache.insert_at("a", stream("old"), Instant::now());
        let refreshed = cache
            .resolve("a", true, || Ok(stream("new")))
            .expect("forced");
        assert_eq!(refreshed.url, "https://cdn.test/new");
    }

    #[test]
    fn the_least_recently_used_link_is_evicted() {
        let cache = StreamCache::new(2, Duration::from_secs(120));
        cache.insert_at("a", stream("a"), Instant::now());
        cache.insert_at("b", stream("b"), Instant::now());
        assert!(cache
            .cached_at("a", Instant::now())
            .is_some_and(|value| value.url.ends_with("/a")));
        cache.insert_at("c", stream("c"), Instant::now());
        assert_eq!(cache.len(), 2);
        assert!(cache.cached_at("b", Instant::now()).is_none());
        assert!(cache.cached_at("a", Instant::now()).is_some());
        assert!(cache.cached_at("c", Instant::now()).is_some());
    }

    #[test]
    fn concurrent_callers_share_one_resolution() {
        let cache = Arc::new(StreamCache::new(8, Duration::from_secs(120)));
        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(9));
        let mut threads = Vec::new();
        for _ in 0..8 {
            let cache = cache.clone();
            let calls = calls.clone();
            let barrier = barrier.clone();
            threads.push(thread::spawn(move || {
                barrier.wait();
                cache
                    .resolve("same", false, || {
                        calls.fetch_add(1, Ordering::Relaxed);
                        thread::sleep(Duration::from_millis(40));
                        Ok(stream("same"))
                    })
                    .expect("shared result")
            }));
        }
        barrier.wait();
        for thread in threads {
            assert_eq!(thread.join().expect("thread").url, "https://cdn.test/same");
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn an_error_is_shared_but_not_cached() {
        let cache = Arc::new(StreamCache::new(8, Duration::from_secs(120)));
        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(3));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let cache = cache.clone();
            let calls = calls.clone();
            let barrier = barrier.clone();
            threads.push(thread::spawn(move || {
                barrier.wait();
                cache.resolve("a", false, || {
                    calls.fetch_add(1, Ordering::Relaxed);
                    thread::sleep(Duration::from_millis(40));
                    Err(error("offline"))
                })
            }));
        }
        barrier.wait();
        for thread in threads {
            let failure = thread.join().expect("thread").expect_err("shared error");
            assert_eq!(failure.code, "network");
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(cache.len(), 0);

        let retried = cache
            .resolve("a", false, || {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(stream("a"))
            })
            .expect("retry");
        assert_eq!(retried.url, "https://cdn.test/a");
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_result_that_arrives_after_clear_is_not_cached() {
        let cache = Arc::new(StreamCache::new(8, Duration::from_secs(120)));
        let worker = cache.clone();
        let result = cache
            .resolve("a", false, || {
                worker.clear();
                Ok(stream("a"))
            })
            .expect("result");
        assert_eq!(result.url, "https://cdn.test/a");
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn a_forced_caller_joins_an_existing_resolution() {
        let cache = Arc::new(StreamCache::new(8, Duration::from_secs(120)));
        let forced_fetches = Arc::new(AtomicUsize::new(0));
        let (started, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();

        let leader_cache = cache.clone();
        let leader = thread::spawn(move || {
            leader_cache
                .resolve("a", false, || {
                    started.send(()).expect("started");
                    released.recv().expect("release");
                    Ok(stream("leader"))
                })
                .expect("leader result")
        });
        waiting
            .recv_timeout(Duration::from_secs(2))
            .expect("the leader started");

        let forced_cache = cache.clone();
        let forced_fetches_worker = forced_fetches.clone();
        let forced = thread::spawn(move || {
            forced_cache
                .resolve("a", true, || {
                    forced_fetches_worker.fetch_add(1, Ordering::Relaxed);
                    Ok(stream("forced"))
                })
                .expect("forced result")
        });

        // Let the forced caller reach the shared flight before the leader
        // publishes its result. A forced request still joins because the link
        // being resolved is fresh by definition.
        thread::sleep(Duration::from_millis(50));
        release.send(()).expect("release leader");

        let first = leader.join().expect("leader thread");
        let second = forced.join().expect("forced thread");
        assert_eq!(first.url, second.url);
        assert_eq!(first.url, "https://cdn.test/leader");
        assert_eq!(forced_fetches.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn clear_starts_a_new_flight_and_the_old_leader_keeps_it() {
        let cache = Arc::new(StreamCache::new(8, Duration::from_secs(120)));
        let (old_started, old_waiting) = mpsc::channel();
        let (old_release, old_released) = mpsc::channel();

        let old_cache = cache.clone();
        let old = thread::spawn(move || {
            old_cache
                .resolve("a", false, || {
                    old_started.send(()).expect("old started");
                    old_released.recv().expect("old release");
                    Ok(stream("old"))
                })
                .expect("old result")
        });
        old_waiting
            .recv_timeout(Duration::from_secs(2))
            .expect("the old leader started");

        cache.clear();

        let (new_started, new_waiting) = mpsc::channel();
        let (new_release, new_released) = mpsc::channel();
        let new_cache = cache.clone();
        let new = thread::spawn(move || {
            new_cache
                .resolve("a", false, || {
                    new_started.send(()).expect("new started");
                    new_released.recv().expect("new release");
                    Ok(stream("new"))
                })
                .expect("new result")
        });
        new_waiting
            .recv_timeout(Duration::from_secs(2))
            .expect("the new leader started");

        // The old leader finishes while the new one is still in flight. It may
        // serve its own waiter, but it must not remove the new flight or put
        // its link into the cache that belongs to the new session.
        old_release.send(()).expect("old release");
        assert_eq!(old.join().expect("old thread").url, "https://cdn.test/old");
        assert!(cache.cached_at("a", Instant::now()).is_none());
        assert!(cache.lock().flights.contains_key("a"));

        new_release.send(()).expect("new release");
        assert_eq!(new.join().expect("new thread").url, "https://cdn.test/new");
        assert!(cache
            .cached_at("a", Instant::now())
            .is_some_and(|value| value.url == "https://cdn.test/new"));
    }

    #[test]
    fn a_panicking_leader_releases_waiters_and_removes_its_flight() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let cache = Arc::new(StreamCache::new(8, Duration::from_secs(120)));
        let (started, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();

        let leader_cache = cache.clone();
        let leader = thread::spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                leader_cache.resolve("a", false, || {
                    started.send(()).expect("started");
                    released.recv().expect("release");
                    panic!("resolver panic");
                })
            }));
            outcome.is_err()
        });
        waiting
            .recv_timeout(Duration::from_secs(2))
            .expect("the leader started");

        let flight = cache
            .lock()
            .flights
            .get("a")
            .cloned()
            .expect("the flight is registered");
        let waiter = thread::spawn(move || wait_for_flight(&flight));
        release.send(()).expect("release the panicking leader");

        assert!(leader.join().expect("leader thread"));
        let failure = waiter
            .join()
            .expect("waiter thread")
            .expect_err("the waiter receives a sentinel");
        assert_eq!(failure.code, "internal");
        assert!(cache.lock().flights.is_empty());

        let next = cache
            .resolve("a", false, || Ok(stream("next")))
            .expect("a new leader starts after the panic");
        assert_eq!(next.url, "https://cdn.test/next");
    }
}
