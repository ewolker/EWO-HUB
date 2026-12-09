import { useState } from "react";

import { useI18n } from "../i18n";
import type { LocalPlaylist } from "../lib/types";

interface Props {
  playlists: LocalPlaylist[];
  selectedId: string | null;
  busy: boolean;
  onSelect: (id: string | null) => void;
  onCreate: (name: string) => Promise<void>;
  onRename: (id: string, name: string) => Promise<void>;
  onDelete: (id: string) => Promise<void>;
  onPlay: (id: string) => void;
  onQueue: (id: string) => void;
  onRemoveItem: (id: string, index: number) => void;
  onMoveItem: (id: string, from: number, to: number) => void;
}

function formatDuration(ms?: number | null): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms <= 0) return "--:--";
  const total = Math.round(ms / 1000);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

/** Playlists are a separate store: a missing recording never deletes a list. */
export function LocalPlaylists({
  playlists,
  selectedId,
  busy,
  onSelect,
  onCreate,
  onRename,
  onDelete,
  onPlay,
  onQueue,
  onRemoveItem,
  onMoveItem,
}: Props) {
  const { t } = useI18n();
  const [name, setName] = useState("");
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameName, setRenameName] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const create = async () => {
    const value = name.trim();
    if (!value) return;
    await onCreate(value);
    setName("");
  };

  return (
    <section className="local-playlists">
      <div className="local-section-head">
        <span className="panel-title">{t("local.playlists")}</span>
        <span className="panel-note">{playlists.length}</span>
        <form
          className="local-create"
          onSubmit={(event) => {
            event.preventDefault();
            void create();
          }}
        >
          <input
            className="input"
            value={name}
            placeholder={t("local.playlistName")}
            aria-label={t("local.playlistName")}
            onChange={(event) => setName(event.target.value)}
            disabled={busy}
          />
          <button type="submit" className="btn btn-sm" disabled={busy || !name.trim()}>
            {t("local.playlistCreate")}
          </button>
        </form>
      </div>

      {playlists.length === 0 ? (
        <div className="ui-empty">{t("local.playlistEmpty")}</div>
      ) : (
        <div className="local-playlist-list">
          {playlists.map((playlist) => {
            const selected = playlist.id === selectedId;
            const renaming = renamingId === playlist.id;
            const confirming = confirmDeleteId === playlist.id;
            return (
              <div className={`local-playlist${selected ? " local-playlist-selected" : ""}`} key={playlist.id}>
                <div className="local-playlist-head">
                  {renaming ? (
                    <form
                      className="local-create"
                      onSubmit={(event) => {
                        event.preventDefault();
                        const value = renameName.trim();
                        if (!value) return;
                        void onRename(playlist.id, value).then(() => setRenamingId(null));
                      }}
                    >
                      <input
                        className="input"
                        value={renameName}
                        aria-label={t("local.playlistName")}
                        onChange={(event) => setRenameName(event.target.value)}
                        autoFocus
                        disabled={busy}
                      />
                      <button type="submit" className="btn btn-sm btn-accent" disabled={busy}>
                        {t("local.save")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => setRenamingId(null)}
                        disabled={busy}
                      >
                        {t("local.cancel")}
                      </button>
                    </form>
                  ) : (
                    <button
                      type="button"
                      className="local-playlist-name"
                      onClick={() => onSelect(selected ? null : playlist.id)}
                      title={t("local.playlistTarget")}
                    >
                      {playlist.name}
                      <span className="faint mono-sm">
                        {t("local.playlistItems", { count: playlist.items.length })}
                      </span>
                    </button>
                  )}
                  <div className="local-actions">
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => onPlay(playlist.id)}
                      disabled={busy || playlist.playable === 0}
                    >
                      {t("local.playlistPlay")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => onQueue(playlist.id)}
                      disabled={busy || playlist.playable === 0}
                    >
                      {t("local.playlistQueue")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => {
                        setRenamingId(playlist.id);
                        setRenameName(playlist.name);
                        setConfirmDeleteId(null);
                      }}
                      disabled={busy}
                    >
                      {t("local.playlistRename")}
                    </button>
                    {confirming ? (
                      <>
                        <button
                          type="button"
                          className="btn btn-sm btn-danger"
                          onClick={() => {
                            setConfirmDeleteId(null);
                            void onDelete(playlist.id);
                          }}
                          disabled={busy}
                        >
                          {t("local.playlistDeleteConfirm")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => setConfirmDeleteId(null)}
                          disabled={busy}
                        >
                          {t("local.cancel")}
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        className="btn btn-sm btn-danger"
                        onClick={() => setConfirmDeleteId(playlist.id)}
                        disabled={busy}
                        title={t("local.playlistDelete")}
                      >
                        {t("local.playlistDelete")}
                      </button>
                    )}
                  </div>
                </div>

                {selected ? (
                  playlist.items.length === 0 ? (
                    <div className="ui-empty local-playlist-empty">{t("local.playlistEmpty")}</div>
                  ) : (
                    <div className="local-playlist-items">
                      {playlist.items.map((item, index) => (
                        <div className="local-playlist-item" key={`${item.trackId}-${index}`}>
                          <span className="local-playlist-index">{String(index + 1).padStart(2, "0")}</span>
                          <div className="local-meta">
                            <span className="local-title">{item.title}</span>
                            <span className="local-sub">
                              {item.artist || t("player.unknownArtist")}
                              {item.album ? ` · ${item.album}` : ""}
                              {!item.available ? ` · ${t("local.playlistUnavailable")}` : ""}
                            </span>
                          </div>
                          <span className="local-time">{formatDuration(item.durationMs)}</span>
                          <div className="local-actions">
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={() => onMoveItem(playlist.id, index, index - 1)}
                              disabled={busy || index === 0}
                              title={t("local.playlistMoveUp")}
                            >
                              {t("local.playlistMoveUp")}
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={() => onMoveItem(playlist.id, index, index + 1)}
                              disabled={busy || index === playlist.items.length - 1}
                              title={t("local.playlistMoveDown")}
                            >
                              {t("local.playlistMoveDown")}
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm btn-danger"
                              onClick={() => onRemoveItem(playlist.id, index)}
                              disabled={busy}
                              title={t("local.playlistRemove")}
                            >
                              {t("local.playlistRemove")}
                            </button>
                          </div>
                        </div>
                      ))}
                    </div>
                  )
                ) : null}
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
