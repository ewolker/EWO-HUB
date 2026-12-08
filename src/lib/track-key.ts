/**
 * Source-aware identity of a composition.
 *
 * A track identifier is only unique inside one music source: Yandex track
 * `42` and a future local track `42` are different recordings. Every part of
 * the interface that compares, caches or reloads tracks must use the pair,
 * not the identifier alone.
 *
 * This key is not a universal recording identity. ISRC, MusicBrainz and
 * acoustic fingerprints are separate future mechanisms.
 */

import type { MediaTrack } from "./types";

/** Source used by tracks created before the field existed. */
export const DEFAULT_TRACK_SOURCE = "yandex";

export interface TrackKey {
  source: string;
  trackId: string;
}

/** Payload of the source-aware stream refresh command. */
export type StreamRefreshRequest = {
  trackId: string;
  /** `null` asks the host to use the current track's source (legacy callers). */
  source: string | null;
};

/** Builds the IPC payload without inventing a source for the caller. */
export function streamRefreshRequest(trackId: string, source?: string | null): StreamRefreshRequest {
  return { trackId, source: source ?? null };
}

/** Normalizes an optional source. Only a missing value means legacy Yandex. */
export function normalizeTrackSource(source?: string | null): string {
  const value = source?.trim();
  return value ? value : DEFAULT_TRACK_SOURCE;
}

/** Builds the source-aware key of a queue item or a current track. */
export function trackKeyOf(
  track: Pick<MediaTrack, "id"> & { source?: string | null },
): TrackKey {
  return {
    source: normalizeTrackSource(track.source),
    trackId: track.id,
  };
}

export function sameTrackKey(
  first: TrackKey | null | undefined,
  second: TrackKey | null | undefined,
): boolean {
  if (!first || !second) return first === second;
  return first.source === second.source && first.trackId === second.trackId;
}

/**
 * Stable opaque identity for components that only need equality.
 *
 * `PlaybackRecovery` compares a reload job with the track that is current now;
 * it does not need to understand the key, but it must see the source. The JSON
 * pair cannot collide when identifiers contain separators.
 */
export function encodeTrackKey(key: TrackKey): string {
  return JSON.stringify([key.source, key.trackId]);
}

/** Parses an identity produced by [`encodeTrackKey`]. */
export function decodeTrackKey(value: string): TrackKey | null {
  try {
    const parsed: unknown = JSON.parse(value);
    if (
      Array.isArray(parsed) &&
      parsed.length === 2 &&
      typeof parsed[0] === "string" &&
      typeof parsed[1] === "string"
    ) {
      return { source: parsed[0], trackId: parsed[1] };
    }
  } catch {
    // A plain track identifier from an old caller is not a source-aware key.
  }
  return null;
}
