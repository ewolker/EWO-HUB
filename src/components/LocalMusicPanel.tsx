import { useCallback, useEffect, useRef, useState } from "react";

import { useI18n } from "../i18n";
import { hub, onLocalScanProgress } from "../lib/ipc";
import type {
  LocalImportReport,
  LocalPlaylist,
  LocalQuery,
  LocalQueryResult,
  LocalRelinkPreview,
  LocalRoot,
  LocalScanProgress,
  LocalScanReport,
  LocalTrack,
} from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";
import { Icon } from "./Icon";
import {
  draftFor,
  LocalMetadataForm,
  metadataFromDraft,
  type MetadataDraft,
} from "./LocalMetadataForm";
import { LocalPlaylists } from "./LocalPlaylists";

const DEFAULT_QUERY: LocalQuery = {
  text: "",
  availability: "all",
  artist: null,
  album: null,
  genre: null,
  sort: "title",
  direction: "asc",
};

function emptyResult(): LocalQueryResult {
  return {
    tracks: [],
    facets: { artists: [], albums: [], genres: [] },
    total: 0,
    available: 0,
    unavailable: 0,
  };
}

function formatDuration(ms?: number | null): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms <= 0) return "--:--";
  const total = Math.round(ms / 1000);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  const pad = (value: number) => String(value).padStart(2, "0");
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${minutes}:${pad(seconds)}`;
}

function reportIsVisible(report: LocalImportReport): boolean {
  return report.imported > 0 || report.duplicates > 0 || report.failed.length > 0;
}

/**
 * Shell panel of the local file source.
 *
 * It is rendered next to the music module but is not part of it: the module
 * stays in its sandbox and never receives a file path. The native pickers, the
 * library, the scan folders, the metadata overrides and the playlists are host
 * features.
 */
export function LocalMusicPanel() {
  const { t } = useI18n();
  const { media, notify } = useHub();
  const [result, setResult] = useState<LocalQueryResult>(emptyResult);
  const [query, setQuery] = useState<LocalQuery>(DEFAULT_QUERY);
  const [roots, setRoots] = useState<LocalRoot[]>([]);
  const [foldersOpen, setFoldersOpen] = useState(true);
  const [playlists, setPlaylists] = useState<LocalPlaylist[]>([]);
  const [selectedPlaylistId, setSelectedPlaylistId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const [importReport, setImportReport] = useState<LocalImportReport | null>(null);
  const [scanReport, setScanReport] = useState<LocalScanReport | null>(null);
  const [progress, setProgress] = useState<LocalScanProgress | null>(null);
  const [scanning, setScanning] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState<MetadataDraft>({
    title: "",
    artist: "",
    album: "",
    albumArtist: "",
    trackNumber: "",
    year: "",
    genre: "",
  });
  const [relink, setRelink] = useState<LocalRelinkPreview | null>(null);
  const initialized = useRef(false);
  const querySeq = useRef(0);

  const rememberPlaylists = useCallback((next: LocalPlaylist[], preferred?: string) => {
    setPlaylists(next);
    setSelectedPlaylistId((current) => {
      if (preferred && next.some((playlist) => playlist.id === preferred)) return preferred;
      if (current && next.some((playlist) => playlist.id === current)) return current;
      return next[0]?.id ?? null;
    });
  }, []);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        await hub.localTracks();
        const [next, nextRoots, nextPlaylists] = await Promise.all([
          hub.queryLocalTracks(DEFAULT_QUERY),
          hub.localRoots(),
          hub.localPlaylists(),
        ]);
        if (cancelled) return;
        querySeq.current += 1;
        setResult(next);
        setRoots(nextRoots);
        rememberPlaylists(nextPlaylists);
      } catch (err) {
        if (!cancelled) notify(errorMessage(err));
      } finally {
        if (!cancelled) {
          setLoading(false);
          initialized.current = true;
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [notify, rememberPlaylists]);

  useEffect(() => {
    if (!initialized.current) return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      const seq = ++querySeq.current;
      void hub
        .queryLocalTracks(query)
        .then((next) => {
          if (!cancelled && seq === querySeq.current) setResult(next);
        })
        .catch((err) => {
          if (!cancelled) notify(errorMessage(err));
        });
    }, 140);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [query, notify]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let cancelled = false;
    void onLocalScanProgress((next) => {
      if (cancelled) return;
      setProgress(next);
      if (next.phase === "done") setScanning(false);
    }).then((unlisten) => {
      if (cancelled) unlisten();
      else stop = unlisten;
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  }, []);

  const run = useCallback(
    async (key: string, action: () => Promise<void>) => {
      setBusy(key);
      try {
        await action();
      } catch (err) {
        notify(errorMessage(err));
      } finally {
        setBusy(null);
      }
    },
    [notify],
  );

  const reload = useCallback(
    async (nextQuery: LocalQuery = query) => {
      const seq = ++querySeq.current;
      const [next, nextRoots, nextPlaylists] = await Promise.all([
        hub.queryLocalTracks(nextQuery),
        hub.localRoots(),
        hub.localPlaylists(),
      ]);
      if (seq === querySeq.current) setResult(next);
      setRoots(nextRoots);
      rememberPlaylists(nextPlaylists);
    },
    [query, rememberPlaylists],
  );

  const addTracks = useCallback(() => {
    void run("import", async () => {
      const imported = await hub.importLocalTracks();
      if (!imported.report.canceled && reportIsVisible(imported.report)) {
        setImportReport(imported.report);
      }
      await reload();
    });
  }, [reload, run]);

  const addFolder = useCallback(() => {
    void run("folder-add", async () => {
      const added = await hub.addLocalRoot();
      setRoots(added.roots);
    });
  }, [run]);

  const removeFolder = useCallback(
    (root: LocalRoot) => {
      void run(`folder-remove:${root.id}`, async () => {
        setRoots(await hub.removeLocalRoot(root.id));
      });
    },
    [run],
  );

  const scan = useCallback(() => {
    setScanning(true);
    setScanReport(null);
    setProgress(null);
    void run("scan", async () => {
      try {
        const scanned = await hub.scanLocalMusic([]);
        setScanReport(scanned.report);
        await reload();
      } finally {
        setScanning(false);
        setProgress(null);
      }
    });
  }, [reload, run]);

  const cancelScan = useCallback(() => {
    void hub.cancelLocalScan().catch((err) => notify(errorMessage(err)));
  }, [notify]);

  const play = useCallback(
    (track: LocalTrack) => {
      void run(`play:${track.id}`, async () => {
        await hub.playLocalTrack(track.id);
      });
    },
    [run],
  );

  const queue = useCallback(
    (track: LocalTrack) => {
      void run(`queue:${track.id}`, async () => {
        await hub.queueLocalTrack(track.id);
      });
    },
    [run],
  );

  const remove = useCallback(
    (track: LocalTrack) => {
      void run(`remove:${track.id}`, async () => {
        if (editingId === track.id) setEditingId(null);
        await hub.removeLocalTrack(track.id);
        await reload();
      });
    },
    [editingId, reload, run],
  );

  const startEdit = useCallback((track: LocalTrack) => {
    setEditingId(track.id);
    setDraft(draftFor(track));
  }, []);

  const saveMetadata = useCallback(() => {
    if (!editingId) return;
    const id = editingId;
    void run("metadata-save", async () => {
      await hub.updateLocalMetadata(id, metadataFromDraft(draft));
      setEditingId(null);
      await reload();
    });
  }, [draft, editingId, reload, run]);

  const resetMetadata = useCallback(() => {
    if (!editingId) return;
    const id = editingId;
    void run("metadata-reset", async () => {
      await hub.resetLocalMetadata(id);
      setEditingId(null);
      await reload();
    });
  }, [editingId, reload, run]);

  const addToPlaylist = useCallback(
    (track: LocalTrack) => {
      if (!selectedPlaylistId) return;
      void run(`playlist-add:${track.id}`, async () => {
        rememberPlaylists(await hub.addLocalPlaylistTrack(selectedPlaylistId, track.id));
      });
    },
    [rememberPlaylists, run, selectedPlaylistId],
  );

  const createPlaylist = useCallback(
    async (name: string) => {
      await run("playlist-create", async () => {
        const next = await hub.createLocalPlaylist(name);
        rememberPlaylists(next, next[next.length - 1]?.id);
      });
    },
    [rememberPlaylists, run],
  );

  const renamePlaylist = useCallback(
    async (id: string, name: string) => {
      await run("playlist-rename", async () => {
        rememberPlaylists(await hub.renameLocalPlaylist(id, name));
      });
    },
    [rememberPlaylists, run],
  );

  const deletePlaylist = useCallback(
    async (id: string) => {
      await run("playlist-delete", async () => {
        const next = await hub.deleteLocalPlaylist(id);
        if (selectedPlaylistId === id) setSelectedPlaylistId(null);
        rememberPlaylists(next);
      });
    },
    [rememberPlaylists, run, selectedPlaylistId],
  );

  const removePlaylistItem = useCallback(
    (playlistId: string, index: number) => {
      void run("playlist-item-remove", async () => {
        rememberPlaylists(await hub.removeLocalPlaylistTrack(playlistId, index));
      });
    },
    [rememberPlaylists, run],
  );

  const movePlaylistItem = useCallback(
    (playlistId: string, from: number, to: number) => {
      void run("playlist-item-move", async () => {
        rememberPlaylists(await hub.moveLocalPlaylistTrack(playlistId, from, to));
      });
    },
    [rememberPlaylists, run],
  );

  const playPlaylist = useCallback(
    (id: string) => {
      void run(`playlist-play:${id}`, async () => {
        await hub.playLocalPlaylist(id);
      });
    },
    [run],
  );

  const queuePlaylist = useCallback(
    (id: string) => {
      void run(`playlist-queue:${id}`, async () => {
        await hub.queueLocalPlaylist(id);
      });
    },
    [run],
  );

  const findReplacement = useCallback(
    (track: LocalTrack) => {
      void run(`relink:${track.id}`, async () => {
        const preview = await hub.chooseLocalReplacement(track.id);
        if (preview) setRelink(preview);
      });
    },
    [run],
  );

  const applyRelink = useCallback(() => {
    if (!relink) return;
    const preview = relink;
    void run("relink-apply", async () => {
      const applied = await hub.confirmLocalRelink(
        preview.trackId,
        preview.requiresConfirmation,
      );
      setPlaylists(applied.playlists);
      setRelink(null);
      await reload();
    });
  }, [reload, relink, run]);

  const cancelRelink = useCallback(() => {
    void hub.cancelLocalRelink().catch((err) => notify(errorMessage(err)));
    setRelink(null);
  }, [notify]);

  const playingId =
    media?.track?.source === "local" && media.playing ? media.track.id : null;
  const scanningPhase = progress
    ? progress.phase === "walking"
      ? t("local.scanWalking", { scanned: progress.scanned })
      : t("local.scanImporting", { scanned: progress.scanned, total: progress.total })
    : t("local.scanning");

  const fieldLabel = (field: string): string => {
    switch (field) {
      case "artist":
        return t("local.fieldArtist");
      case "album":
        return t("local.fieldAlbum");
      case "albumArtist":
        return t("local.fieldAlbumArtist");
      case "duration":
        return t("local.fieldDuration");
      default:
        return t("local.fieldTitle");
    }
  };

  return (
    <section className="panel local-panel">
      <header className="panel-head">
        <span className="panel-title">{t("local.title")}</span>
        <span className="panel-note">{t("local.count", { count: result.total })}</span>
        <button
          type="button"
          className="btn btn-sm btn-accent"
          onClick={addTracks}
          disabled={busy !== null || scanning}
        >
          {busy === "import" ? t("local.adding") : t("local.add")}
        </button>
        <button
          type="button"
          className="btn btn-sm"
          onClick={addFolder}
          disabled={busy !== null || scanning}
        >
          {t("local.addFolder")}
        </button>
        <button
          type="button"
          className="btn btn-sm"
          onClick={scan}
          disabled={busy !== null || scanning || roots.length === 0}
        >
          {scanning ? t("local.scanning") : t("local.scan")}
        </button>
      </header>

      <div className="panel-body">
        <details
          className="local-roots"
          open={foldersOpen}
          onToggle={(event) => setFoldersOpen(event.currentTarget.open)}
        >
          <summary>
            <span>{t("local.folders")}</span>
            <span className="faint mono-sm">
              {t("local.folderCount", { count: roots.length })}
            </span>
          </summary>
          {roots.length === 0 ? (
            <div className="ui-empty local-folder-empty">{t("local.folderEmpty")}</div>
          ) : (
            <div className="local-root-list">
              {roots.map((root) => (
                <div className="local-root-row" key={root.id}>
                  <span className="local-root-path mono-sm" title={root.path}>
                    {root.path}
                  </span>
                  <button
                    type="button"
                    className="btn btn-sm btn-danger"
                    onClick={() => removeFolder(root)}
                    disabled={busy !== null || scanning}
                    title={t("local.removeFolder")}
                  >
                    {t("local.removeFolder")}
                  </button>
                </div>
              ))}
            </div>
          )}
        </details>

        {scanning ? (
          <div className="local-progress">
            <span className="tone-accent">{t("local.scanning")}</span>
            <span className="faint mono-sm">{scanningPhase}</span>
            {progress ? (
              <span className="faint mono-sm">
                {t("local.scanFound", { count: progress.total || progress.scanned })} ·{" "}
                {t("local.scanErrors", { count: progress.errors })}
              </span>
            ) : null}
            <button type="button" className="btn btn-sm btn-danger" onClick={cancelScan}>
              {t("local.cancelScan")}
            </button>
          </div>
        ) : null}

        {scanReport ? (
          <div className="local-report local-scan-report">
            <div className="local-scan-summary">
              <span className={scanReport.canceled || !scanReport.complete ? "tone-warn" : "tone-ok"}>
                {scanReport.canceled
                  ? t("local.scanCanceled")
                  : scanReport.complete
                    ? t("local.scanDone")
                    : t("local.scanIncomplete")}
              </span>
              <span className="faint">
                {t("local.scanFound", { count: scanReport.found })}
              </span>
              <span className="faint">
                {t("local.scanImported", { count: scanReport.imported })}
              </span>
              <span className="faint">
                {t("local.scanDuplicates", { count: scanReport.duplicates })}
              </span>
              <span className="faint">
                {t("local.scanUnsupported", { count: scanReport.unsupported })}
              </span>
              <span className={scanReport.errors > 0 ? "tone-warn" : "faint"}>
                {t("local.scanErrors", { count: scanReport.errors })}
              </span>
            </div>
            {scanReport.failures.map((failure) => (
              <div className="local-failure mono-sm faint" key={`${failure.name}-${failure.message}`}>
                {t("local.failure", { name: failure.name, message: failure.message })}
              </div>
            ))}
          </div>
        ) : null}

        {importReport ? (
          <div className="local-report">
            {importReport.imported > 0 ? (
              <span className="tone-ok">{t("local.imported", { count: importReport.imported })}</span>
            ) : null}
            {importReport.duplicates > 0 ? (
              <span className="faint">
                {t("local.duplicates", { count: importReport.duplicates })}
              </span>
            ) : null}
            {importReport.failed.length > 0 ? (
              <span className="tone-warn">{t("local.failed", { count: importReport.failed.length })}</span>
            ) : null}
            {importReport.failed.map((failure) => (
              <div className="local-failure mono-sm faint" key={`${failure.name}-${failure.message}`}>
                {t("local.failure", { name: failure.name, message: failure.message })}
              </div>
            ))}
          </div>
        ) : null}

        {relink ? (
          <div className="local-relink">
            <div className="local-relink-head">
              <span className="tone-accent">{t("local.relinkTitle")}</span>
              <span className="faint mono-sm">{t("local.relinkFile", { name: relink.fileName })}</span>
            </div>
            {relink.differences.length === 0 ? (
              <span className="faint mono-sm">{t("local.relinkNoChanges")}</span>
            ) : (
              <>
                <span className={relink.requiresConfirmation ? "tone-warn mono-sm" : "faint mono-sm"}>
                  {t("local.relinkMismatch")}
                </span>
                <div className="local-relink-diff">
                  {relink.differences.map((difference) => (
                    <div className="local-relink-row" key={difference.field}>
                      <span className="faint">{fieldLabel(difference.field)}</span>
                      <span>{difference.before || t("local.notSet")}</span>
                      <span className="faint">→</span>
                      <span>{difference.after || t("local.notSet")}</span>
                    </div>
                  ))}
                </div>
              </>
            )}
            <div className="local-editor-actions">
              <span className="faint mono-sm">{t("local.overridesHint")}</span>
              <button type="button" className="btn btn-sm" onClick={cancelRelink} disabled={busy !== null}>
                {t("local.cancel")}
              </button>
              <button
                type="button"
                className="btn btn-sm btn-accent"
                onClick={applyRelink}
                disabled={busy !== null}
              >
                {relink.requiresConfirmation ? t("local.relinkConfirm") : t("local.relinkApply")}
              </button>
            </div>
          </div>
        ) : null}

        <div className="local-tools">
          <input
            className="input local-search"
            value={query.text}
            placeholder={t("local.search")}
            aria-label={t("local.search")}
            onChange={(event) => setQuery((current) => ({ ...current, text: event.target.value }))}
          />
          <select
            className="select"
            value={query.availability}
            aria-label={t("local.filterAll")}
            onChange={(event) =>
              setQuery((current) => ({
                ...current,
                availability: event.target.value as LocalQuery["availability"],
              }))
            }
          >
            <option value="all">{t("local.filterAll")}</option>
            <option value="available">{t("local.filterAvailable")}</option>
            <option value="unavailable">{t("local.filterUnavailable")}</option>
          </select>
          <select
            className="select"
            value={query.sort}
            aria-label={t("local.sortLabel")}
            onChange={(event) =>
              setQuery((current) => ({
                ...current,
                sort: event.target.value as LocalQuery["sort"],
              }))
            }
          >
            <option value="title">{t("local.sortTitle")}</option>
            <option value="artist">{t("local.sortArtist")}</option>
            <option value="album">{t("local.sortAlbum")}</option>
            <option value="duration">{t("local.sortDuration")}</option>
            <option value="added">{t("local.sortAdded")}</option>
          </select>
          <select
            className="select"
            value={query.direction}
            aria-label={t("local.sortLabel")}
            onChange={(event) =>
              setQuery((current) => ({
                ...current,
                direction: event.target.value as LocalQuery["direction"],
              }))
            }
          >
            <option value="asc">{t("local.sortAsc")}</option>
            <option value="desc">{t("local.sortDesc")}</option>
          </select>
        </div>

        <div className="local-filters">
          <select
            className="select"
            value={query.artist ?? ""}
            aria-label={t("local.filterArtist")}
            onChange={(event) =>
              setQuery((current) => ({ ...current, artist: event.target.value || null }))
            }
          >
            <option value="">{t("local.filterArtist")}: {t("local.filterAny")}</option>
            {result.facets.artists.map((artist) => (
              <option value={artist} key={artist}>
                {artist}
              </option>
            ))}
          </select>
          <select
            className="select"
            value={query.album ?? ""}
            aria-label={t("local.filterAlbum")}
            onChange={(event) =>
              setQuery((current) => ({ ...current, album: event.target.value || null }))
            }
          >
            <option value="">{t("local.filterAlbum")}: {t("local.filterAny")}</option>
            {result.facets.albums.map((album) => (
              <option value={album} key={album}>
                {album}
              </option>
            ))}
          </select>
          <select
            className="select"
            value={query.genre ?? ""}
            aria-label={t("local.filterGenre")}
            onChange={(event) =>
              setQuery((current) => ({ ...current, genre: event.target.value || null }))
            }
          >
            <option value="">{t("local.filterGenre")}: {t("local.filterAny")}</option>
            {result.facets.genres.map((genre) => (
              <option value={genre} key={genre}>
                {genre}
              </option>
            ))}
          </select>
          {playlists.length > 0 ? (
            <select
              className="select"
              value={selectedPlaylistId ?? ""}
              aria-label={t("local.playlistTarget")}
              onChange={(event) => setSelectedPlaylistId(event.target.value || null)}
            >
              <option value="">{t("local.playlistNone")}</option>
              {playlists.map((playlist) => (
                <option value={playlist.id} key={playlist.id}>
                  {t("local.playlistTarget")}: {playlist.name}
                </option>
              ))}
            </select>
          ) : null}
        </div>

        <div className="local-counts mono-sm faint">
          <span>{t("local.total", { count: result.total })}</span>
          <span>{t("local.availableCount", { count: result.available })}</span>
          <span>{t("local.unavailableCount", { count: result.unavailable })}</span>
        </div>

        {loading ? (
          <div className="ui-empty">{t("local.loading")}</div>
        ) : result.total === 0 ? (
          <div className="ui-empty">{t("local.empty")}</div>
        ) : result.tracks.length === 0 ? (
          <div className="ui-empty">{t("local.noResults")}</div>
        ) : (
          <div className="local-list">
            {result.tracks.map((track) => {
              const unavailable = !track.available;
              const active = playingId === track.id;
              const details = [
                track.artist || t("player.unknownArtist"),
                track.album,
                track.genre,
                track.year ? String(track.year) : null,
              ]
                .filter(Boolean)
                .join(" · ");
              return (
                <div className="local-entry" key={track.id}>
                  <div
                    className={`local-row${active ? " local-row-active" : ""}${
                      unavailable ? " local-row-unavailable" : ""
                    }`}
                  >
                    <div className="local-cover">
                      <span>[~]</span>
                      {track.coverUrl ? (
                        <img
                          src={track.coverUrl}
                          alt={t("local.coverAlt", { title: track.title })}
                          loading="lazy"
                          draggable={false}
                          onError={(event) => event.currentTarget.remove()}
                        />
                      ) : null}
                    </div>
                    <div className="local-meta">
                      <div className="local-title" title={track.title}>
                        {track.title}
                        {track.overrides ? (
                          <span className="badge badge-accent local-edited">
                            {t("local.overridden")}
                          </span>
                        ) : null}
                      </div>
                      <div className="local-sub" title={details}>
                        {details}
                      </div>
                    </div>
                    {unavailable ? (
                      <span className="local-status badge badge-warn" title={t("local.unavailableHint")}>
                        {t("local.unavailable")}
                      </span>
                    ) : (
                      <span className="local-time">{formatDuration(track.durationMs)}</span>
                    )}
                    <div className="local-actions">
                      <button
                        type="button"
                        className="btn btn-sm btn-icon"
                        onClick={() => play(track)}
                        disabled={unavailable || busy !== null}
                        data-tip={t("local.play")}
                        aria-label={t("local.play")}
                      >
                        <Icon name="play" />
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-icon"
                        onClick={() => queue(track)}
                        disabled={unavailable || busy !== null}
                        data-tip={t("local.queue")}
                        aria-label={t("local.queue")}
                      >
                        <Icon name="queue" />
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => startEdit(track)}
                        disabled={busy !== null}
                        title={t("local.edit")}
                      >
                        {t("local.edit")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => addToPlaylist(track)}
                        disabled={busy !== null || !selectedPlaylistId}
                        title={t("local.playlistTarget")}
                      >
                        {t("local.playlistAdd")}
                      </button>
                      {unavailable ? (
                        <button
                          type="button"
                          className="btn btn-sm btn-accent"
                          onClick={() => findReplacement(track)}
                          disabled={busy !== null}
                        >
                          {busy === `relink:${track.id}` ? t("local.relinkOpening") : t("local.relink")}
                        </button>
                      ) : null}
                      <button
                        type="button"
                        className="btn btn-sm btn-icon btn-danger"
                        onClick={() => remove(track)}
                        disabled={busy !== null}
                        data-tip={t("local.removeHint")}
                        aria-label={t("local.remove")}
                      >
                        <Icon name="close" />
                      </button>
                    </div>
                  </div>
                  {editingId === track.id ? (
                    <LocalMetadataForm
                      track={track}
                      draft={draft}
                      busy={busy !== null}
                      onChange={(patch) => setDraft((current) => ({ ...current, ...patch }))}
                      onSave={saveMetadata}
                      onReset={resetMetadata}
                      onCancel={() => setEditingId(null)}
                    />
                  ) : null}
                </div>
              );
            })}
          </div>
        )}

        <LocalPlaylists
          playlists={playlists}
          selectedId={selectedPlaylistId}
          busy={busy !== null || scanning}
          onSelect={setSelectedPlaylistId}
          onCreate={createPlaylist}
          onRename={renamePlaylist}
          onDelete={deletePlaylist}
          onPlay={playPlaylist}
          onQueue={queuePlaylist}
          onRemoveItem={removePlaylistItem}
          onMoveItem={movePlaylistItem}
        />
      </div>
    </section>
  );
}
