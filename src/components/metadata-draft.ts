import type { LocalTrack, LocalTrackMetadata } from "../lib/types";

/** Values of the seven editable fields, kept as strings for the inputs. */
export interface MetadataDraft {
  title: string;
  artist: string;
  album: string;
  albumArtist: string;
  trackNumber: string;
  year: string;
  genre: string;
}

/** Existing overrides only: a blank field means "use the file tag". */
export function draftFor(track: LocalTrack): MetadataDraft {
  return {
    title: track.overrides?.title ?? "",
    artist: track.overrides?.artist ?? "",
    album: track.overrides?.album ?? "",
    albumArtist: track.overrides?.albumArtist ?? "",
    trackNumber: track.overrides?.trackNumber?.toString() ?? "",
    year: track.overrides?.year?.toString() ?? "",
    genre: track.overrides?.genre ?? "",
  };
}

function text(value: string): string | null {
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function positive(value: string): number | null {
  const parsed = Number.parseInt(value.trim(), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
}

/** Sparse payload: empty fields are `null`, which clears the override. */
export function metadataFromDraft(draft: MetadataDraft): LocalTrackMetadata {
  return {
    title: text(draft.title),
    artist: text(draft.artist),
    album: text(draft.album),
    albumArtist: text(draft.albumArtist),
    trackNumber: positive(draft.trackNumber),
    year: positive(draft.year),
    genre: text(draft.genre),
  };
}

export function draftsEqual(left: MetadataDraft, right: MetadataDraft): boolean {
  const keys: Array<keyof MetadataDraft> = [
    "title",
    "artist",
    "album",
    "albumArtist",
    "trackNumber",
    "year",
    "genre",
  ];
  return keys.every((key) => left[key].trim() === right[key].trim());
}
