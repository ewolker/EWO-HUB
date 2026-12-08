import test from "node:test";
import assert from "node:assert/strict";

import {
  decodeTrackKey,
  encodeTrackKey,
  normalizeTrackSource,
  sameTrackKey,
  streamRefreshRequest,
  trackKeyOf,
} from "./track-key.ts";

test("the same identifier from two sources is two different tracks", () => {
  const yandex = trackKeyOf({ id: "42", source: "yandex" });
  const local = trackKeyOf({ id: "42", source: "local" });

  assert.deepEqual(yandex, { source: "yandex", trackId: "42" });
  assert.deepEqual(local, { source: "local", trackId: "42" });
  assert.equal(sameTrackKey(yandex, local), false);
  assert.equal(sameTrackKey(yandex, trackKeyOf({ id: "42", source: "yandex" })), true);
});

test("an absent source is legacy Yandex data", () => {
  assert.equal(normalizeTrackSource(undefined), "yandex");
  assert.equal(normalizeTrackSource(null), "yandex");
  assert.equal(normalizeTrackSource("   "), "yandex");
  assert.deepEqual(trackKeyOf({ id: "1" }), { source: "yandex", trackId: "1" });
});

test("a non-empty source is preserved exactly", () => {
  assert.equal(normalizeTrackSource("local"), "local");
  assert.equal(normalizeTrackSource("my.source_2"), "my.source_2");
  assert.equal(normalizeTrackSource(" Local "), "Local");
});

test("the opaque identity round-trips and keeps separators collision-free", () => {
  const keys = [
    { source: "yandex", trackId: "42" },
    { source: "local", trackId: "42" },
    { source: "local", trackId: "a:b" },
    { source: "yandex", trackId: '["local","a:b"]' },
  ];
  const encoded = keys.map(encodeTrackKey);

  assert.equal(new Set(encoded).size, keys.length);
  for (let index = 0; index < keys.length; index += 1) {
    assert.deepEqual(decodeTrackKey(encoded[index]), keys[index]);
  }
});

test("an old plain identifier is not silently treated as Yandex", () => {
  assert.equal(decodeTrackKey("42"), null);
  assert.equal(decodeTrackKey(""), null);
  assert.equal(decodeTrackKey('{"source":"yandex","trackId":"42"}'), null);
});

test("the IPC refresh payload carries the source verbatim", () => {
  assert.deepEqual(streamRefreshRequest("42", "local"), {
    trackId: "42",
    source: "local",
  });
  assert.deepEqual(streamRefreshRequest("42", "yandex"), {
    trackId: "42",
    source: "yandex",
  });
  // No source means "ask the host about its current track"; the interface
  // must not invent Yandex on behalf of a non-Yandex source.
  assert.deepEqual(streamRefreshRequest("42"), { trackId: "42", source: null });
  assert.deepEqual(streamRefreshRequest("42", null), { trackId: "42", source: null });
});
