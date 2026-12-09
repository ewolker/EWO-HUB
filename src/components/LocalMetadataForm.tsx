import { useI18n } from "../i18n";
import type { LocalTrack, LocalTrackMetadata } from "../lib/types";

export interface MetadataDraft {
  title: string;
  artist: string;
  album: string;
  albumArtist: string;
  trackNumber: string;
  year: string;
  genre: string;
}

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

interface Props {
  track: LocalTrack;
  draft: MetadataDraft;
  busy: boolean;
  onChange: (patch: Partial<MetadataDraft>) => void;
  onSave: () => void;
  onReset: () => void;
  onCancel: () => void;
}

/**
 * Inline editor of the user overrides.
 *
 * A blank input means "keep the original tag", so the form never turns an
 * untouched field into an override. The placeholder is the original value.
 */
export function LocalMetadataForm({
  track,
  draft,
  busy,
  onChange,
  onSave,
  onReset,
  onCancel,
}: Props) {
  const { t } = useI18n();
  const fields: Array<{
    key: keyof MetadataDraft;
    label: string;
    original: string;
    numeric?: boolean;
  }> = [
    {
      key: "title",
      label: t("local.fieldTitle"),
      original: track.original.title ?? track.title,
    },
    {
      key: "artist",
      label: t("local.fieldArtist"),
      original: track.original.artist ?? track.artist,
    },
    {
      key: "album",
      label: t("local.fieldAlbum"),
      original: track.original.album ?? t("local.notSet"),
    },
    {
      key: "albumArtist",
      label: t("local.fieldAlbumArtist"),
      original: track.original.albumArtist ?? t("local.notSet"),
    },
    {
      key: "trackNumber",
      label: t("local.fieldTrackNumber"),
      original: track.original.trackNumber?.toString() ?? t("local.notSet"),
      numeric: true,
    },
    {
      key: "year",
      label: t("local.fieldYear"),
      original: track.original.year?.toString() ?? t("local.notSet"),
      numeric: true,
    },
    {
      key: "genre",
      label: t("local.fieldGenre"),
      original: track.original.genre ?? t("local.notSet"),
    },
  ];

  return (
    <form
      className="local-editor"
      onSubmit={(event) => {
        event.preventDefault();
        onSave();
      }}
    >
      <div className="local-editor-head">
        <span className="mono-sm">{t("local.editTitle")}</span>
        <span className="faint mono-sm">{t("local.blankUsesOriginal")}</span>
      </div>
      <div className="local-fields">
        {fields.map((field) => (
          <label className="local-field" key={field.key}>
            <span className="local-field-label">{field.label}</span>
            <input
              className="input"
              value={draft[field.key]}
              inputMode={field.numeric ? "numeric" : "text"}
              placeholder={t("local.originalValue", { value: field.original })}
              onChange={(event) => onChange({ [field.key]: event.target.value })}
              disabled={busy}
            />
          </label>
        ))}
      </div>
      <div className="local-editor-actions">
        <span className="faint mono-sm">{t("local.overridesHint")}</span>
        <button type="button" className="btn btn-sm" onClick={onCancel} disabled={busy}>
          {t("local.cancel")}
        </button>
        <button
          type="button"
          className="btn btn-sm"
          onClick={onReset}
          disabled={busy || !track.overrides}
        >
          {t("local.reset")}
        </button>
        <button type="submit" className="btn btn-sm btn-accent" disabled={busy}>
          {busy ? t("local.saving") : t("local.save")}
        </button>
      </div>
    </form>
  );
}
