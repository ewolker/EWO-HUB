import { useEffect } from "react";
import { onCoreEvent } from "./ipc";
import type { ArtistTrack, CollectionTrack } from "./types";

type Recording = Pick<CollectionTrack, "source" | "id" | "title" | "artists" | "version" | "durationMs" | "recordingSources">;

const normalize = (value: string) => value.normalize("NFC").trim().replace(/\s+/g, " ").toLowerCase();
const credits = (artists: string[]) => [...new Set(artists.flatMap((artist) => artist
  .split(/[,;&×]|\s+\(?(?:feat\.?|featuring|ft\.?|with|x)\s+/i)
  .map((name) => normalize(name.replace(/\)$/, ""))).filter(Boolean)))].sort();

export function sameRecording(left: Recording, right: Recording): boolean {
  if (left.source === right.source && left.id === right.id) return true;
  if (left.recordingSources?.some((key) => key.source === right.source && key.trackId === right.id)
    || right.recordingSources?.some((key) => key.source === left.source && key.trackId === left.id)) return true;
  if (!left.durationMs || !right.durationMs || Math.abs(left.durationMs - right.durationMs) > 2000) return false;
  const artists = credits(left.artists);
  return artists.length > 0 && !!normalize(left.title) && normalize(left.title) === normalize(right.title)
    && normalize(left.version ?? "") === normalize(right.version ?? "")
    && JSON.stringify(artists) === JSON.stringify(credits(right.artists));
}

export function patchArtistLikes(rows: ArtistTrack[], updated: CollectionTrack): ArtistTrack[] {
  const patch = (track: CollectionTrack) => sameRecording(track, updated) ? { ...track, liked: updated.liked } : track;
  return rows.map((row) => ({ ...row, track: patch(row.track), sources: row.sources.map(patch) }));
}

export function useRecordingLike(handler: (track: CollectionTrack) => void): void {
  useEffect(() => {
    let active = true;
    const subscription = onCoreEvent((event) => {
      if (active && event.kind === "collection" && event.name === "recording-like") {
        handler(event.payload as CollectionTrack);
      }
    });
    return () => {
      active = false;
      void subscription.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, [handler]);
}
