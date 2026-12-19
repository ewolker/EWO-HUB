import test from "node:test";
import assert from "node:assert/strict";

import {
  MEDIA_ERR_DECODE,
  MEDIA_ERR_NETWORK,
  OFFLINE_CHECK_MS,
  PlaybackRecovery,
  RARE_CHECK_MS,
  RETRY_DELAYS_MS,
  STALL_GRACE_MS,
  transportMode,
  transportShowsPause,
} from "./playback-recovery.ts";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((accept, deny) => {
    resolve = accept;
    reject = deny;
  });
  return { promise, resolve, reject };
}

class ManualScheduler {
  constructor() {
    this.now = 0;
    this.nextId = 1;
    this.tasks = new Map();
    this.delays = [];
  }

  schedule(callback, delayMs) {
    const id = this.nextId;
    this.nextId += 1;
    this.tasks.set(id, { at: this.now + delayMs, callback });
    this.delays.push(delayMs);
    return id;
  }

  cancel(id) {
    this.tasks.delete(id);
  }

  get pending() {
    return this.tasks.size;
  }

  advance(ms) {
    const target = this.now + ms;
    for (;;) {
      let next = null;
      for (const entry of this.tasks.entries()) {
        if (entry[1].at <= target && (next === null || entry[1].at < next[1].at)) {
          next = entry;
        }
      }
      if (next === null) break;
      this.tasks.delete(next[0]);
      this.now = next[1].at;
      next[1].callback();
    }
    this.now = target;
  }
}

class Host {
  constructor() {
    this.scheduler = new ManualScheduler();
    this.resolvers = [];
    this.loaders = [];
    this.statuses = [];
    this.resolveCalls = [];
    this.loadCalls = [];
    this.online = true;
    this.randomValue = 0.5;
  }

  resolve(trackId) {
    this.resolveCalls.push(trackId);
    const next = this.resolvers.shift();
    assert.ok(next, `unexpected resolve for ${trackId}`);
    return next(trackId);
  }

  load(trackId, link, position) {
    this.loadCalls.push({ trackId, url: link.url, revision: link.revision, position });
    const next = this.loaders.shift();
    return next ? next(trackId, link, position) : Promise.resolve();
  }

  schedule(callback, delayMs) {
    return this.scheduler.schedule(callback, delayMs);
  }

  cancel(id) {
    this.scheduler.cancel(id);
  }

  random() {
    return this.randomValue;
  }

  isOnline() {
    return this.online;
  }

  report(status) {
    this.statuses.push(status);
  }

  get last() {
    return this.statuses[this.statuses.length - 1];
  }
}

function playingSetup(host) {
  const recovery = new PlaybackRecovery(host);
  recovery.adopt("a", { url: "https://cdn.test/a", revision: 1 }, true);
  recovery.notifyPlaying("a");
  assert.equal(host.last.phase, "playing");
  return recovery;
}

function fail(message, extra = {}) {
  return { code: "network", message, retryable: true, ...extra };
}

test("a successful playback resets the attempt counter", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  assert.deepEqual(host.last, {
    phase: "playing",
    attempt: 0,
    maxAttempts: RETRY_DELAYS_MS.length,
    retryInMs: null,
    reason: null,
  });
  recovery.notifyMediaError("a", MEDIA_ERR_NETWORK, 12);
  assert.equal(host.last.phase, "retrying");
  assert.equal(host.last.attempt, 1);
  host.scheduler.advance(1000);
  return flush().then(() => {
    assert.equal(host.last.phase, "playing");
    assert.equal(host.last.attempt, 0);
    assert.equal(host.last.retryInMs, null);
  });
});

test("a network media error reloads the same link from the saved position", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyMediaError("a", MEDIA_ERR_NETWORK, 42);
  assert.equal(host.last.phase, "retrying");
  assert.equal(host.last.retryInMs, 1000);
  assert.equal(host.resolveCalls.length, 0);
  host.scheduler.advance(1000);
  await flush();
  assert.equal(host.loadCalls.length, 1);
  assert.deepEqual(host.loadCalls[0], {
    trackId: "a",
    url: "https://cdn.test/a",
    revision: 1,
    position: 42,
  });
  assert.equal(host.last.phase, "playing");
});

test("a decode error asks for one fresh link and restores the position", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  const fresh = deferred();
  host.resolvers.push(() => fresh.promise);
  host.loaders.push(() => Promise.resolve());

  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 55);
  assert.equal(host.last.phase, "resolving");
  assert.equal(host.resolveCalls.length, 1);
  assert.equal(host.scheduler.pending, 0);

  fresh.resolve({ url: "https://cdn.test/a-fresh", revision: 2 });
  await flush();
  assert.equal(host.loadCalls.length, 1);
  assert.equal(host.loadCalls[0].url, "https://cdn.test/a-fresh");
  assert.equal(host.loadCalls[0].position, 55);
  assert.equal(host.last.phase, "playing");
});

test("a second decode error does not force another link", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.resolvers.push(() => Promise.resolve({ url: "https://cdn.test/a-fresh", revision: 2 }));
  host.loaders.push(() => Promise.reject({ code: "media", mediaCode: MEDIA_ERR_DECODE }));

  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 10);
  await flush();
  assert.equal(host.resolveCalls.length, 1);
  assert.equal(host.last.phase, "retrying");
  assert.equal(host.last.attempt, 1);
  assert.equal(host.last.retryInMs, 1000);

  host.scheduler.advance(1000);
  await flush();
  assert.equal(host.resolveCalls.length, 1);
  assert.equal(host.loadCalls.length, 2);
  assert.equal(host.loadCalls[1].url, "https://cdn.test/a-fresh");
});

test("a broken recording advances once only after the new link and short retry fail", async () => {
  const host = new Host();
  const skipped = [];
  host.unavailable = (id) => skipped.push(id);
  const recovery = playingSetup(host);
  host.resolvers.push(() => Promise.resolve({ url: "https://cdn.test/new", revision: 2 }));
  const broken = () => Promise.reject({ code: "media", mediaCode: MEDIA_ERR_DECODE });
  host.loaders.push(broken, broken);
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 0);
  await flush();
  assert.deepEqual(skipped, []);
  host.scheduler.advance(1000);
  await flush();
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 0);
  assert.deepEqual(skipped, ["a"]);
  assert.equal(host.scheduler.pending, 0);
});

test("retry delays follow 1, 2, 4, 8, 15 and 30 seconds", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyMediaError("a", MEDIA_ERR_NETWORK, 5);
  assert.equal(host.last.retryInMs, 1000);

  // The first reload fails too. A network media error after the first attempt
  // asks for a new link; the resolver is offline as well.
  host.loaders.push(() => Promise.reject(fail("offline", { mediaCode: MEDIA_ERR_NETWORK })));
  host.resolvers.push(() => Promise.reject(fail("offline")));
  host.scheduler.advance(1000);
  await flush();
  assert.equal(host.last.attempt, 2);

  for (const delay of [2000, 4000, 8000, 15000, 30000]) {
    host.resolvers.push(() => Promise.reject(fail("offline")));
    host.scheduler.advance(delay);
    await flush();
  }

  assert.deepEqual(
    host.scheduler.delays.slice(0, RETRY_DELAYS_MS.length),
    RETRY_DELAYS_MS.slice(),
  );
  assert.equal(host.last.phase, "failed");
  assert.equal(host.last.attempt, RETRY_DELAYS_MS.length);
  assert.equal(host.scheduler.delays[RETRY_DELAYS_MS.length], RARE_CHECK_MS);
});

test("a 429 Retry-After replaces the scheduled delay", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.resolvers.push(() =>
    Promise.reject({ code: "rate_limit", status: 429, retryAfterMs: 7000, retryable: true }),
  );
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 3);
  await flush();
  assert.equal(host.last.phase, "retrying");
  assert.equal(host.last.attempt, 1);
  assert.equal(host.last.retryInMs, 7000);
  assert.equal(host.scheduler.delays[0], 7000);
});

test("a server error is retried and the server delay is respected", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.resolvers.push(() =>
    Promise.reject({ code: "api", status: 503, retryAfterMs: 2500, retryable: true }),
  );
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 3);
  await flush();
  assert.equal(host.last.reason, "server");
  assert.equal(host.last.retryInMs, 2500);
  host.resolvers.push(() => Promise.resolve({ url: "https://cdn.test/a-new", revision: 4 }));
  host.scheduler.advance(2500);
  await flush();
  assert.equal(host.resolveCalls.length, 2);
});

test("rare checks continue after the retry budget is spent and repeat on failure", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyMediaError("a", MEDIA_ERR_NETWORK, 1);
  host.loaders.push(() => Promise.reject(fail("offline", { mediaCode: MEDIA_ERR_NETWORK })));
  host.resolvers.push(() => Promise.reject(fail("offline")));
  host.scheduler.advance(1000);
  await flush();
  for (const delay of [2000, 4000, 8000, 15000, 30000]) {
    host.resolvers.push(() => Promise.reject(fail("offline")));
    host.scheduler.advance(delay);
    await flush();
  }
  assert.equal(host.last.phase, "failed");
  assert.equal(host.scheduler.delays.at(-1), RARE_CHECK_MS);
  const resolvesBefore = host.resolveCalls.length;

  host.resolvers.push(() => Promise.reject(fail("offline")));
  host.scheduler.advance(RARE_CHECK_MS);
  await flush();
  assert.equal(host.resolveCalls.length, resolvesBefore + 1);
  assert.equal(host.last.phase, "failed");
  assert.equal(host.scheduler.delays.at(-1), RARE_CHECK_MS);
});

test("an offline failure waits without spending attempts and an online hint retries", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.online = false;
  recovery.notifyMediaError("a", MEDIA_ERR_NETWORK, 9);
  assert.equal(host.last.phase, "waiting-network");
  assert.equal(host.last.attempt, 0);
  assert.equal(host.last.retryInMs, null);
  assert.equal(host.scheduler.delays[0], OFFLINE_CHECK_MS);

  host.scheduler.advance(OFFLINE_CHECK_MS);
  await flush();
  assert.equal(host.last.phase, "waiting-network");
  assert.equal(host.scheduler.pending, 1);

  host.online = true;
  recovery.notifyOnline();
  await flush();
  assert.equal(host.loadCalls.length, 1);
  assert.equal(host.loadCalls[0].position, 9);
  assert.equal(host.last.phase, "playing");
});

test("online and offline hints alone do not disturb healthy playback", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  const before = host.statuses.length;
  recovery.notifyOffline();
  recovery.notifyOnline();
  assert.equal(host.statuses.length, before);
  assert.equal(host.last.phase, "playing");
});

test("a stall is given a grace period before the same link is reloaded", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyStalled("a", 77);
  assert.equal(host.last.phase, "stalled");
  host.scheduler.advance(STALL_GRACE_MS - 1);
  assert.equal(host.loadCalls.length, 0);
  host.scheduler.advance(1);
  await flush();
  assert.equal(host.loadCalls.length, 1);
  assert.equal(host.loadCalls[0].position, 77);
  assert.equal(host.last.phase, "playing");
});

test("playback recovering during the stall grace period cancels the reload", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyStalled("a", 20);
  recovery.notifyPlaying("a");
  host.scheduler.advance(STALL_GRACE_MS);
  assert.equal(host.loadCalls.length, 0);
  assert.equal(host.last.phase, "playing");
});

test("manual pause cancels a pending retry and the rare check", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyMediaError("a", MEDIA_ERR_NETWORK, 4);
  assert.equal(host.scheduler.pending, 1);
  recovery.manualPause();
  assert.equal(host.last.phase, "idle");
  assert.equal(host.scheduler.pending, 0);
  host.scheduler.advance(24 * 60 * 60 * 1000);
  await flush();
  assert.equal(host.loadCalls.length, 0);
});

test("manual play retries at once and forces a fresh link", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.resolvers.push(() => Promise.reject({ code: "auth", retryable: false }));
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 6);
  await flush();
  assert.equal(host.last.phase, "failed");
  assert.equal(host.last.reason, "auth");
  assert.equal(host.scheduler.pending, 0);

  host.resolvers.push(() => Promise.resolve({ url: "https://cdn.test/a-manual", revision: 7 }));
  recovery.manualPlay();
  await flush();
  assert.equal(host.resolveCalls.length, 2);
  assert.equal(host.loadCalls.length, 1);
  assert.equal(host.loadCalls[0].url, "https://cdn.test/a-manual");
  assert.equal(host.last.phase, "playing");
});

test("a stale answer for an old track is ignored", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  const old = deferred();
  host.resolvers.push(() => old.promise);
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 8);
  assert.equal(host.last.phase, "resolving");

  recovery.adopt("b", { url: "https://cdn.test/b", revision: 1 }, true);
  old.resolve({ url: "https://cdn.test/a-late", revision: 99 });
  await flush();
  assert.equal(host.loadCalls.length, 0);
  assert.equal(host.last.phase, "buffering");

  recovery.adopt(null, null, false);
  assert.equal(host.last.phase, "idle");
});

test("a non-retryable auth failure fails without scheduling a rare check", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.resolvers.push(() => Promise.reject({ code: "auth", retryable: false }));
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 2);
  await flush();
  assert.equal(host.last.phase, "failed");
  assert.equal(host.last.retryInMs, null);
  assert.equal(host.scheduler.pending, 0);
});

test("a blocked play fails without retrying", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyBlocked("a");
  assert.equal(host.last.phase, "failed");
  assert.equal(host.last.reason, "blocked");
  assert.equal(host.scheduler.pending, 0);
  assert.equal(host.loadCalls.length, 0);
});

test("two media errors during a resolve start only one request", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  const pending = deferred();
  host.resolvers.push(() => pending.promise);
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 1);
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 1);
  assert.equal(host.resolveCalls.length, 1);
  assert.equal(host.last.phase, "resolving");
  pending.resolve({ url: "https://cdn.test/a-one", revision: 2 });
  await flush();
  assert.equal(host.loadCalls.length, 1);
});

test("a pad track starts idle and a new track restarts the cycle", () => {
  const host = new Host();
  const recovery = new PlaybackRecovery(host);
  recovery.adopt("a", { url: "https://cdn.test/a", revision: 1 }, false);
  assert.equal(host.last.phase, "idle");
  recovery.adopt("a", { url: "https://cdn.test/a", revision: 1 }, true);
  assert.equal(host.last.phase, "buffering");
  recovery.notifyStalled("a", 4);
  recovery.adopt("b", { url: "https://cdn.test/b", revision: 1 }, true);
  assert.equal(host.last.phase, "buffering");
  assert.equal(host.last.attempt, 0);
  assert.equal(host.scheduler.pending, 0);
});

test("a permanent API 404 does not schedule a rare check", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.resolvers.push(() =>
    Promise.reject({ code: "api", status: 404, retryable: false }),
  );
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 3);
  await flush();
  assert.equal(host.last.phase, "failed");
  assert.equal(host.last.reason, "api");
  assert.equal(host.scheduler.pending, 0);
  const resolves = host.resolveCalls.length;
  host.scheduler.advance(RARE_CHECK_MS * 5);
  await flush();
  assert.equal(host.resolveCalls.length, resolves);
});

test("a 404 is permanent even when the host wrongly marks it retryable", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.resolvers.push(() =>
    Promise.reject({ code: "api", status: 404, retryable: true }),
  );
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 3);
  await flush();
  assert.equal(host.last.phase, "failed");
  assert.equal(host.scheduler.pending, 0);
});

test("a failed forced resolve asks again on the next attempt", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  host.resolvers.push(() =>
    Promise.reject({ code: "api", status: 503, retryable: true }),
  );
  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 9);
  await flush();
  assert.equal(host.last.phase, "retrying");
  assert.equal(host.last.attempt, 1);
  assert.equal(host.resolveCalls.length, 1);

  host.resolvers.push(() =>
    Promise.resolve({ url: "https://cdn.test/a-fresh", revision: 2 }),
  );
  host.loaders.push(() => Promise.resolve());
  host.scheduler.advance(1000);
  await flush();
  assert.equal(host.resolveCalls.length, 2);
  assert.equal(host.loadCalls.length, 1);
  assert.equal(host.loadCalls[0].url, "https://cdn.test/a-fresh");
});

test("a track change cancels the retry timer of the previous track", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyMediaError("a", MEDIA_ERR_NETWORK, 4);
  assert.equal(host.scheduler.pending, 1);
  recovery.adopt("b", { url: "https://cdn.test/b", revision: 1 }, true);
  assert.equal(host.scheduler.pending, 0);
  assert.equal(host.last.phase, "buffering");
  host.scheduler.advance(24 * 60 * 60 * 1000);
  assert.equal(host.loadCalls.length, 0);
});

test("a play rejection with NotAllowedError is an autoplay block", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyPlayRejected("a", { name: "NotAllowedError" }, undefined, 5);
  assert.equal(host.last.phase, "failed");
  assert.equal(host.last.reason, "blocked");
  assert.equal(host.scheduler.pending, 0);
});

test("a play rejection with a media network error keeps recovery alive", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyPlayRejected("a", { name: "NotAllowedError" }, MEDIA_ERR_NETWORK, 5);
  assert.equal(host.last.phase, "retrying");
  assert.equal(host.last.reason, "network");
  assert.equal(host.last.attempt, 1);
});

test("a play rejection with a decode error asks for a fresh link", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  const pending = deferred();
  host.resolvers.push(() => pending.promise);
  host.loaders.push(() => Promise.resolve());
  recovery.notifyPlayRejected("a", { name: "NotAllowedError" }, MEDIA_ERR_DECODE, 5);
  assert.equal(host.last.phase, "resolving");
  assert.equal(host.resolveCalls.length, 1);
  pending.resolve({ url: "https://cdn.test/a-fresh", revision: 2 });
  await flush();
  assert.equal(host.loadCalls.length, 1);
  assert.equal(host.loadCalls[0].url, "https://cdn.test/a-fresh");
});

test("an ordinary play rejection is retried, not treated as an autoplay block", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyPlayRejected("a", new Error("unexpected"), undefined, 5);
  assert.equal(host.last.phase, "retrying");
  assert.equal(host.last.reason, "network");
  assert.notEqual(host.last.reason, "blocked");
});

test("an AbortError from a superseded play is ignored", () => {
  const host = new Host();
  const recovery = playingSetup(host);
  recovery.notifyPlayRejected("a", { name: "AbortError" }, undefined, 5);
  assert.equal(host.last.phase, "playing");
  assert.equal(host.scheduler.pending, 0);
});

test("manual pause invalidates a load that is already in flight", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  const resolved = deferred();
  const loaded = deferred();
  host.resolvers.push(() => resolved.promise);
  host.loaders.push(() => loaded.promise);

  recovery.manualPlay();
  resolved.resolve({ url: "https://cdn.test/a-fresh", revision: 2 });
  await flush();
  assert.equal(host.loadCalls.length, 1);
  assert.equal(host.last.phase, "buffering");

  recovery.manualPause();
  loaded.reject({ code: "cancelled", retryable: false });
  await flush();

  assert.equal(host.last.phase, "idle");
  assert.equal(host.scheduler.pending, 0);
  assert.equal(host.loadCalls.length, 1);
});

test("a track change discards a load of the previous track", async () => {
  const host = new Host();
  const recovery = playingSetup(host);
  const resolved = deferred();
  const loaded = deferred();
  host.resolvers.push(() => resolved.promise);
  host.loaders.push(() => loaded.promise);

  recovery.notifyMediaError("a", MEDIA_ERR_DECODE, 10);
  resolved.resolve({ url: "https://cdn.test/a-fresh", revision: 2 });
  await flush();
  assert.equal(host.loadCalls.length, 1);

  recovery.adopt("b", { url: "https://cdn.test/b", revision: 1 }, true);
  loaded.resolve();
  await flush();

  assert.equal(host.last.phase, "buffering");
  assert.equal(host.loadCalls.length, 1);
  assert.equal(host.scheduler.pending, 0);
});

test("the transport uses one recovery-aware decision for every entry point", () => {
  assert.equal(transportMode("failed", true), "retry");
  assert.equal(transportMode("failed", false), "retry");
  assert.equal(transportMode("playing", true), "pause");
  assert.equal(transportMode("playing", false), "play");
  assert.equal(transportMode("retrying", true), "pause");
  assert.equal(transportShowsPause("failed", true), false);
  assert.equal(transportShowsPause("retrying", true), true);
  assert.equal(transportShowsPause("idle", false), false);
});
