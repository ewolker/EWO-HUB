import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

import { useI18n } from "../i18n";
import type { LocalTrack } from "../lib/types";
import { Icon } from "./Icon";
import { draftsEqual, type MetadataDraft } from "./metadata-draft";

const FOCUSABLE =
  'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

interface Props {
  track: LocalTrack;
  draft: MetadataDraft;
  initial: MetadataDraft;
  saving: boolean;
  resetting: boolean;
  success: "saved" | "reset" | null;
  error: string | null;
  onChange: (patch: Partial<MetadataDraft>) => void;
  onSave: () => void;
  onReset: () => void;
  /** Closes the dialog without asking; the parent restores focus. */
  onClose: () => void;
}

/**
 * Metadata editor rendered above the whole application.
 *
 * The editor never writes tags of the audio file: it only stores overrides in
 * the EWO HUB library. A portal keeps the dialog outside the collection
 * containers, so no panel overflow can clip it. Focus is trapped inside while
 * it is open and returns to the row menu after closing.
 */
export function MetadataDialog({
  track,
  draft,
  initial,
  saving,
  resetting,
  success,
  error,
  onChange,
  onSave,
  onReset,
  onClose,
}: Props) {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDivElement>(null);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const restoreFocusRef = useRef<HTMLElement | null>(null);
  const confirmWasOpen = useRef(false);
  const busyWasActive = useRef(false);
  const dirty = !draftsEqual(draft, initial);
  const busy = saving || resetting;

  const requestClose = useCallback(() => {
    if (busy) return;
    if (dirty && !success) {
      const active = document.activeElement;
      if (active instanceof HTMLElement && dialogRef.current?.contains(active)) {
        restoreFocusRef.current = active;
      }
      setConfirmDiscard(true);
      return;
    }
    onClose();
  }, [busy, dirty, onClose, success]);

  useEffect(() => {
    const previous = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    const first = dialogRef.current?.querySelector<HTMLElement>(
      "input:not([disabled])",
    );
    (first ?? dialogRef.current)?.focus();
    return () => {
      document.body.style.overflow = previous;
    };
  }, []);

  useEffect(() => {
    if (confirmDiscard) {
      confirmWasOpen.current = true;
      return;
    }
    if (!confirmWasOpen.current) return;
    confirmWasOpen.current = false;
    const target = restoreFocusRef.current;
    if (target?.isConnected) target.focus();
    else dialogRef.current?.focus();
  }, [confirmDiscard]);

  useEffect(() => {
    if (busy) {
      busyWasActive.current = true;
      return;
    }
    if (!busyWasActive.current) return;
    busyWasActive.current = false;
    const dialog = dialogRef.current;
    if (!dialog || dialog.contains(document.activeElement)) return;
    const target = error
      ? dialog.querySelector<HTMLElement>("input:not([disabled])")
      : dialog.querySelector<HTMLElement>("button:not([disabled])");
    (target ?? dialog).focus();
  }, [busy, error]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const dialog = dialogRef.current;
      if (!dialog) return;

      if (event.key === "Escape") {
        event.preventDefault();
        if (confirmDiscard) {
          setConfirmDiscard(false);
          return;
        }
        requestClose();
        return;
      }
      if (event.key !== "Tab") return;

      const items = Array.from(
        dialog.querySelectorAll<HTMLElement>(FOCUSABLE),
      ).filter((item) => item.getClientRects().length > 0);
      if (items.length === 0) {
        event.preventDefault();
        dialog.focus();
        return;
      }
      const first = items[0];
      const last = items[items.length - 1];
      const active = document.activeElement;
      if (!dialog.contains(active)) {
        event.preventDefault();
        first.focus();
        return;
      }
      if (event.shiftKey && active === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && active === last) {
        event.preventDefault();
        first.focus();
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [confirmDiscard, requestClose]);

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

  return createPortal(
    <div
      className="metadata-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) requestClose();
      }}
    >
      <div
        className="metadata-dialog"
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="metadata-dialog-title"
        aria-busy={busy}
        tabIndex={-1}
      >
        <header className="metadata-head">
          <div className="metadata-cover" aria-hidden="true">
            <span>[~]</span>
            {track.coverUrl ? (
              <img
                src={track.coverUrl}
                alt=""
                draggable={false}
                onError={(event) => event.currentTarget.remove()}
              />
            ) : null}
          </div>
          <div className="metadata-head-text">
            <span className="panel-title" id="metadata-dialog-title">
              {t("metadata.title")}
            </span>
            <span className="metadata-track" title={track.title}>
              {track.title}
            </span>
            <span className="faint mono-sm">{t("metadata.localHint")}</span>
          </div>
          <button
            type="button"
            className="btn btn-sm btn-icon"
            onClick={requestClose}
            disabled={busy}
            title={t("collection.close")}
            aria-label={t("collection.close")}
          >
            <Icon name="close" />
          </button>
        </header>

        <form
          className="metadata-form"
          onSubmit={(event) => {
            event.preventDefault();
            if (!busy && !success) onSave();
          }}
        >
          <div className="metadata-body">
            <span className="faint mono-sm">{t("local.blankUsesOriginal")}</span>
            <div className="metadata-fields">
              {fields.map((field) => (
                <label className="local-field" key={field.key}>
                  <span className="local-field-label">{field.label}</span>
                  <input
                    className="input"
                    value={draft[field.key]}
                    inputMode={field.numeric ? "numeric" : "text"}
                    placeholder={t("local.originalValue", {
                      value: field.original,
                    })}
                    onChange={(event) =>
                      onChange({ [field.key]: event.target.value })
                    }
                    disabled={busy}
                    autoFocus={field.key === "title"}
                  />
                </label>
              ))}
            </div>

            {error ? (
              <div className="metadata-status tone-err" role="alert">
                {error}
              </div>
            ) : null}
            {success === "saved" ? (
              <div className="metadata-status tone-ok" role="status">
                {t("metadata.saved")}
              </div>
            ) : null}
            {success === "reset" ? (
              <div className="metadata-status tone-ok" role="status">
                {t("metadata.resetDone")}
              </div>
            ) : null}

            {confirmDiscard ? (
              <div className="metadata-discard" role="alert">
                <span>{t("metadata.unsaved")}</span>
                <div className="metadata-discard-actions">
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => setConfirmDiscard(false)}
                    autoFocus
                  >
                    {t("metadata.keepEditing")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm btn-danger"
                    onClick={onClose}
                  >
                    {t("metadata.discard")}
                  </button>
                </div>
              </div>
            ) : null}
          </div>

          <footer className="metadata-actions">
            <button
              type="button"
              className="btn btn-sm"
              onClick={onReset}
              disabled={busy || !track.overrides}
            >
              {resetting ? t("metadata.resetting") : t("local.reset")}
            </button>
            <span className="faint mono-sm metadata-hint">
              {t("local.overridesHint")}
            </span>
            <button
              type="button"
              className="btn btn-sm"
              onClick={requestClose}
              disabled={busy}
            >
              {t("local.cancel")}
            </button>
            <button
              type="submit"
              className="btn btn-sm btn-accent"
              disabled={busy || success !== null}
            >
              {saving ? t("local.saving") : t("local.save")}
            </button>
          </footer>
        </form>
      </div>
    </div>,
    document.body,
  );
}
