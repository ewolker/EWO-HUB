import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";

import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { hub } from "../lib/ipc";
import type { CollectionTrack, MediaTrack } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";
import { canStartTrackWave } from "../lib/use-track-wave";
import { Icon } from "./Icon";

/** Dictionary key of a source display name; unknown sources keep their id. */
export function sourceKey(source: string): StringKey | null {
  if (source === "yandex") return "collection.source.yandex";
  if (source === "local") return "collection.source.local";
  if (source === "external") return "collection.source.external";
  if (source === "hitmoz") return "collection.source.hitmoz";
  if (source === "drivemusic") return "collection.source.drivemusic";
  if (source === "fkcensor") return "collection.source.fkcensor";
  if (source === "liberty") return "collection.source.liberty";
  if (source === "audius") return "collection.source.audius";
  return null;
}

/** Stable identity of a collection row: the source is part of the key. */
export function collectionKey(track: Pick<CollectionTrack, "source" | "id">): string {
  return `${track.source}\u0000${track.id}`;
}

export function formatTrackDuration(ms?: number | null): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms <= 0) return "--:--";
  const total = Math.round(ms / 1000);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  const pad = (value: number) => String(value).padStart(2, "0");
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${minutes}:${pad(seconds)}`;
}

/**
 * A small source marker next to a foreign title.
 *
 * Yandex is the primary catalogue and stays unmarked. Every other source gets
 * a star whose tooltip names it. The mark is focusable, so the tooltip is
 * reachable from the keyboard, and it is not part of any button, so pressing
 * it never starts a track or changes a selection.
 */
export function SourceMark({ source, focusable = true }: { source: string; focusable?: boolean }) {
  const { t } = useI18n();
  if (source === "yandex") return null;
  const key = sourceKey(source);
  const label = key ? t(key) : source;
  return (
    <span
      className="track-source"
      tabIndex={focusable ? 0 : undefined}
      data-tip={label}
      aria-label={label}
    >
      *
    </span>
  );
}

export interface TrackActionsProps {
  /** Duration shown before the like control, as in every list of the shell. */
  duration: string;
  /** The same action as the main row area; the duration is a play target too. */
  onPlay?: () => void;
  playDisabled?: boolean;
  liked?: boolean;
  likeTitle?: string;
  onLike?: () => void;
  onDislike?: () => void;
  disliked?: boolean;
  likeDisabled?: boolean;
  menuTitle?: string;
  /** Menu items of the `⋯` control. Without items the control is not rendered. */
  menu?: ReactNode;
}

export function TrackMenu({ label, children, above = false }: { label: string; children: ReactNode; above?: boolean }) {
  const details = useRef<HTMLDetailsElement | null>(null);
  const body = useRef<HTMLDivElement | null>(null);
  const [open, setOpen] = useState(false);
  useLayoutEffect(() => {
    const menu = body.current;
    const trigger = details.current?.querySelector("summary");
    if (!open || !menu || !trigger || typeof menu.showPopover !== "function") return;
    menu.showPopover();
    const place = () => {
      const button = trigger.getBoundingClientRect();
      const bounds = menu.getBoundingClientRect();
      const gap = 4;
      const up = above || button.bottom + gap + bounds.height > window.innerHeight;
      menu.style.left = `${Math.max(gap, Math.min(button.right - bounds.width, window.innerWidth - bounds.width - gap))}px`;
      menu.style.top = `${Math.max(gap, Math.min(up ? button.top - bounds.height - gap : button.bottom + gap, window.innerHeight - bounds.height - gap))}px`;
    };
    place();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
      if (menu.matches(":popover-open")) menu.hidePopover();
    };
  }, [open, above]);
  useEffect(() => {
    if (!open) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !details.current?.contains(event.target)) {
        if (details.current) details.current.open = false;
      }
    };
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [open]);
  return (
    <details ref={details} className={`track-menu${above ? " track-menu-above" : ""}`} onToggle={(event) => setOpen(event.currentTarget.open)} onKeyDown={(event) => {
      if (event.key === "Escape" && event.currentTarget.open) {
        event.stopPropagation();
        event.currentTarget.open = false;
        event.currentTarget.querySelector("summary")?.focus();
      }
    }}>
      <summary title={label} aria-label={label}>⋯</summary>
      <div ref={body} className="track-menu-body" popover="manual" onClick={(event) => {
        if (event.target instanceof Element && event.target.closest("button") && !event.target.closest("form")) {
          event.currentTarget.closest("details")?.removeAttribute("open");
          details.current?.querySelector("summary")?.focus({ preventScroll: true });
        }
      }}>{open && children}</div>
    </details>
  );
}

export function TrackMenuItems({ play, queue, wave, like, dislike, liked, disliked, disabled = false, playDisabled = disabled, track, children }: {
  play?: () => void;
  queue?: () => void;
  wave?: () => void;
  like?: () => void;
  dislike?: () => void;
  liked?: boolean;
  disliked?: boolean;
  disabled?: boolean;
  playDisabled?: boolean;
  track?: Pick<MediaTrack, "source" | "id">;
  children?: ReactNode;
}) {
  const { t } = useI18n();
  const actions = [
    { run: play, label: t("collection.play"), disabled: playDisabled },
    { run: queue, label: t("collection.queue"), disabled: playDisabled },
    { run: wave, label: t("collection.waveTrack"), disabled },
    { run: like, label: t(liked ? "collection.unlike" : "collection.like"), disabled },
    { run: dislike, label: t(disliked ? "player.undoDislike" : "player.dislikeTrack"), disabled },
  ];
  return <>
    {actions.map(({ run, label, disabled: actionDisabled }) => run ? (
      <button key={label} type="button" className="track-menu-item" onClick={run} disabled={actionDisabled}>{label}</button>
    ) : null)}
    {track ? <TrackShareItems track={track} disabled={disabled} /> : null}
    {children}
  </>;
}

function TrackShareItems({ track, disabled }: { track: Pick<MediaTrack, "source" | "id">; disabled: boolean }) {
  const { t } = useI18n();
  const { notify } = useHub();
  const source = track.source ?? "yandex";
  const copy = async () => {
    try {
      const url = source === "yandex" ? `https://music.yandex.ru/track/${encodeURIComponent(track.id)}`
        : await hub.externalTrackLink({ id: track.id, source }, false);
      await navigator.clipboard.writeText(url);
      notify(t("collection.linkCopied"));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    }
  };
  const save = async () => {
    try {
      if (await hub.exportLocalTrack(track.id)) notify(t("collection.trackExported"));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    }
  };
  if (source === "local") return <button type="button" className="track-menu-item" disabled={disabled} onClick={() => void save()}>{t("collection.exportTrack")}</button>;
  if (!["yandex", "hitmoz", "drivemusic"].includes(source)) return null;
  return <button type="button" className="track-menu-item" disabled={disabled} onClick={() => void copy()}>{t("collection.copyLink")}</button>;
}

export function TrackDislike({ disliked = false, onClick }: { disliked?: boolean; onClick: () => void }) {
  const { t } = useI18n();
  const label = t(disliked ? "player.undoDislike" : "player.dislikeTrack");
  return <button type="button" className={`track-like${disliked ? " active" : ""}`} onClick={onClick}
    title={label} aria-label={label} aria-pressed={disliked}><Icon name={disliked ? "undo" : "dislike"} /></button>;
}

/**
 * The one set of track actions: duration, like and the `⋯` menu.
 *
 * Collection rows and declarative module rows use this component, so the
 * order, the sizes and the states cannot drift apart between screens.
 */
export function TrackActions({
  duration,
  onPlay,
  playDisabled = false,
  liked = false,
  likeTitle,
  onLike,
  onDislike,
  disliked,
  likeDisabled = false,
  menuTitle,
  menu,
}: TrackActionsProps) {
  const { t } = useI18n();
  const likeLabel = likeTitle ?? (liked ? t("collection.unlike") : t("collection.like"));

  return (
    <div className="track-actions">
      {onPlay ? (
        <button
          type="button"
          className="track-duration"
          onClick={onPlay}
          disabled={playDisabled}
          title={t("collection.play")}
          aria-label={t("collection.play")}
        >
          {duration}
        </button>
      ) : (
        <span className="track-duration">{duration}</span>
      )}

      {onLike ? (
        <button
          type="button"
          className={`track-like${liked ? " active" : ""}`}
          onClick={onLike}
          disabled={likeDisabled}
          title={likeLabel}
          aria-label={likeLabel}
          aria-pressed={liked}
        >
          <Icon name="like" />
        </button>
      ) : null}

      {onDislike ? <TrackDislike disliked={disliked} onClick={onDislike} /> : null}
      {menu ? <TrackMenu label={menuTitle ?? t("collection.actions")}>{menu}</TrackMenu> : null}
    </div>
  );
}

export interface TrackRowProps {
  track: CollectionTrack;
  allowAlternateAudio?: boolean;
  active?: boolean;
  busy?: boolean;
  index?: number;
  total?: number;
  playlists?: Array<{ id: string; name: string }>;
  onPlay: (track: CollectionTrack) => void;
  onQueue: (track: CollectionTrack) => void;
  onLike: (track: CollectionTrack) => void;
  /** Starts a wave from a supported streaming catalogue. */
  onWave?: (track: CollectionTrack) => void;
  onDetails?: (track: CollectionTrack) => void;
  onAddToPlaylist?: (playlistId: string, track: CollectionTrack) => void;
  onCreatePlaylist?: (name: string, track: CollectionTrack) => void;
  onEditLocal?: (track: CollectionTrack, trigger: HTMLElement | null) => void;
  onRelinkLocal?: (track: CollectionTrack) => void;
  onRemoveLocal?: (track: CollectionTrack) => void;
  onMoveUp?: (index: number) => void;
  onMoveDown?: (index: number) => void;
  onRemoveFromPlaylist?: (index: number) => void;
  /** Additional menu items supplied by the surrounding list. */
  extras?: ReactNode;
}

/**
 * The one row of every shell track list: collection, likes, playlists and the
 * local library. The module-rendered lists stay declarative and Yandex-only,
 * so they never need a source mark.
 */
export function TrackRow({
  track,
  allowAlternateAudio = false,
  active = false,
  busy = false,
  index,
  total,
  playlists = [],
  onPlay,
  onQueue,
  onLike,
  onWave,
  onDetails,
  onAddToPlaylist,
  onCreatePlaylist,
  onEditLocal,
  onRelinkLocal,
  onRemoveLocal,
  onMoveUp,
  onMoveDown,
  onRemoveFromPlaylist,
  extras,
}: TrackRowProps) {
  const { t } = useI18n();
  const [newPlaylist, setNewPlaylist] = useState("");
  const unavailable = !track.available && !(allowAlternateAudio && track.source !== "local");
  const subtitle = [track.artists.join(", "), track.album, track.version]
    .filter((value): value is string => Boolean(value))
    .join(" · ");

  const closeMenu = (event: MouseEvent<HTMLButtonElement>) => {
    event.currentTarget.closest("details")?.removeAttribute("open");
  };

  const run = (action: () => void) => (event: MouseEvent<HTMLButtonElement>) => {
    closeMenu(event);
    action();
  };

  return (
    <div
      className={`track-row${active ? " track-row-active" : ""}${
        unavailable ? " track-row-unavailable" : ""
      }`}
    >
      <button
        type="button"
        className="track-main"
        onClick={() => onPlay(track)}
        disabled={busy || unavailable}
        title={unavailable ? t("collection.unavailable") : t("collection.play")}
      >
        <span className="track-cover" aria-hidden="true">
          <span>[~]</span>
          {track.coverUrl ? (
            <img
              src={track.coverUrl}
              alt=""
              loading="lazy"
              draggable={false}
              onError={(event) => event.currentTarget.remove()}
            />
          ) : null}
        </span>

        <span className="track-meta">
          <span className="track-title-line">
            {typeof index === "number" ? <span className="track-index">{index + 1}.</span> : null}
            <span className="track-title" title={track.title}>
              {track.title}
            </span>
            <SourceMark source={track.source} focusable={false} />
            {unavailable ? (
              <span className="badge badge-warn track-flag">{t("collection.unavailable")}</span>
            ) : null}
          </span>
          <span className="track-sub" title={subtitle}>
            {subtitle || t("player.unknownArtist")}
          </span>
        </span>
      </button>

      <TrackActions
        duration={formatTrackDuration(track.durationMs)}
        onPlay={() => onPlay(track)}
        playDisabled={busy || unavailable}
        liked={track.liked}
        onLike={() => onLike(track)}
        likeDisabled={busy}
        menu={
           <TrackMenuItems track={track} play={() => onPlay(track)} queue={() => onQueue(track)}
            wave={onWave && canStartTrackWave(track) ? () => onWave(track) : undefined}
            like={() => onLike(track)} liked={track.liked} disabled={busy} playDisabled={busy || unavailable}>
          {onDetails ? (
            <button
              type="button"
              className="track-menu-item"
              onClick={run(() => onDetails(track))}
              disabled={busy}
            >
              {t("collection.details")}
            </button>
          ) : null}

          {onAddToPlaylist ? (
            playlists.length > 0 ? (
              <div className="track-menu-group">
                <span className="track-menu-label">{t("collection.playlistAdd")}</span>
                {playlists.map((playlist) => (
                  <button
                    type="button"
                    className="track-menu-item"
                    key={playlist.id}
                    onClick={run(() => onAddToPlaylist(playlist.id, track))}
                    disabled={busy}
                  >
                    + {playlist.name}
                  </button>
                ))}
              </div>
            ) : onCreatePlaylist ? (
              <div className="track-menu-group">
                <span className="track-menu-label">{t("collection.playlistAdd")}</span>
                <form
                  className="track-menu-create"
                  onSubmit={(event) => {
                    event.preventDefault();
                    const name = newPlaylist.trim();
                    if (!name || busy) return;
                    event.currentTarget.closest("details")?.removeAttribute("open");
                    setNewPlaylist("");
                    onCreatePlaylist(name, track);
                  }}
                >
                  <input
                    className="input"
                    value={newPlaylist}
                    placeholder={t("collection.playlistName")}
                    aria-label={t("collection.playlistName")}
                    onChange={(event) => setNewPlaylist(event.target.value)}
                    disabled={busy}
                  />
                  <button
                    type="submit"
                    className="btn btn-sm"
                    disabled={busy || !newPlaylist.trim()}
                  >
                    {t("collection.playlistCreateAdd")}
                  </button>
                </form>
              </div>
            ) : (
              <span className="track-menu-note">{t("collection.playlistNone")}</span>
            )
          ) : null}

          {onEditLocal ? (
            <button
              type="button"
              className="track-menu-item"
              onClick={(event) => {
                closeMenu(event);
                onEditLocal(
                  track,
                  event.currentTarget
                    .closest<HTMLElement>("details.track-menu")
                    ?.querySelector<HTMLElement>("summary") ?? null,
                );
              }}
              disabled={busy}
            >
              {t("collection.editMetadata")}
            </button>
          ) : null}
          {onRelinkLocal && unavailable ? (
            <button
              type="button"
              className="track-menu-item"
              onClick={run(() => onRelinkLocal(track))}
              disabled={busy}
            >
              {t("local.relink")}
            </button>
          ) : null}
          {onRemoveLocal ? (
            <button
              type="button"
              className="track-menu-item track-menu-danger"
              onClick={run(() => onRemoveLocal(track))}
              disabled={busy}
              title={t("collection.removeLocalHint")}
            >
              {t("collection.removeLocal")}
            </button>
          ) : null}

          {typeof index === "number" && onMoveUp ? (
            <button
              type="button"
              className="track-menu-item"
              onClick={run(() => onMoveUp(index))}
              disabled={busy || index <= 0}
            >
              {t("collection.playlistMoveUp")}
            </button>
          ) : null}
          {typeof index === "number" && onMoveDown ? (
            <button
              type="button"
              className="track-menu-item"
              onClick={run(() => onMoveDown(index))}
              disabled={busy || (typeof total === "number" && index >= total - 1)}
            >
              {t("collection.playlistMoveDown")}
            </button>
          ) : null}
          {typeof index === "number" && onRemoveFromPlaylist ? (
            <button
              type="button"
              className="track-menu-item track-menu-danger"
              onClick={run(() => onRemoveFromPlaylist(index))}
              disabled={busy}
            >
              {t("collection.playlistRemove")}
            </button>
          ) : null}
          {extras}
          </TrackMenuItems>
        }
      />
    </div>
  );
}
