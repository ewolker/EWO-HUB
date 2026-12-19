import type { ArtistTrack, CollectionTrack, LocalTrack, MediaTrack } from "./types";

const keys = "qwertyuiop[]asdfghjkl;'zxcvbnm,.";
const letters = "йцукенгшщзхъфывапролджэячсмитьбю";
const roman = "a b v g d e zh z i y k l m n o p r s t u f h ts ch sh sch _ y _ e yu ya".split(" ");
const aliases = new Map([
  ["апфс", "автостопом по фазе сна"], ["капсайз", "cupsize"],
]);
export const normalize = (s: string) => s.toLowerCase().replace(/ё/g, "е").replace(/[^\p{L}\p{N}]+/gu, " ").trim();
const latin = (s: string) => s.replace(/[а-я]/g, c => roman[c.charCodeAt(0) - 1072].replace("_", ""));

export function queries(input: string) {
  const clean = normalize(input);
  const expanded = clean.split(" ").map(w => aliases.get(w) ?? w).join(" ");
  const layout = normalize(input.toLowerCase().replace(/[a-z\[\];',.]/g, c => letters[keys.indexOf(c)]));
  const translit = expanded.replace(/shch|sch|sh|ch|zh|ya|yu|ts|kh|[a-z]/g, c => {
    const index = roman.indexOf(c);
    return index >= 0 ? String.fromCharCode(1072 + index) : c === "kh" ? "х" : c;
  });
  return [...new Set([expanded, clean, translit, layout, latin(clean)])].filter(Boolean);
}

function close(a: string, b: string) {
  if (a.length < 4 || a.length > 48 || Math.abs(a.length - b.length) > 1) return false;
  let i = 0;
  while (i < a.length && a[i] === b[i]) i++;
  if (a.length !== b.length) return a.slice(i + Number(a.length > b.length)) === b.slice(i + Number(b.length > a.length));
  return a.slice(i + 1) === b.slice(i + 1) ||
    (a[i] === b[i + 1] && a[i + 1] === b[i] && a.slice(i + 2) === b.slice(i + 2));
}

const key = (t: CollectionTrack) => JSON.stringify([t.source, t.id]);
const identity = (t: CollectionTrack) => JSON.stringify([normalize(t.title), t.artists.map(normalize).sort(), normalize(t.version ?? "")]);

function entry(row: ArtistTrack) {
  const t = row.track;
  const title = normalize(t.title);
  const artist = normalize(t.artists.join(" "));
  const text = [artist, title, normalize(t.album ?? "")].join(" ");
  const words = [...new Set((text + " " + latin(text)).split(" ").filter(Boolean))];
  return { row, title, artist, words };
}

type Entry = ReturnType<typeof entry>;
export function artistMatches(value: string, names: string[]) {
  const terms = queries(value).map(q => q.split(" "));
  const seen = new Set<string>();
  return names.filter(name => {
    const id = normalize(name);
    if (!id || seen.has(id)) return false;
    seen.add(id);
    const words = id.split(" ");
    return terms.some(parts => parts.every(term => words.some(word => word.startsWith(term) || latin(word).startsWith(term) || close(term, word))));
  }).slice(0, 3);
}
const index = new Map<string, Entry>();
const lyrics = new Map<string, string>();
const storage = "ewo.catalog.v1";
let pendingSave = false;
let restored = false;

/** Persist public metadata only; never save lyrics, stream URLs, file paths or account data. */
function saveLater() {
  if (pendingSave || typeof window === "undefined") return;
  pendingSave = true;
  window.setTimeout(() => {
    pendingSave = false;
    const items: CollectionTrack[] = [];
    for (const { row: { track } } of index.values()) {
      const { source, id, title, artists, version, durationMs, album } = track;
      if (["hitmoz", "drivemusic", "audius"].includes(source)) {
        items.push({ source, id, title, artists, version, album, durationMs, liked: false, available: true });
      }
    }
    try { localStorage.setItem(storage, JSON.stringify(items.slice(-1200))); }
    catch { /* Memory-only when storage is disabled or full. */ }
  }, 900);
}

export function restoreCatalogue() {
  if (restored || typeof localStorage === "undefined") return;
  restored = true;
  try {
    const data: unknown = JSON.parse(localStorage.getItem(storage) ?? "[]");
    if (!Array.isArray(data)) return;
    for (const item of data.slice(-1200)) {
      if (!item || !["hitmoz", "drivemusic", "audius"].includes(item.source) ||
        typeof item.id !== "string" || typeof item.title !== "string" ||
        !Array.isArray(item.artists) || !item.artists.every((n: unknown) => typeof n === "string") ||
        (item.album != null && typeof item.album !== "string") ||
        (item.version != null && typeof item.version !== "string")) continue;
      if (!index.has(key(item))) index.set(key(item), entry({ track: item, sources: [item], isrcs: [], popular: false }));
      if (index.size >= 3000) break;
    }
  } catch { /* Ignore corrupt local metadata. */ }
}

export function mediaRow(item: MediaTrack): ArtistTrack {
  const track = { ...item, available: item.available ?? true, source: item.source ?? "yandex", liked: item.liked ?? false };
  return { track, sources: [track], isrcs: [], popular: false };
}

export function rememberLyrics(item: MediaTrack, text: string) {
  const row = mediaRow(item);
  const id = key(row.track);
  rememberTracks([row]);
  lyrics.delete(id);
  lyrics.set(id, normalize(text.slice(0, 16000)));
  if (lyrics.size > 100) lyrics.delete(lyrics.keys().next().value!);
}

export function knownArtists(value: string) {
  const names = new Set<string>();
  for (const { row } of index.values()) for (const artist of row.track.artists) names.add(artist);
  return artistMatches(value, Array.from(names));
}

export function rememberTracks(rows: ArtistTrack[]) {
  let changed = false;
  for (const row of rows) {
    if (!row.track.available || !["hitmoz", "drivemusic", "audius", "local", "yandex"].includes(row.track.source)) continue;
    const id = key(row.track);
    changed ||= !index.has(id);
    const previous = index.get(id)?.row;
    index.delete(id);
    index.set(id, entry(previous ? { ...row, track: { ...row.track,
      album: row.track.album ?? previous.track.album, coverUrl: row.track.coverUrl ?? previous.track.coverUrl } } : row));
    if (index.size > 3000) index.delete(index.keys().next().value!);
  }
  if (changed) saveLater();
}

export function localRows(tracks: LocalTrack[]): ArtistTrack[] {
  return tracks.filter(t => t.available).map(t => {
    const track: CollectionTrack = { source: "local", id: t.id, title: t.title, artists: [t.artist],
      album: t.album, coverUrl: t.coverUrl, durationMs: t.durationMs, liked: false, available: true };
    return { track, sources: [track], isrcs: [], popular: false };
  });
}

function rank(e: Entry, terms: string[][]) {
  let best = 0;
  for (const parts of terms) {
    let score = 0;
    for (const part of parts) {
      if (e.words.includes(part)) score += 12;
      else if (e.words.some(w => w.startsWith(part))) score += 8;
      else if (e.row.track.source !== "audius" && e.words.some(w => close(part, w))) score += 4;
      else { score = 0; break; }
    }
    if (!score) continue;
    const phrase = parts.join(" ");
    best = Math.max(best, score / parts.length + (phrase === e.title ? 20 : phrase === e.artist ? 10 : 0));
  }
  return best;
}

export function findTracks(query: string, extra: ArtistTrack[] = [], cached = true) {
  const terms = queries(query).map(q => q.split(" ").slice(0, 12));
  const matches: { row: ArtistTrack; score: number }[] = [];
  function consider(e: Entry) {
    const fragment = terms[0];
    const score = rank(e, terms) || (fragment?.length >= 2 && lyrics.size &&
      lyrics.get(key(e.row.track))?.includes(fragment.join(" ")) ? 3 : 0);
    if (score) matches.push({ row: e.row, score: score + Number(e.row.track.liked) });
  }
  extra.forEach(row => consider(entry(row)));
  if (cached) index.forEach(consider);
  return mergeRows(matches.sort((a,b) => b.score - a.score).map(m => m.row));
}

export function mergeRows(rows: ArtistTrack[]) {
  const byTitle = new Map<string, ArtistTrack[]>();
  const result: ArtistTrack[] = [];
  const seen = new Set<string>();
  for (const row of rows) {
    const t = row.track;
    if (seen.has(key(t))) {
      const existing = result.find(item => key(item.track) === key(t));
      if (existing) {
        existing.track.coverUrl ||= t.coverUrl;
        existing.track.album ||= t.album;
        const have = new Set(existing.sources.map(key));
        existing.sources.push(...row.sources.filter(source => !have.has(key(source))).slice(0, 32 - have.size));
      }
      continue;
    }
    seen.add(key(t));
    const signature = identity(t);
    const group = byTitle.get(signature) ?? [];
    const match = group.find(r => r.track.source !== t.source &&
      (r.isrcs.length && row.isrcs.length ? row.isrcs.some(code => r.isrcs.includes(code)) :
        t.durationMs && r.track.durationMs && Math.abs(t.durationMs - r.track.durationMs) <= 2000));
    if (match) {
      const have = new Set(match.sources.map(key));
      for (const source of row.sources) {
        if (match.sources.length < 32 && !have.has(key(source))) {
          match.sources.push(source);
          have.add(key(source));
        }
      }
      match.track.coverUrl ||= t.coverUrl;
      match.track.album ||= t.album;
      match.track.liked ||= t.liked;
      continue;
    }
    if (result.length >= 30) continue;
    const copy = { ...row, track: { ...t }, sources: [...row.sources] };
    group.push(copy);
    byTitle.set(signature, group);
    result.push(copy);
  }
  return result;
}
