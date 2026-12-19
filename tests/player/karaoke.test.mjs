import test from "node:test";
import assert from "node:assert/strict";
import { activeWordRange } from "../../src/lib/karaoke.ts";

const line = (text, words) => ({ text, words: words.map((text, i) => ({
  text, startMs: i * 100, endMs: i * 100 + 90,
})) });

test("LRCLIB tokens omit spaces and punctuation", () => {
  const song = line("We love you, bro", ["We", "love", "you,", "bro"]);
  assert.deepEqual(activeWordRange(song, 310), { start: 13, end: 16 });
  assert.equal(activeWordRange(song, 299), null);
});

test("repeated words, syllables and punctuation preserve original offsets", () => {
  const song = line("Тише,  тише!", ["Ти", "ше", " тише "]);
  assert.deepEqual(activeWordRange(song, 200), { start: 7, end: 11 });
  assert.equal(activeWordRange(line("Текст", ["Другой"]), 10), null);
  assert.equal(activeWordRange(line("Без таймингов", []), 10), null);
});
