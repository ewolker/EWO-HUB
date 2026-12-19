import test from "node:test";
import assert from "node:assert/strict";
import { alternatives, preferredRows, remember } from "../../src/lib/recording-choice.ts";

const first = {
  source: "hitmoz", id: "1", title: "Test", artists: ["One", "Two"],
  durationMs: 120000, available: true,
};
const second = { ...first, source: "drivemusic", durationMs: 121000 };
const row = { track: first, sources: [first, second] };

function storage(t, value = null) {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { getItem: () => value, setItem: (_, next) => { value = next; } },
  });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else Reflect.deleteProperty(globalThis, "localStorage");
  });
}

test("saved selection follows the recording across changed list and artist order", (t) => {
  storage(t);
  remember(first, second);
  const rearranged = { track: { ...second, artists: ["Two", "One"] }, sources: [second, first] };
  const [unrelated, selected] = preferredRows([{ ...row, track: { ...first, title: "Other" } }, rearranged]);
  assert.equal(unrelated.preferred, undefined);
  assert.deepEqual(selected.preferred, { source: "drivemusic", trackId: "1" });
  assert.equal(row.preferred, undefined);
  remember(rearranged.track);
  assert.equal(preferredRows([row])[0].preferred, undefined);
});

test("missing, shorter and edited alternatives fall back to automatic selection", (t) => {
  storage(t);
  remember(first, second);
  for (const change of [{ available: false }, { id: "2" }, { durationMs: 30000 }, { version: "Radio Edit" }]) {
    const changed = { ...row, sources: [first, { ...second, ...change }] };
    assert.equal(preferredRows([changed])[0].preferred, undefined);
  }
  assert.equal(alternatives({ ...row, sources: [first, { ...second, durationMs: null }] }).length, 1);
});

test("malformed preferences do not stop playback", (t) => {
  storage(t, "{");
  assert.equal(preferredRows([row])[0].preferred, undefined);
  remember(first, second);
  assert.equal(preferredRows([row])[0].preferred.source, "drivemusic");
});
