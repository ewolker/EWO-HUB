import type { ArtistTrack, CollectionTrack } from "./types";

const storageKey = "ewo.music.recordings.v1";
const normalized = (name: string) => name.trim().replace(/\s+/g, " ").toLowerCase();
const identity = (track: CollectionTrack) => JSON.stringify([
  normalized(track.title), normalized(track.version ?? ""), track.artists.map(normalized).sort(),
]);
const key = (track: CollectionTrack) => JSON.stringify([track.source, track.id]);

function choices(): Map<string, string> {
  try {
    const data: unknown = JSON.parse(localStorage.getItem(storageKey) ?? "[]");
    if (Array.isArray(data)) return new Map(data.filter((pair): pair is [string, string] =>
      Array.isArray(pair) && pair.length === 2 && pair.every((item) => typeof item === "string")));
  } catch { /* A missing or unreadable preference leaves automatic selection enabled. */ }
  return new Map();
}

export function alternatives({ track, sources }: ArtistTrack) {
  return sources.filter((item) => item.available && (matchesCommunityRecording(track, item, sources) ||
    (["hitmoz", "drivemusic"].includes(item.source) &&
    normalized(item.title) === normalized(track.title) &&
    normalized(item.version ?? "") === normalized(track.version ?? "") &&
    (track.durationMs ?? 0) > 0 && (item.durationMs ?? 0) > 0 &&
    Math.abs((track.durationMs ?? 0) - (item.durationMs ?? 0)) <= 2000)));
}

function matchesCommunityRecording(track: CollectionTrack, item: CollectionTrack, sources: CollectionTrack[]) {
  return ["fkcensor", "liberty"].includes(item.source) && key(track) !== key(item) &&
    [track, ...sources].some((source) => ["yandex", "fkcensor"].includes(source.source) &&
      source.id.split(":")[0] === item.id && normalized(source.title) === normalized(track.title));
}

export function remember(track: CollectionTrack, choice?: CollectionTrack) {
  const saved = choices();
  saved.delete(identity(track));
  if (choice) saved.set(identity(track), key(choice));
  localStorage.setItem(storageKey, JSON.stringify([...saved].slice(-500)));
}

export function preferredRows(rows: ArtistTrack[]) {
  const saved = choices();
  return rows.map((row) => {
    const choice = saved.get(identity(row.track));
    const item = choice && alternatives(row).find((candidate) => key(candidate) === choice);
    return item ? { ...row, preferred: { source: item.source, trackId: item.id } } : row;
  });
}
