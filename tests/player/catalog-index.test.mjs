import test from "node:test";
import assert from "node:assert/strict";
import { artistMatches, findTracks, mergeRows, rememberLyrics, rememberTracks, localRows } from "../../src/lib/catalog-index.ts";

function row(title, artist, source = "hitmoz") {
  const track = { id: title, source, title, artists: [artist], durationMs: 120000, available: true, liked: false };
  return { track, sources: [track], isrcs: [], popular: false };
}
const song = row("Танцуй (intro)", "Кишлак");
test("artist chips require the whole query and deduplicate normalized names", () => {
  assert.deepEqual(artistMatches("помогите э", ["Помогите.", "Помогите найти человека"]), []);
  assert.deepEqual(artistMatches("xxx", ["XXX", "XXX", "xxx."]), ["XXX"]);
  assert.deepEqual(artistMatches("киш тан", ["Кишлак"]), []);
  assert.deepEqual(artistMatches("киш", ["Кишлак"]), ["Кишлак"]);
});
test("lyrics phrases resolve to their track only after indexing", () => {
  const phrase = "февральский звон";
  assert.deepEqual(findTracks(phrase), []);
  const track = row("Весна", "Группа").track;
  rememberLyrics(track, "Февральский,\nзвон");
  assert.equal(findTracks(phrase)[0].track.id, track.id);
  assert.deepEqual(findTracks("февральский"), []);
});
test("live metadata enriches a cached result without duplicating its source", () => {
  const fresh = row(song.track.title, "Кишлак");
  fresh.track.coverUrl = "cover";
  const results = mergeRows([song, fresh]);
  assert.equal(results.length, 1);
  assert.equal(results[0].track.coverUrl, "cover");
  assert.equal(results[0].sources.length, 1);
  assert.equal(song.track.coverUrl, undefined);
});
test("prefixes, misspellings, transliteration, keyboard layout and aliases", () => {
  const tracks = [song, row("Панацея", "Автостопом по фазе сна"), row("Будка", "CUPSIZE")];
  for (const q of ["киш тан", "танц киш", "танц инт", "кишлк", "кишалк", "kishlak", "rbikfr"]) {
    assert.equal(findTracks(q, tracks)[0]?.track.title, song.track.title, q);
  }
  assert.equal(findTracks("апфс", tracks)[0]?.track.title, "Панацея");
  assert.equal(findTracks("капсайз", tracks)[0]?.track.title, "Будка");
  assert.deepEqual(findTracks("киш совсем другое", tracks), []);
});
test("merge credits only when editions and durations agree", () => {
  const alt = row(song.track.title, "Кишлак", "drivemusic");
  alt.track.coverUrl = "test";
  const [combined] = mergeRows([song, alt]);
  assert.equal(combined.sources.length, 2);
  assert.equal(combined.track.coverUrl, "test");
  assert.equal(song.track.coverUrl, undefined);
  alt.track.version = "live";
  assert.equal(mergeRows([song, alt]).length, 2);
  alt.track.version = null;
  alt.track.durationMs += 10000;
  assert.equal(mergeRows([song, alt]).length, 2);
});
test("local library and session search", () => {
  const tracks = localRows([{ id: "1", title: "Зимний вечер", artist: "Группа", available: true }]);
  assert.equal(findTracks("груп зим", tracks)[0].track.source, "local");
  rememberTracks(Array.from({ length: 3000 }, (_, i) => row("Песня " + i, "Группа " + i)));
  rememberTracks([song]);
  const start = performance.now();
  for (let i = 0; i < 10; i++) assert.equal(findTracks("кишлк тан")[0].track.title, song.track.title);
  console.log("Mean query ms", (performance.now() - start) / 10);
});
