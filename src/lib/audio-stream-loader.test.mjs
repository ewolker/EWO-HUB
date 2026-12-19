import test from "node:test";
import assert from "node:assert/strict";

import { beginStreamLoad } from "./audio-stream-loader.ts";
import { MEDIA_ERR_DECODE, MEDIA_ERR_NETWORK } from "./playback-recovery.ts";

class FakeAudio {
  constructor() {
    this.listeners = new Map();
    this.error = null;
    this.duration = 240;
    this.currentTime = 0;
    this.src = "";
    this.paused = true;
    this.playCalls = 0;
    this.pauseCalls = 0;
    this.loadCalls = 0;
    this.playResult = Promise.resolve();
  }

  get errorCode() {
    return this.error?.code;
  }

  pause() {
    this.paused = true;
    this.pauseCalls += 1;
  }

  setSource(url) {
    this.src = url;
    this.paused = false;
    this.loadCalls += 1;
  }

  play() {
    this.playCalls += 1;
    return this.playResult;
  }

  setPosition(seconds) {
    this.currentTime = seconds;
  }

  listen(type, listener) {
    const list = this.listeners.get(type) ?? [];
    list.push(listener);
    this.listeners.set(type, list);
    return () => {
      this.listeners.set(
        type,
        (this.listeners.get(type) ?? []).filter((entry) => entry !== listener),
      );
    };
  }

  emit(type) {
    for (const listener of [...(this.listeners.get(type) ?? [])]) listener();
  }
}

class ManualTimers {
  constructor() {
    this.nextId = 1;
    this.tasks = new Map();
  }

  after(callback, delayMs) {
    const id = this.nextId;
    this.nextId += 1;
    this.tasks.set(id, { callback, delayMs });
    return id;
  }

  cancel(handle) {
    this.tasks.delete(handle);
  }

  runNext() {
    const entry = this.tasks.entries().next();
    assert.equal(entry.done, false, "a timer is scheduled");
    const [id, task] = entry.value;
    this.tasks.delete(id);
    task.callback();
  }

  get pending() {
    return this.tasks.size;
  }
}

function setup(options = {}) {
  const audio = new FakeAudio();
  const timers = new ManualTimers();
  const positions = [];
  const load = beginStreamLoad({
    audio,
    url: "https://cdn.test/track",
    position: options.position ?? 12,
    timeoutMs: 20000,
    timers,
    onPosition: (position, duration) => positions.push({ position, duration }),
  });
  return { audio, timers, positions, load };
}

test("a cancelled load never plays, even when metadata was already queued", async () => {
  const { audio, load } = setup();
  // Capture the listener before cancellation to simulate an event that was
  // already queued when the player was closed.
  const queuedMetadata = audio.listeners.get("loadedmetadata")[0];
  load.cancel();
  queuedMetadata();

  await assert.rejects(load.promise, (error) => error.code === "cancelled");
  assert.equal(audio.playCalls, 0);
  assert.ok(audio.pauseCalls >= 1);
});

test("metadata arriving after cancellation does not start stale playback", async () => {
  const { audio, load } = setup();
  load.cancel();
  audio.emit("loadedmetadata");

  await assert.rejects(load.promise, (error) => error.code === "cancelled");
  assert.equal(audio.playCalls, 0);
  assert.equal(audio.listeners.get("loadedmetadata")?.length ?? 0, 0);
});

test("a cancelled load does not block the next URL-less transition", async () => {
  const first = setup();
  const queuedMetadata = first.audio.listeners.get("loadedmetadata")[0];
  const rejected = assert.rejects(first.load.promise, (error) => error.code === "cancelled");
  first.load.cancel();

  const second = setup({ position: 0 });
  second.audio.emit("loadedmetadata");
  await second.load.promise;
  await rejected;

  queuedMetadata();
  assert.equal(first.audio.playCalls, 0);
  assert.equal(second.audio.playCalls, 1);
  assert.equal(second.audio.src, "https://cdn.test/track");
});

test("a seek while waiting for metadata supersedes the recovery position", async () => {
  let target = 90;
  const { audio, load, positions } = setup({ position: () => target });
  target = 15;
  audio.emit("loadedmetadata");
  await load.promise;
  assert.equal(audio.currentTime, 15);
  assert.deepEqual(positions, [{ position: 15, duration: 240 }]);
});

test("metadata restores the saved position and starts playback", async () => {
  const { audio, timers, positions, load } = setup({ position: 33 });
  audio.duration = 200;
  audio.emit("loadedmetadata");

  await load.promise;
  assert.equal(audio.currentTime, 33);
  assert.deepEqual(positions, [{ position: 33, duration: 200 }]);
  assert.equal(audio.playCalls, 1);
  assert.equal(timers.pending, 0);
});

test("a load without metadata times out as a network failure", async () => {
  const { audio, timers, load } = setup();
  timers.runNext();

  await assert.rejects(load.promise, (error) => error.code === "network");
  assert.equal(audio.playCalls, 0);
});

test("NotAllowedError is classified as an autoplay block", async () => {
  const { audio, load } = setup();
  audio.playResult = Promise.reject({ name: "NotAllowedError" });
  audio.emit("loadedmetadata");

  await assert.rejects(load.promise, (error) => error.code === "blocked");
});

test("a media network error is not treated as an autoplay block", async () => {
  const { audio, load } = setup();
  audio.playResult = Promise.reject(new Error("network"));
  audio.error = { code: MEDIA_ERR_NETWORK };
  audio.emit("loadedmetadata");

  await assert.rejects(
    load.promise,
    (error) => error.code === "media" && error.mediaCode === MEDIA_ERR_NETWORK,
  );
});

test("a decode error is reported as a media failure", async () => {
  const { audio, load } = setup();
  audio.playResult = Promise.reject(new Error("decode"));
  audio.error = { code: MEDIA_ERR_DECODE };
  audio.emit("loadedmetadata");

  await assert.rejects(
    load.promise,
    (error) => error.code === "media" && error.mediaCode === MEDIA_ERR_DECODE,
  );
});

test("an ordinary play rejection without a media error stays unknown", async () => {
  const { audio, load } = setup();
  audio.playResult = Promise.reject(new Error("unexpected"));
  audio.emit("loadedmetadata");

  await assert.rejects(
    load.promise,
    (error) => error.code === "unknown" && error.retryable === true,
  );
});

test("an AbortError belongs to a superseded load and is cancelled", async () => {
  const { audio, load } = setup();
  audio.playResult = Promise.reject({ name: "AbortError" });
  audio.emit("loadedmetadata");

  await assert.rejects(load.promise, (error) => error.code === "cancelled");
});
