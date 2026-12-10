import { useState, type MouseEvent, type ReactNode } from "react";

import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import type { CollectionTrack } from "../lib/types";
import { Icon } from "./Icon";

/** Dictionary key of a source display name; unknown sources keep their id. */
export function sourceKey(source: string): StringKey | null {
  if (source === "yandex") return "collection.source.yandex";
  if (source === "local") return "collection.source.local";
  if (source === "external") return "collection.source.external";
  if (source === "hitmoz") return "collection.source.hitmoz";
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
  likeDisabled?: boolean;
  menuTitle?: string;
  /** Menu items of the `⋯` control. Without items the control is not rendered. */
  menu?: ReactNode;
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
  likeDisabled = false,
  menuTitle,
  menu,
}: TrackActionsProps) {
  const { t } = useI18n();
  const likeLabel = likeTitle ?? (liked ? t("collection.unlike") : t("collection.like"));

  // A click on any button closes the menu, including menu items supplied by a
  // caller that does not know about the details element.
  const closeOnButton = (event: MouseEvent<HTMLDivElement>) => {
    if ((event.target as HTMLElement).closest("button")) {
      event.currentTarget.closest("details")?.removeAttribute("open");
    }
  };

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

      {menu ? (
        <details className="track-menu">
          <summary
            title={menuTitle ?? t("collection.actions")}
            aria-label={menuTitle ?? t("collection.actions")}
          >
            ⋯
          </summary>
          <div className="track-menu-body" onClick={closeOnButton}>
            {menu}
          </div>
        </details>
      ) : null}
    </div>
  );
}

export interface TrackRowProps {
  track: CollectionTrack;
  active?: boolean;
  busy?: boolean;
  index?: number;
  total?: number;
  playlists?: Array<{ id: string; name: string }>;
  onPlay: (track: CollectionTrack) => void;
  onQueue: (track: CollectionTrack) => void;
  onLike: (track: CollectionTrack) => void;
  /** Starts a wave from the track; offered for Yandex Music rows only. */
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
  const unavailable = !track.available;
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
          <>
            <button
              type="button"
              className="track-menu-item"
              onClick={run(() => onPlay(track))}
              disabled={busy || unavailable}
            >
              {t("collection.play")}
            </button>
            <button
              type="button"
              className="track-menu-item"
              onClick={run(() => onQueue(track))}
              disabled={busy || unavailable}
            >
              {t("collection.queue")}
            </button>
            {onWave && track.source === "yandex" ? (
              <button
                type="button"
                className="track-menu-item"
                onClick={run(() => onWave(track))}
                disabled={busy}
              >
                {t("collection.waveTrack")}
              </button>
            ) : null}
            <button
              type="button"
              className="track-menu-item"
              onClick={run(() => onLike(track))}
              disabled={busy}
            >
              {track.liked ? t("collection.unlike") : t("collection.like")}
            </button>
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
          </>
        }
      />
    </div>
  );
}
