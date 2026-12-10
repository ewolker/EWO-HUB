import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../i18n";
import { hub, onLocalScanProgress } from "../lib/ipc";
import type {
  CollectionPlaylist,
  CollectionSnapshot,
  CollectionTrack,
  LocalImportReport,
  LocalRoot,
  LocalRelinkPreview,
  LocalScanProgress,
  LocalScanReport,
  LocalTrack,
} from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";
import { Icon } from "./Icon";
import { MetadataDialog } from "./MetadataDialog";
import { draftFor, metadataFromDraft, type MetadataDraft } from "./metadata-draft";
import {
  collectionKey,
  formatTrackDuration,
  SourceMark,
  sourceKey,
  TrackRow,
} from "./TrackRow";

type Section = "all" | "liked" | "playlists" | "local";
type Availability = "all" | "available" | "unavailable";

/**
 * Rows rendered at once. A large local library stays one scrollable list, but
 * the first screen does not build thousands of DOM rows at once.
 */
const PAGE = 300;
const LIKED_PAGE = 100;
/** Rows of the catalogue for one query. */
const CATALOG_LIMIT = 30;
/** Rows of one artist: the site answers with a mixed ranking of fifty rows. */
const CATALOG_ARTIST_LIMIT = 50;

interface EditorState {
  track: LocalTrack;
  draft: MetadataDraft;
  initial: MetadataDraft;
}

function matches(track: CollectionTrack, query: string): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return [track.title, track.artists.join(" "), track.album ?? ""]
    .join(" ")
    .toLowerCase()
    .includes(needle);
}

function matchesGenre(track: CollectionTrack, genre: string): boolean {
  if (!genre) return true;
  const needle = genre.toLowerCase();
  return (track.genres ?? []).some((value) => value.trim().toLowerCase() === needle);
}

function appendUnique(
  current: CollectionTrack[],
  incoming: CollectionTrack[],
): CollectionTrack[] {
  const known = new Set(current.map(collectionKey));
  return [...current, ...incoming.filter((track) => !known.has(collectionKey(track)))];
}

function compareTracks(left: CollectionTrack, right: CollectionTrack): number {
  return left.title
    .toLowerCase()
    .localeCompare(right.title.toLowerCase())
    || left.artists.join(", ").localeCompare(right.artists.join(", "));
}

function sameTrack(
  track: Pick<CollectionTrack, "source" | "id">,
  other: Pick<CollectionTrack, "source" | "id">,
): boolean {
  return track.source === other.source && track.id === other.id;
}

/** A module names the section; an unknown value opens the likes first. */
function normalizeSection(value?: string): Section {
  switch (value) {
    case "all":
    case "liked":
    case "playlists":
    case "local":
      return value;
    case "downloads":
      return "local";
    default:
      return "liked";
  }
}

function localFields(view: LocalTrack): Partial<CollectionTrack> {
  return {
    title: view.title,
    artists: view.artist ? [view.artist] : [],
    genres: view.genre ? [view.genre] : [],
    album: view.album ?? null,
    durationMs: view.durationMs ?? null,
    coverUrl: view.coverUrl ?? null,
    available: view.available,
  };
}

function patchLocalMetadata(
  snapshot: CollectionSnapshot,
  view: LocalTrack,
): CollectionSnapshot {
  const key = { source: "local", id: view.id };
  const fields = localFields(view);
  const patch = <T extends CollectionTrack>(track: T): T =>
    sameTrack(track, key) ? { ...track, ...fields } : track;
  return {
    ...snapshot,
    tracks: snapshot.tracks.map(patch),
    liked: snapshot.liked.map(patch),
    local: snapshot.local.map(patch),
    playlists: snapshot.playlists.map((playlist) => ({
      ...playlist,
      items: playlist.items.map(patch),
    })),
  };
}

function patchLike(snapshot: CollectionSnapshot, updated: CollectionTrack): CollectionSnapshot {
  const patch = (track: CollectionTrack) => (sameTrack(track, updated) ? { ...track, liked: updated.liked } : track);
  const liked = updated.liked
    ? [updated, ...snapshot.liked.filter((track) => !sameTrack(track, updated))]
    : snapshot.liked.filter((track) => !sameTrack(track, updated));
  const likedKeys = updated.liked
    ? snapshot.likedKeys.some(
        (key) => key.source === updated.source && key.trackId === updated.id,
      )
      ? snapshot.likedKeys
      : [...snapshot.likedKeys, { source: updated.source, trackId: updated.id }]
    : snapshot.likedKeys.filter(
        (key) => !(key.source === updated.source && key.trackId === updated.id),
      );
  const tracks = snapshot.tracks.some((track) => sameTrack(track, updated))
    ? snapshot.tracks.map(patch)
    : updated.liked
      ? [...snapshot.tracks, updated].sort(compareTracks)
      : snapshot.tracks;
  return {
    ...snapshot,
    tracks,
    liked,
    local: snapshot.local.map(patch),
    likedKeys,
    playlists: snapshot.playlists.map((playlist) => ({
      ...playlist,
      items: playlist.items.map((item) =>
        sameTrack(item, updated) ? { ...item, liked: updated.liked } : item,
      ),
    })),
  };
}

/**
 * Applies the like flag of the shared player to the rows already on screen.
 *
 * Unlike an explicit like, playback is not a request to add or promote a row:
 * the track stays where it is, and a recording that the collection does not
 * contain is not inserted behind the user's back.
 */
function patchPlaybackLike(
  snapshot: CollectionSnapshot,
  updated: CollectionTrack,
): CollectionSnapshot {
  const patch = (track: CollectionTrack) =>
    sameTrack(track, updated) ? { ...track, liked: updated.liked } : track;
  const likedKeys = updated.liked
    ? snapshot.likedKeys.some(
        (key) => key.source === updated.source && key.trackId === updated.id,
      )
      ? snapshot.likedKeys
      : [...snapshot.likedKeys, { source: updated.source, trackId: updated.id }]
    : snapshot.likedKeys.filter(
        (key) => !(key.source === updated.source && key.trackId === updated.id),
      );
  return {
    ...snapshot,
    tracks: snapshot.tracks.map(patch),
    liked: snapshot.liked.map(patch),
    local: snapshot.local.map(patch),
    likedKeys,
    playlists: snapshot.playlists.map((playlist) => ({
      ...playlist,
      items: playlist.items.map((item) =>
        sameTrack(item, updated) ? { ...item, liked: updated.liked } : item,
      ),
    })),
  };
}

/**
 * The unified music collection of the shell.
 *
 * Yandex, local files and future providers share one list, one like control
 * and one playlist store. The component is rendered by the host, so a module
 * never sees a local path, a token or the collection data.
 */
export function MusicCollection({
  initialSection,
  onModuleAction,
}: {
  initialSection?: Section;
  /** Sends an action to the module that asked for the collection. */
  onModuleAction?: (action: string) => void;
}) {
  const { t, locale } = useI18n();
  const { media, notify, collectionSearch, clearCollectionSearch } = useHub();
  const [snapshot, setSnapshot] = useState<CollectionSnapshot | null>(null);
  const [section, setSection] = useState<Section>(normalizeSection(initialSection));
  const [search, setSearch] = useState("");
  const [genreFilter, setGenreFilter] = useState("");
  const [visibleCount, setVisibleCount] = useState(PAGE);
  const [localAvailability, setLocalAvailability] = useState<Availability>("all");
  const [roots, setRoots] = useState<LocalRoot[]>([]);
  const [loading, setLoading] = useState(true);
  const [likedPageLoading, setLikedPageLoading] = useState(false);
  const [likedPageError, setLikedPageError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const [foldersOpen, setFoldersOpen] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [progress, setProgress] = useState<LocalScanProgress | null>(null);
  const [scanReport, setScanReport] = useState<LocalScanReport | null>(null);
  const [importReport, setImportReport] = useState<LocalImportReport | null>(null);

  const [editor, setEditor] = useState<EditorState | null>(null);
  const [editorSaving, setEditorSaving] = useState(false);
  const [editorResetting, setEditorResetting] = useState(false);
  const [editorError, setEditorError] = useState<string | null>(null);
  const [editorSuccess, setEditorSuccess] = useState<"saved" | "reset" | null>(null);
  const editorTrigger = useRef<HTMLElement | null>(null);
  const [relink, setRelink] = useState<LocalRelinkPreview | null>(null);
  const [removeLocalId, setRemoveLocalId] = useState<string | null>(null);
  const [detailsTrack, setDetailsTrack] = useState<CollectionTrack | null>(null);
  const [detailsLocal, setDetailsLocal] = useState<LocalTrack | null>(null);

  const [catalogMode, setCatalogMode] = useState<"title" | "artist">("title");
  const [catalogQuery, setCatalogQuery] = useState("");
  const [catalogTracks, setCatalogTracks] = useState<CollectionTrack[]>([]);
  const [catalogSearched, setCatalogSearched] = useState(false);
  const [selectedPlaylistId, setSelectedPlaylistId] = useState<string | null>(null);
  const [newPlaylistName, setNewPlaylistName] = useState("");
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [deletingId, setDeletingId] = useState<string | null>(null);

  const mounted = useRef(true);
  const likedCursor = useRef<string | null>(null);
  const likedPageTask = useRef<Promise<boolean> | null>(null);
  const likedAllTask = useRef<Promise<void> | null>(null);
  const likedSentinel = useRef<HTMLDivElement | null>(null);
  const likeOverrides = useRef(new Map<string, boolean>());

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [next, nextRoots] = await Promise.all([hub.musicCollection(), hub.localRoots()]);
      if (!mounted.current) return;
      likedCursor.current = next.yandex.nextCursor ?? null;
      likeOverrides.current.clear();
      setLikedPageError(null);
      setSnapshot(next);
      setRoots(nextRoots);
    } catch (err) {
      if (mounted.current) setError(errorMessage(err));
    } finally {
      if (mounted.current) setLoading(false);
    }
  }, []);

  const loadLikedPage = useCallback(async (): Promise<boolean> => {
    if (likedPageTask.current) return likedPageTask.current;
    const cursor = likedCursor.current;
    if (!cursor || !mounted.current) return false;

    setLikedPageLoading(true);
    setLikedPageError(null);
    const task = (async () => {
      try {
        const page = await hub.musicCollectionLikedPage(cursor, LIKED_PAGE);
        if (!mounted.current) return false;
        likedCursor.current = page.nextCursor;
        const incoming = page.items.flatMap((track) => {
          const override = likeOverrides.current.get(collectionKey(track));
          return override === false ? [] : [{ ...track, liked: override ?? true }];
        });
        setSnapshot((current) => {
          if (!current) return current;
          const liked = appendUnique(current.liked, incoming);
          const tracks = appendUnique(current.tracks, incoming).sort(compareTracks);
          return {
            ...current,
            liked,
            tracks,
            yandex: {
              ...current.yandex,
              likedLoaded: current.yandex.likedLoaded + page.items.length,
              likedTotal: page.total || current.yandex.likedTotal,
              nextCursor: page.nextCursor,
            },
          };
        });
        return true;
      } catch (err) {
        if (mounted.current) setLikedPageError(errorMessage(err));
        return false;
      } finally {
        if (mounted.current) setLikedPageLoading(false);
      }
    })();
    likedPageTask.current = task;
    try {
      return await task;
    } finally {
      if (likedPageTask.current === task) likedPageTask.current = null;
    }
  }, []);

  const loadAllLiked = useCallback(() => {
    if (likedAllTask.current) return likedAllTask.current;
    const task = (async () => {
      while (mounted.current && likedCursor.current) {
        const previousCursor = likedCursor.current;
        const loaded = await loadLikedPage();
        if (!loaded || likedCursor.current === previousCursor) break;
      }
    })();
    likedAllTask.current = task;
    return task.finally(() => {
      if (likedAllTask.current === task) likedAllTask.current = null;
    });
  }, [loadLikedPage]);

  // A module shortcut can ask for a section (liked, playlists). Changing the
  // node section is an explicit navigation, not a background refresh.
  useEffect(() => {
    if (initialSection) setSection(normalizeSection(initialSection));
  }, [initialSection]);

  // A new filter or tab always starts from the first page of its list.
  useEffect(() => {
    setVisibleCount(PAGE);
  }, [section, search, genreFilter, localAvailability]);

  useEffect(() => {
    mounted.current = true;
    void load();
    const stopProgress = onLocalScanProgress((next) => {
      if (!mounted.current) return;
      setProgress(next);
      if (next.phase === "done") setScanning(false);
    });
    return () => {
      mounted.current = false;
      void stopProgress.then((stop) => stop());
    };
  }, [load]);

  useEffect(() => {
    if (!detailsTrack) return;
    const close = (event: KeyboardEvent) => {
      if (event.key === "Escape") setDetailsTrack(null);
    };
    window.addEventListener("keydown", close);
    return () => window.removeEventListener("keydown", close);
  }, [detailsTrack]);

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

  const playlists = snapshot?.playlists ?? [];
  const playlistChoices = useMemo(
    () => playlists.map((playlist) => ({ id: playlist.id, name: playlist.name })),
    [playlists],
  );

  const activeKey = media?.track
    ? collectionKey({ source: media.track.source ?? "yandex", id: media.track.id })
    : null;

  // A like toggled in the player must be visible in the open collection too:
  // both controls write the same state, so the rows follow the media snapshot.
  const playing = media?.track ?? null;
  const playingSource = playing?.source ?? "yandex";
  const playingLiked = playing?.liked;
  useEffect(() => {
    if (!playing || typeof playingLiked !== "boolean") return;
    const updated: CollectionTrack = {
      source: playingSource,
      id: playing.id,
      title: playing.title,
      artists: playing.artists,
      artistIds: playing.artistIds,
      album: playing.album ?? null,
      albumId: playing.albumId ?? null,
      durationMs: playing.durationMs ?? null,
      coverUrl: playing.coverUrl ?? null,
      available: playing.available ?? true,
      liked: playingLiked,
      version: null,
    };
    likeOverrides.current.set(collectionKey(updated), playingLiked);
    setSnapshot((current) => (current ? patchPlaybackLike(current, updated) : current));
  }, [playing?.id, playingSource, playingLiked]);

  useEffect(() => {
    if (!snapshot || (!search.trim() && !genreFilter)) return;
    if (section === "liked" || section === "all") void loadAllLiked();
  }, [snapshot, section, search, genreFilter, loadAllLiked]);

  const genreOptions = useMemo(() => {
    if (!snapshot) return [];
    const source =
      section === "liked"
        ? snapshot.liked
        : section === "local"
          ? snapshot.local
          : section === "all"
            ? snapshot.tracks
            : selectedPlaylistId
              ? snapshot.playlists.find((playlist) => playlist.id === selectedPlaylistId)?.items ?? []
              : [];
    const genres = new Map<string, string>();
    for (const track of source) {
      for (const genre of track.genres ?? []) {
        const label = genre.trim();
        if (label && !genres.has(label.toLowerCase())) genres.set(label.toLowerCase(), label);
      }
    }
    return [...genres.values()].sort((left, right) => left.localeCompare(right, locale));
  }, [snapshot, section, selectedPlaylistId, locale]);

  const sectionTracks = useMemo(() => {
    if (!snapshot) return [];
    switch (section) {
      case "liked":
        return snapshot.liked.filter(
          (track) => matches(track, search) && matchesGenre(track, genreFilter),
        );
      case "local":
        return snapshot.local.filter(
          (track) =>
            matches(track, search) &&
            matchesGenre(track, genreFilter) &&
            (localAvailability === "all" ||
              (localAvailability === "available" ? track.available : !track.available)),
        );
      default:
        return snapshot.tracks.filter(
          (track) => matches(track, search) && matchesGenre(track, genreFilter),
        );
    }
  }, [snapshot, section, search, genreFilter, localAvailability]);

  const selectedPlaylist = playlists.find((playlist) => playlist.id === selectedPlaylistId) ?? null;
  const selectedItems = selectedPlaylist
    ? selectedPlaylist.items.filter(
        (item) => matches(item, search) && matchesGenre(item, genreFilter),
      )
    : [];

  const likedHasMore = Boolean(snapshot?.yandex.nextCursor);
  useEffect(() => {
    if (
      section !== "liked" ||
      !likedHasMore ||
      search.trim() ||
      genreFilter ||
      typeof IntersectionObserver === "undefined"
    ) {
      return;
    }
    const target = likedSentinel.current;
    if (!target) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setVisibleCount((current) => current + PAGE);
          void loadLikedPage();
        }
      },
      { rootMargin: "240px 0px" },
    );
    observer.observe(target);
    return () => observer.disconnect();
  }, [section, likedHasMore, search, genreFilter, loadLikedPage]);

  const loadMoreLiked = () => {
    setVisibleCount((current) => current + PAGE);
    void loadLikedPage();
  };

  // The catalogue rows join the rows of the collection in one list. The
  // star next to the title names the source, so a recording of the external
  // catalogue is never mistaken for a record of the account.
  const mergedTracks = useMemo(() => {
    if (section !== "all") return sectionTracks;
    const known = new Set(sectionTracks.map(collectionKey));
    return [
      ...sectionTracks,
      ...catalogTracks.filter((track) => !known.has(collectionKey(track))),
    ];
  }, [section, sectionTracks, catalogTracks]);

  const startPlay = useCallback(
    (track: CollectionTrack) => {
      const list = section === "playlists" ? selectedItems : mergedTracks;
      const index = list.findIndex((item) => sameTrack(item, track));
      if (index < 0) return;
      void run(`play:${collectionKey(track)}`, async () => {
        await hub.playCollectionTracks(list, index);
      });
    },
    [mergedTracks, run, section, selectedItems],
  );

  const queueTrack = useCallback(
    (track: CollectionTrack) => {
      void run(`queue:${collectionKey(track)}`, async () => {
        await hub.enqueueCollectionTracks([track]);
      });
    },
    [run],
  );

  const toggleLike = useCallback(
    (track: CollectionTrack) => {
      void run(`like:${collectionKey(track)}`, async () => {
        const updated = await hub.setCollectionLike(track, !track.liked);
        likeOverrides.current.set(collectionKey(updated), updated.liked);
        setSnapshot((current) => (current ? patchLike(current, updated) : current));
      });
    },
    [run],
  );

  /**
   * Asks the external catalogue for recordings that are not in the account.
   *
   * The request goes to the core: the interface never talks to the site and
   * never sees its markup. The rows are candidates, the file behind a row is
   * confirmed as a whole recording when the track is played.
   */
  const searchCatalog = useCallback(
    (query: string, mode: "title" | "artist") => {
      const trimmed = query.trim();
      if (!trimmed) return;
      void run("hitmoz-search", async () => {
        const tracks = await hub.searchHitmoz(
          trimmed,
          mode,
          mode === "artist" ? CATALOG_ARTIST_LIMIT : CATALOG_LIMIT,
        );
        if (!mounted.current) return;
        setCatalogTracks(tracks);
        setCatalogQuery(trimmed);
        setCatalogMode(mode);
        setCatalogSearched(true);
      });
    },
    [run],
  );

  /**
   * The player can ask for the recordings of an artist.
   *
   * The request belongs to the shell, so the collection takes it, opens the
   * list of all tracks and answers with the catalogue of the core.
   */
  useEffect(() => {
    if (!collectionSearch) return;
    const request = collectionSearch;
    clearCollectionSearch();
    setSection("all");
    setSearch(request.query);
    setGenreFilter("");
    searchCatalog(request.query, request.mode);
  }, [collectionSearch, clearCollectionSearch, searchCatalog]);

  /** Opens the file of a row of the external catalogue. */
  const openExternalFile = useCallback(
    (track: CollectionTrack) => {
      void run(`hitmoz-file:${track.id}`, async () => {
        const url = await hub.hitmozDownload(track.id);
        await hub.openExternal(url);
      });
    },
    [run],
  );

  /** Opens the page of a row on the site of the catalogue. */
  const openExternalPage = useCallback(
    (track: CollectionTrack) => {
      void run(`hitmoz-page:${track.id}`, async () => {
        const url = await hub.hitmozPage(track.id);
        await hub.openExternal(url);
      });
    },
    [run],
  );

  /**
   * Starts a Yandex wave from a collection row. The row does not call the
   * module itself: the shell forwards the action to the module that owns the
   * collection view, so the sandbox boundary stays intact.
   */
  const waveTrack = useCallback(
    (track: CollectionTrack) => {
      if (!onModuleAction || track.source !== "yandex") return;
      onModuleAction(`wave:track:${track.id}`);
    },
    [onModuleAction],
  );

  const addToPlaylist = useCallback(
    (playlistId: string, track: CollectionTrack) => {
      const playlist = playlists.find((item) => item.id === playlistId);
      void run(`playlist-add:${playlistId}`, async () => {
        const next = await hub.addCollectionPlaylistTrack(playlistId, track);
        setSnapshot((current) => (current ? { ...current, playlists: next } : current));
        if (playlist) notify(t("collection.playlistAdded", { name: playlist.name }), undefined, "ok");
      });
    },
    [notify, playlists, run, t],
  );

  /** A row menu with no playlists offers to create one and add the track. */
  const createPlaylistWithTrack = (name: string, track: CollectionTrack) => {
    void run("playlist-create-add", async () => {
      const next = await hub.createCollectionPlaylist(name);
      setSnapshot((current) => (current ? { ...current, playlists: next } : current));
      const created = next[next.length - 1];
      if (!created) return;
      const withTrack = await hub.addCollectionPlaylistTrack(created.id, track);
      setSnapshot((current) => (current ? { ...current, playlists: withTrack } : current));
      notify(t("collection.playlistAdded", { name: created.name }), undefined, "ok");
    });
  };

  const playPlaylist = useCallback(
    (playlist: CollectionPlaylist) => {
      void run(`playlist-play:${playlist.id}`, async () => {
        await hub.playCollectionPlaylist(playlist.id);
      });
    },
    [run],
  );

  const queuePlaylist = useCallback(
    (playlist: CollectionPlaylist) => {
      void run(`playlist-queue:${playlist.id}`, async () => {
        await hub.enqueueCollectionPlaylist(playlist.id);
      });
    },
    [run],
  );

  const applyPlaylists = (next: CollectionPlaylist[]) => {
    setSnapshot((current) => (current ? { ...current, playlists: next } : current));
  };

  const createPlaylist = () => {
    const name = newPlaylistName.trim();
    if (!name) return;
    void run("playlist-create", async () => {
      const next = await hub.createCollectionPlaylist(name);
      applyPlaylists(next);
      setNewPlaylistName("");
      const created = next[next.length - 1];
      if (created) {
        setSelectedPlaylistId(created.id);
        setRenamingId(null);
      }
    });
  };

  const renamePlaylist = (playlist: CollectionPlaylist) => {
    const name = renameValue.trim();
    if (!name) return;
    void run(`playlist-rename:${playlist.id}`, async () => {
      applyPlaylists(await hub.renameCollectionPlaylist(playlist.id, name));
      setRenamingId(null);
      setRenameValue("");
    });
  };

  const deletePlaylist = (playlist: CollectionPlaylist) => {
    if (deletingId !== playlist.id) {
      setDeletingId(playlist.id);
      return;
    }
    void run(`playlist-delete:${playlist.id}`, async () => {
      applyPlaylists(await hub.deleteCollectionPlaylist(playlist.id));
      if (selectedPlaylistId === playlist.id) setSelectedPlaylistId(null);
      setDeletingId(null);
    });
  };

  const movePlaylistItem = (playlistId: string, from: number, to: number) => {
    if (to < 0) return;
    void run(`playlist-move:${playlistId}`, async () => {
      applyPlaylists(await hub.moveCollectionPlaylistTrack(playlistId, from, to));
    });
  };

  const removePlaylistItem = (playlistId: string, index: number) => {
    void run(`playlist-remove:${playlistId}`, async () => {
      applyPlaylists(await hub.removeCollectionPlaylistTrack(playlistId, index));
    });
  };

  const addTracks = () => {
    void run("local-import", async () => {
      const imported = await hub.importLocalTracks();
      if (!imported.report.canceled) setImportReport(imported.report);
      await load();
    });
  };

  const addFolder = () => {
    void run("folder-add", async () => {
      const added = await hub.addLocalRoot();
      setRoots(added.roots);
    });
  };

  const removeFolder = (root: LocalRoot) => {
    void run(`folder-remove:${root.id}`, async () => {
      setRoots(await hub.removeLocalRoot(root.id));
    });
  };

  const scan = () => {
    setScanning(true);
    setScanReport(null);
    setProgress(null);
    void run("local-scan", async () => {
      try {
        const scanned = await hub.scanLocalMusic([]);
        setScanReport(scanned.report);
        await load();
      } finally {
        setScanning(false);
        setProgress(null);
      }
    });
  };

  const cancelScan = () => {
    void hub.cancelLocalScan().catch((err) => notify(errorMessage(err)));
  };

  const closeEditor = useCallback(() => {
    setEditor(null);
    setEditorError(null);
    setEditorSuccess(null);
    setEditorSaving(false);
    setEditorResetting(false);
    const trigger = editorTrigger.current;
    editorTrigger.current = null;
    // Focus goes back to the exact `⋯` trigger of the row.
    window.setTimeout(() => {
      trigger?.focus();
    }, 0);
  }, []);

  // A successful save keeps the dialog open with the confirmation, so the
  // user can read the result and close it deliberately.
  const openEditor = (track: CollectionTrack, trigger: HTMLElement | null) => {
    if (track.source !== "local") return;
    editorTrigger.current = trigger;
    setEditorError(null);
    setEditorSuccess(null);
    setRemoveLocalId(null);
    void run(`local-edit:${track.id}`, async () => {
      try {
        // One row on demand: the whole local library stays out of React state.
        const detail = await hub.localTrack(track.id);
        const initial = draftFor(detail);
        setEditor({ track: detail, draft: initial, initial });
      } catch (err) {
        trigger?.querySelector<HTMLElement>(".track-menu > summary")?.focus();
        throw err;
      }
    });
  };

  const changeDraft = (patch: Partial<MetadataDraft>) => {
    setEditor((current) =>
      current ? { ...current, draft: { ...current.draft, ...patch } } : current,
    );
    setEditorError(null);
    setEditorSuccess(null);
  };

  // Details are read on demand: the collection snapshot stays a light list,
  // and the local file tags are only loaded when the user asks for them.
  const showDetails = (track: CollectionTrack) => {
    setDetailsTrack(track);
    setDetailsLocal(null);
    if (track.source !== "local") return;
    void hub
      .localTrack(track.id)
      .then((detail) => {
        if (mounted.current) setDetailsLocal(detail);
      })
      .catch((err) => notify(errorMessage(err)));
  };

  const saveMetadata = async () => {
    if (!editor || editorSaving || editorResetting) return;
    setEditorSaving(true);
    setEditorError(null);
    try {
      const view = await hub.updateLocalMetadata(
        editor.track.id,
        metadataFromDraft(editor.draft),
      );
      setSnapshot((current) => (current ? patchLocalMetadata(current, view) : current));
      const initial = draftFor(view);
      setEditor((current) =>
        current ? { ...current, track: view, draft: initial, initial } : current,
      );
      setEditorSuccess("saved");
    } catch (err) {
      setEditorError(t("metadata.saveError", { message: errorMessage(err) }));
    } finally {
      setEditorSaving(false);
    }
  };

  const resetMetadata = async () => {
    if (!editor || editorSaving || editorResetting) return;
    setEditorResetting(true);
    setEditorError(null);
    setEditorSuccess(null);
    try {
      const view = await hub.resetLocalMetadata(editor.track.id);
      setSnapshot((current) => (current ? patchLocalMetadata(current, view) : current));
      const initial = draftFor(view);
      setEditor((current) => (current ? { ...current, track: view, draft: initial, initial } : current));
      setEditorSuccess("reset");
    } catch (err) {
      setEditorError(t("metadata.resetError", { message: errorMessage(err) }));
    } finally {
      setEditorResetting(false);
    }
  };

  const findReplacement = (track: CollectionTrack) => {
    void run(`local-relink:${track.id}`, async () => {
      const preview = await hub.chooseLocalReplacement(track.id);
      if (preview) setRelink(preview);
    });
  };

  const applyRelink = () => {
    if (!relink) return;
    const preview = relink;
    void run("local-relink-apply", async () => {
      await hub.confirmLocalRelink(preview.trackId, preview.requiresConfirmation);
      setRelink(null);
      await load();
    });
  };

  const removeLocal = (track: CollectionTrack) => {
    if (removeLocalId !== track.id) {
      setRemoveLocalId(track.id);
      return;
    }
    void run(`local-remove:${track.id}`, async () => {
      await hub.removeLocalTrack(track.id);
      setRemoveLocalId(null);
      if (editor?.track.id === track.id) closeEditor();
      await load();
    });
  };

  const fieldLabel = (field: string): string => {
    switch (field) {
      case "artist":
        return t("local.fieldArtist");
      case "album":
        return t("local.fieldAlbum");
      case "albumArtist":
        return t("local.fieldAlbumArtist");
      case "trackNumber":
        return t("local.fieldTrackNumber");
      case "year":
        return t("local.fieldYear");
      case "genre":
        return t("local.fieldGenre");
      case "duration":
        return t("local.fieldDuration");
      default:
        return t("local.fieldTitle");
    }
  };

  const sourceLabel = (source: string): string => {
    const key = sourceKey(source);
    return key ? t(key) : source;
  };
  const yesNo = (value: boolean): string =>
    value ? t("collection.infoYes") : t("collection.infoNo");

  const tagRows: Array<[string, string]> = detailsLocal
    ? (
        [
          [t("local.fieldTitle"), detailsLocal.original.title],
          [t("local.fieldArtist"), detailsLocal.original.artist],
          [t("local.fieldAlbum"), detailsLocal.original.album],
          [t("local.fieldAlbumArtist"), detailsLocal.original.albumArtist],
          [t("local.fieldTrackNumber"), detailsLocal.original.trackNumber],
          [t("local.fieldYear"), detailsLocal.original.year],
          [t("local.fieldGenre"), detailsLocal.original.genre],
        ] as Array<[string, string | number | null | undefined]>
      )
        .filter(([, value]) => value !== null && value !== undefined && value !== "")
        .map(([label, value]) => [label, String(value)])
    : [];

  const overrideRows: Array<[string, string]> = detailsLocal?.overrides
    ? Object.entries(detailsLocal.overrides)
        .filter(([, value]) => value !== null && value !== undefined && value !== "")
        .map(([field, value]) => [fieldLabel(field), String(value)])
    : [];

  const addedDate = detailsLocal
    ? new Date(detailsLocal.addedAt).toLocaleDateString(locale === "ru" ? "ru-RU" : "en-US")
    : "";

  const yandex = snapshot?.yandex;
  const scanningPhase = progress
    ? progress.phase === "walking"
      ? t("local.scanWalking", { scanned: progress.scanned })
      : t("local.scanImporting", { scanned: progress.scanned, total: progress.total })
    : t("local.scanning");

  const emptyKey =
    section === "liked"
      ? "collection.empty.liked"
      : section === "local"
        ? "collection.empty.local"
        : "collection.empty.all";
  const emptyMessage = search.trim() ? t("collection.empty.filtered") : t(emptyKey);

  const moreRows = (total: number) =>
    total > visibleCount ? (
      <button
        type="button"
        className="btn btn-sm collection-more"
        onClick={() => setVisibleCount((current) => current + PAGE)}
      >
        {t("collection.showMore", { count: total - visibleCount })}
      </button>
    ) : null;

  const renderTrack = (track: CollectionTrack) => (
    <TrackRow
      key={collectionKey(track)}
      track={track}
      active={activeKey === collectionKey(track)}
      busy={busy !== null}
      playlists={playlistChoices}
      onPlay={startPlay}
      onQueue={queueTrack}
      onLike={toggleLike}
      onWave={waveTrack}
      onDetails={showDetails}
      onAddToPlaylist={addToPlaylist}
      onCreatePlaylist={createPlaylistWithTrack}
      onEditLocal={track.source === "local" ? openEditor : undefined}
      extras={
        track.source === "hitmoz" ? (
          <>
            <button
              type="button"
              className="track-menu-item"
              onClick={() => openExternalFile(track)}
              disabled={busy !== null}
            >
              {t("collection.catalog.download")}
            </button>
            <button
              type="button"
              className="track-menu-item"
              onClick={() => openExternalPage(track)}
              disabled={busy !== null}
            >
              {t("collection.catalog.openPage")}
            </button>
          </>
        ) : undefined
      }
    />
  );

  const playPlaylistItem = (track: CollectionTrack) => {
    if (!selectedPlaylist) return;
    const index = selectedItems.findIndex((item) => sameTrack(item, track));
    if (index < 0) return;
    void run(`play:${collectionKey(track)}`, async () => {
      await hub.playCollectionTracks(selectedItems, index);
    });
  };

  const openPlaylist = (playlist: CollectionPlaylist) => {
    setSelectedPlaylistId(playlist.id);
    setSearch("");
    setGenreFilter("");
    setVisibleCount(PAGE);
    setRenamingId(null);
    setDeletingId(null);
  };

  return (
    <section className="panel collection-panel">
      <header className="panel-head">
        <span className="panel-title">{t("collection.title")}</span>
        <span className="panel-note">
          {snapshot
            ? t("collection.note", { count: snapshot.tracks.length })
            : t("collection.loading")}
        </span>
        <button
          type="button"
          className="btn btn-sm btn-icon"
          onClick={() => void load()}
          disabled={loading || likedPageLoading || busy !== null}
          title={t("collection.refresh")}
          aria-label={t("collection.refresh")}
        >
          <Icon name="refresh" />
        </button>
      </header>

      <div className="panel-body">
        {loading && !snapshot ? <div className="ui-empty">{t("collection.loading")}</div> : null}
        {error ? <div className="ui-empty tone-err">{error}</div> : null}

        {snapshot ? (
          <>
            <div className="collection-status mono-sm faint">
              {yandex?.connected ? (
                <span className="tone-ok">
                  {t("collection.yandexConnected", { login: yandex.login ?? "Yandex" })}
                </span>
              ) : (
                <span>{t("collection.yandexOffline")}</span>
              )}
              {yandex?.connected && yandex.likedTotal > yandex.likedLoaded ? (
                <span>
                  {t("collection.yandexPartial", {
                    loaded: yandex.likedLoaded,
                    total: yandex.likedTotal,
                  })}
                </span>
              ) : null}
              {yandex?.warning ? (
                <span className="tone-warn" title={yandex.warning}>
                  {t("collection.yandexWarning", { message: yandex.warning })}
                </span>
              ) : null}
            </div>

            <div className="ui-tabs collection-tabs" role="tablist">
              {(["liked", "local", "playlists", "all"] as const).map((item) => (
                <button
                  type="button"
                  role="tab"
                  aria-selected={section === item}
                  className={`ui-tab${section === item ? " active" : ""}`}
                  key={item}
                  onClick={() => {
                    setSection(item);
                    setSearch("");
                    setGenreFilter("");
                    setDeletingId(null);
                  }}
                >
                  {t(`collection.tabs.${item}`)}
                </button>
              ))}
            </div>

            {section === "local" ? (
              <div className="collection-download-head">
                <button
                  type="button"
                  className="btn btn-accent collection-download-add"
                  onClick={addTracks}
                  disabled={busy !== null || scanning}
                >
                  {busy === "local-import"
                    ? t("collection.download.loading")
                    : t("collection.download.add")}
                </button>
                <span className="faint mono-sm">
                  {t("collection.download.count", { count: snapshot.local.length })}
                </span>
              </div>
            ) : null}

            {section !== "local" || snapshot.local.length > 0 ? (
              <div className="collection-tools">
                <input
                  className="input"
                  value={search}
                  placeholder={t("collection.search")}
                  aria-label={t("collection.search")}
                  onChange={(event) => setSearch(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && section === "all") {
                      searchCatalog(search, catalogMode);
                    }
                  }}
                />
                {section !== "playlists" || selectedPlaylist ? (
                  <select
                    className="select"
                    value={genreFilter}
                    aria-label={t("collection.genreFilter")}
                    onFocus={() => {
                      if (section === "liked" || section === "all") void loadAllLiked();
                    }}
                    onChange={(event) => setGenreFilter(event.target.value)}
                  >
                    <option value="">{t("collection.genreAll")}</option>
                    {genreOptions.map((genre) => (
                      <option key={genre} value={genre}>
                        {genre}
                      </option>
                    ))}
                  </select>
                ) : null}
                {section === "local" ? (
                  <select
                    className="select"
                    value={localAvailability}
                    aria-label={t("local.filterAll")}
                    onChange={(event) => setLocalAvailability(event.target.value as Availability)}
                  >
                    <option value="all">{t("local.filterAll")}</option>
                    <option value="available">{t("local.filterAvailable")}</option>
                    <option value="unavailable">{t("local.filterUnavailable")}</option>
                  </select>
                ) : null}
                {section === "all" ? (
                  <>
                    <select
                      className="select"
                      value={catalogMode}
                      aria-label={t("collection.catalog.mode")}
                      onChange={(event) =>
                        setCatalogMode(event.target.value as "title" | "artist")
                      }
                    >
                      <option value="title">{t("collection.catalog.byTitle")}</option>
                      <option value="artist">{t("collection.catalog.byArtist")}</option>
                    </select>
                    <button
                      type="button"
                      className="btn btn-sm btn-accent"
                      onClick={() => searchCatalog(search, catalogMode)}
                      disabled={busy !== null || !search.trim()}
                      title={t("collection.catalog.note")}
                    >
                      {t("collection.catalog.find")}
                    </button>
                  </>
                ) : null}
              </div>
            ) : null}

            {section === "all" ? (
              <>
                {busy === "hitmoz-search" ? (
                  <div className="collection-page-status mono-sm faint">
                    {t("collection.catalog.searching")}
                  </div>
                ) : null}
                {catalogSearched && catalogTracks.length === 0 && busy !== "hitmoz-search" ? (
                  <p className="collection-note mono-sm faint">
                    {t("collection.catalog.empty", { query: catalogQuery })}
                  </p>
                ) : null}
                {catalogTracks.length > 0 ? (
                  <p className="collection-note mono-sm faint">
                    {t("collection.catalog.found", {
                      count: catalogTracks.length,
                      query: catalogQuery,
                    })}
                  </p>
                ) : null}
                {sectionTracks.length === 0 && catalogTracks.length === 0 ? (
                  <div className="ui-empty">{emptyMessage}</div>
                ) : (
                  <>
                    <div className="track-list">
                      {sectionTracks.slice(0, visibleCount).map((track) => renderTrack(track))}
                      {catalogTracks.map((track) => {
                        const override = likeOverrides.current.get(collectionKey(track));
                        return renderTrack(
                          override === undefined ? track : { ...track, liked: override },
                        );
                      })}
                    </div>
                    {moreRows(sectionTracks.length)}
                  </>
                )}
              </>
            ) : null}

            {section === "liked" ? (
              <>
                <p className="collection-note mono-sm faint">{t("collection.likedNote")}</p>
                {sectionTracks.length === 0 ? (
                  <div className="ui-empty">{emptyMessage}</div>
                ) : (
                  <>
                    <div className="track-list">
                      {sectionTracks.slice(0, visibleCount).map((track) => renderTrack(track))}
                    </div>
                    {moreRows(sectionTracks.length)}
                  </>
                )}
                {likedHasMore && !search.trim() && !genreFilter ? (
                  <button
                    type="button"
                    className="btn btn-sm collection-more"
                    onClick={loadMoreLiked}
                    disabled={likedPageLoading}
                  >
                    {t("collection.loadLikedMore", {
                      count: Math.max(0, (yandex?.likedTotal ?? 0) - (yandex?.likedLoaded ?? 0)),
                    })}
                  </button>
                ) : null}
                {likedPageLoading ? (
                  <div className="collection-page-status mono-sm faint">
                    {search.trim() || genreFilter
                      ? t("collection.loadingAllLikes")
                      : t("collection.loadingLikedPage")}
                  </div>
                ) : null}
                {likedPageError ? <div className="ui-empty tone-err">{likedPageError}</div> : null}
                <div ref={likedSentinel} className="collection-page-sentinel" aria-hidden="true" />
              </>
            ) : null}

            {section === "local" ? (
              <>
                {snapshot.local.length > 0 ? (
                  <div className="local-counts mono-sm faint">
                    <span>{t("local.total", { count: snapshot.local.length })}</span>
                    <span>
                      {t("local.availableCount", {
                        count: snapshot.local.filter((track) => track.available).length,
                      })}
                    </span>
                    <span>
                      {t("local.unavailableCount", {
                        count: snapshot.local.filter((track) => !track.available).length,
                      })}
                    </span>
                  </div>
                ) : null}

                {importReport ? (
                  <div className="local-report collection-import-report">
                    <div className="collection-import-head">
                      <span className="collection-import-label">
                        {t("collection.importResult")}
                      </span>
                      {importReport.imported > 0 ? (
                        <span className="tone-ok">
                          {t("local.imported", { count: importReport.imported })}
                        </span>
                      ) : null}
                      {importReport.duplicates > 0 ? (
                        <span className="faint">
                          {t("local.duplicates", { count: importReport.duplicates })}
                        </span>
                      ) : null}
                      {importReport.failed.length > 0 ? (
                        <span className="tone-warn">
                          {t("local.failed", { count: importReport.failed.length })}
                        </span>
                      ) : null}
                      <button
                        type="button"
                        className="btn btn-sm btn-icon collection-import-close"
                        onClick={() => setImportReport(null)}
                        title={t("collection.close")}
                        aria-label={t("collection.close")}
                      >
                        <Icon name="close" />
                      </button>
                    </div>
                    {importReport.failed.map((failure) => (
                      <div
                        className="local-failure mono-sm faint"
                        key={`${failure.name}-${failure.message}`}
                      >
                        {t("local.failure", { name: failure.name, message: failure.message })}
                      </div>
                    ))}
                  </div>
                ) : null}

                {relink ? (
                  <div className="local-relink">
                    <div className="local-relink-head">
                      <span className="tone-accent">{t("local.relinkTitle")}</span>
                      <span className="faint mono-sm">
                        {t("local.relinkFile", { name: relink.fileName })}
                      </span>
                    </div>
                    {relink.differences.length === 0 ? (
                      <span className="faint mono-sm">{t("local.relinkNoChanges")}</span>
                    ) : (
                      <>
                        <span
                          className={
                            relink.requiresConfirmation ? "tone-warn mono-sm" : "faint mono-sm"
                          }
                        >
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
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => setRelink(null)}
                        disabled={busy !== null}
                      >
                        {t("local.cancel")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-accent"
                        onClick={applyRelink}
                        disabled={busy !== null}
                      >
                        {relink.requiresConfirmation
                          ? t("local.relinkConfirm")
                          : t("local.relinkApply")}
                      </button>
                    </div>
                  </div>
                ) : null}

                {removeLocalId ? (
                  <div className="collection-confirm mono-sm">
                    <span>{t("collection.removeLocalHint")}</span>
                    <button
                      type="button"
                      className="btn btn-sm btn-danger"
                      onClick={() => {
                        const track = snapshot.local.find((item) => item.id === removeLocalId);
                        if (track) removeLocal(track);
                      }}
                      disabled={busy !== null}
                    >
                      {t("collection.removeLocal")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => setRemoveLocalId(null)}
                      disabled={busy !== null}
                    >
                      {t("local.cancel")}
                    </button>
                  </div>
                ) : null}

                {snapshot.local.length === 0 && !search.trim() ? (
                  <div className="collection-download-empty">
                    <span className="collection-download-empty-title">
                      {t("collection.download.empty")}
                    </span>
                    <span className="faint mono-sm">{t("collection.download.formats")}</span>
                  </div>
                ) : sectionTracks.length === 0 ? (
                  <div className="ui-empty">{emptyMessage}</div>
                ) : (
                  <>
                    <div className="track-list">
                      {sectionTracks.slice(0, visibleCount).map((track) => (
                        <TrackRow
                          key={collectionKey(track)}
                          track={track}
                          active={activeKey === collectionKey(track)}
                          busy={busy !== null}
                          playlists={playlistChoices}
                          onPlay={startPlay}
                          onQueue={queueTrack}
                          onLike={toggleLike}
                          onWave={waveTrack}
                          onDetails={showDetails}
                          onAddToPlaylist={addToPlaylist}
                          onCreatePlaylist={createPlaylistWithTrack}
                          onEditLocal={openEditor}
                          onRelinkLocal={findReplacement}
                          onRemoveLocal={(item) => setRemoveLocalId(item.id)}
                        />
                      ))}
                    </div>
                    {moreRows(sectionTracks.length)}
                  </>
                )}

                <details
                  className="collection-advanced"
                  open={foldersOpen}
                  onToggle={(event) => setFoldersOpen(event.currentTarget.open)}
                >
                  <summary>
                    <span>{t("collection.download.advanced")}</span>
                    <span className="faint mono-sm">
                      {t("local.folderCount", { count: roots.length })}
                    </span>
                  </summary>
                  <div className="collection-advanced-body">
                    <div className="collection-tools">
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
                    </div>

                    {roots.length === 0 ? (
                      <div className="ui-empty local-folder-empty">
                        {t("local.folderEmpty")}
                      </div>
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
                            >
                              {t("local.removeFolder")}
                            </button>
                          </div>
                        ))}
                      </div>
                    )}

                    {scanning ? (
                      <div className="local-progress">
                        <span className="tone-accent">{t("local.scanning")}</span>
                        <span className="faint mono-sm">{scanningPhase}</span>
                        {progress ? (
                          <span className="faint mono-sm">
                            {t("local.scanFound", {
                              count: progress.total || progress.scanned,
                            })}{" "}
                            · {t("local.scanErrors", { count: progress.errors })}
                          </span>
                        ) : null}
                        <button
                          type="button"
                          className="btn btn-sm btn-danger"
                          onClick={cancelScan}
                        >
                          {t("local.cancelScan")}
                        </button>
                      </div>
                    ) : null}

                    {scanReport ? (
                      <div className="local-report local-scan-report">
                        <div className="local-scan-summary">
                          <span
                            className={
                              scanReport.canceled || !scanReport.complete
                                ? "tone-warn"
                                : "tone-ok"
                            }
                          >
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
                          <div
                            className="local-failure mono-sm faint"
                            key={`${failure.name}-${failure.message}`}
                          >
                            {t("local.failure", {
                              name: failure.name,
                              message: failure.message,
                            })}
                          </div>
                        ))}
                      </div>
                    ) : null}
                  </div>
                </details>
              </>
            ) : null}

            {section === "playlists" ? (
              selectedPlaylist ? (
                <>
                  <div className="collection-playlist-head">
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => {
                        setSelectedPlaylistId(null);
                        setSearch("");
                      }}
                    >
                      ← {t("collection.playlistClose")}
                    </button>
                    <span className="collection-playlist-name">{selectedPlaylist.name}</span>
                    <span className="faint mono-sm">
                      {t("collection.playlistItems", { count: selectedPlaylist.total })} ·{" "}
                      {t("collection.playlistPlayable", { count: selectedPlaylist.playable })}
                    </span>
                    <button
                      type="button"
                      className="btn btn-sm btn-accent"
                      onClick={() => playPlaylist(selectedPlaylist)}
                      disabled={busy !== null || selectedPlaylist.playable === 0}
                    >
                      {t("collection.playlistPlay")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => queuePlaylist(selectedPlaylist)}
                      disabled={busy !== null || selectedPlaylist.playable === 0}
                    >
                      {t("collection.playlistQueue")}
                    </button>
                  </div>
                  {selectedItems.length === 0 ? (
                    <div className="ui-empty">
                      {search.trim() ? t("collection.empty.filtered") : t("collection.playlistEmpty")}
                    </div>
                  ) : (
                    <>
                      <div className="track-list">
                        {selectedItems.slice(0, visibleCount).map((item) => (
                          <TrackRow
                            key={`${item.index}-${collectionKey(item)}`}
                            track={item}
                            active={activeKey === collectionKey(item)}
                            busy={busy !== null}
                            index={item.index}
                            total={selectedPlaylist.items.length}
                            playlists={playlistChoices}
                            onPlay={playPlaylistItem}
                            onQueue={queueTrack}
                            onLike={toggleLike}
                            onWave={waveTrack}
                            onDetails={showDetails}
                            onAddToPlaylist={addToPlaylist}
                            onCreatePlaylist={createPlaylistWithTrack}
                            onEditLocal={item.source === "local" ? openEditor : undefined}
                            onMoveUp={(index) =>
                              movePlaylistItem(selectedPlaylist.id, index, index - 1)
                            }
                            onMoveDown={(index) =>
                              movePlaylistItem(selectedPlaylist.id, index, index + 1)
                            }
                            onRemoveFromPlaylist={(index) =>
                              removePlaylistItem(selectedPlaylist.id, index)
                            }
                          />
                        ))}
                      </div>
                      {moreRows(selectedItems.length)}
                    </>
                  )}
                </>
              ) : (
                <>
                  <div className="collection-tools">
                    <input
                      className="input"
                      value={newPlaylistName}
                      placeholder={t("collection.playlistName")}
                      aria-label={t("collection.playlistName")}
                      onChange={(event) => setNewPlaylistName(event.target.value)}
                      onKeyDown={(event) => {
                        if (event.key === "Enter") createPlaylist();
                      }}
                    />
                    <button
                      type="button"
                      className="btn btn-sm btn-accent"
                      onClick={createPlaylist}
                      disabled={busy !== null || !newPlaylistName.trim()}
                    >
                      {t("collection.playlistCreateAction")}
                    </button>
                  </div>

                  {playlists.length === 0 ? (
                    <div className="ui-empty">{t("collection.empty.playlists")}</div>
                  ) : (
                    <div className="playlist-list">
                      {playlists
                        .filter((playlist) =>
                          playlist.name.toLowerCase().includes(search.trim().toLowerCase()),
                        )
                        .map((playlist) => (
                          <div className="playlist-row" key={playlist.id}>
                            {renamingId === playlist.id ? (
                              <div className="playlist-rename">
                                <input
                                  className="input"
                                  value={renameValue}
                                  aria-label={t("collection.playlistName")}
                                  onChange={(event) => setRenameValue(event.target.value)}
                                  onKeyDown={(event) => {
                                    if (event.key === "Enter") renamePlaylist(playlist);
                                    if (event.key === "Escape") setRenamingId(null);
                                  }}
                                  autoFocus
                                />
                                <button
                                  type="button"
                                  className="btn btn-sm btn-accent"
                                  onClick={() => renamePlaylist(playlist)}
                                  disabled={busy !== null || !renameValue.trim()}
                                >
                                  {t("collection.playlistRenameAction")}
                                </button>
                                <button
                                  type="button"
                                  className="btn btn-sm"
                                  onClick={() => setRenamingId(null)}
                                >
                                  {t("local.cancel")}
                                </button>
                              </div>
                            ) : (
                              <button
                                type="button"
                                className="playlist-main"
                                onClick={() => openPlaylist(playlist)}
                                title={t("collection.playlistOpen")}
                              >
                                <span className="playlist-name">{playlist.name}</span>
                                <span className="playlist-sub mono-sm faint">
                                  {t("collection.playlistItems", { count: playlist.total })} ·{" "}
                                  {t("collection.playlistPlayable", { count: playlist.playable })}
                                </span>
                              </button>
                            )}
                            <button
                              type="button"
                              className="btn btn-sm btn-icon"
                              onClick={() => playPlaylist(playlist)}
                              disabled={busy !== null || playlist.playable === 0}
                              title={t("collection.playlistPlay")}
                              aria-label={t("collection.playlistPlay")}
                            >
                              <Icon name="play" />
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm btn-icon"
                              onClick={() => queuePlaylist(playlist)}
                              disabled={busy !== null || playlist.playable === 0}
                              title={t("collection.playlistQueue")}
                              aria-label={t("collection.playlistQueue")}
                            >
                              <Icon name="queue" />
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={() => {
                                setRenamingId(playlist.id);
                                setRenameValue(playlist.name);
                                setDeletingId(null);
                              }}
                              disabled={busy !== null}
                            >
                              {t("collection.playlistRename")}
                            </button>
                            <button
                              type="button"
                              className={`btn btn-sm${deletingId === playlist.id ? " btn-danger" : ""}`}
                              onClick={() => deletePlaylist(playlist)}
                              disabled={busy !== null}
                            >
                              {deletingId === playlist.id
                                ? t("collection.playlistDeleteConfirm")
                                : t("collection.playlistDelete")}
                            </button>
                          </div>
                        ))}
                    </div>
                  )}
                </>
              )
            ) : null}
          </>
        ) : null}
      </div>

      {detailsTrack ? (
        <div
          className="collection-info-backdrop"
          onMouseDown={(event) => {
            if (event.target === event.currentTarget) setDetailsTrack(null);
          }}
        >
          <div
            className="collection-info"
            role="dialog"
            aria-modal="true"
            aria-label={t("collection.details")}
          >
            <header className="collection-info-head">
              <span className="panel-title">{t("collection.details")}</span>
              <button
                type="button"
                className="btn btn-sm btn-icon"
                onClick={() => setDetailsTrack(null)}
                title={t("collection.close")}
                aria-label={t("collection.close")}
                autoFocus
              >
                <Icon name="close" />
              </button>
            </header>

            <div className="collection-info-body">
              <div className="collection-info-title">
                <span>{detailsTrack.title}</span>
                <SourceMark source={detailsTrack.source} />
                {!detailsTrack.available ? (
                  <span className="badge badge-warn">{t("collection.unavailable")}</span>
                ) : null}
              </div>

              <div className="collection-info-row">
                <span className="faint">{t("local.fieldArtist")}</span>
                <span>{detailsTrack.artists.join(", ") || t("player.unknownArtist")}</span>
              </div>
              {detailsTrack.album ? (
                <div className="collection-info-row">
                  <span className="faint">{t("local.fieldAlbum")}</span>
                  <span>{detailsTrack.album}</span>
                </div>
              ) : null}
              <div className="collection-info-row">
                <span className="faint">{t("local.fieldDuration")}</span>
                <span>{formatTrackDuration(detailsTrack.durationMs)}</span>
              </div>
              <div className="collection-info-row">
                <span className="faint">{t("collection.infoSource")}</span>
                <span>{sourceLabel(detailsTrack.source)}</span>
              </div>
              <div className="collection-info-row">
                <span className="faint">{t("collection.infoAvailable")}</span>
                <span>{yesNo(detailsTrack.available)}</span>
              </div>
              <div className="collection-info-row">
                <span className="faint">{t("collection.infoLiked")}</span>
                <span>{yesNo(detailsTrack.liked)}</span>
              </div>

              {detailsLocal ? (
                <>
                  <div className="collection-info-row">
                    <span className="faint">{t("collection.infoAdded")}</span>
                    <span>{addedDate}</span>
                  </div>
                  {tagRows.length > 0 ? (
                    <div className="collection-info-block">
                      <span className="collection-info-label">
                        {t("collection.infoOriginal")}
                      </span>
                      {tagRows.map(([label, value]) => (
                        <div className="collection-info-row" key={label}>
                          <span className="faint">{label}</span>
                          <span>{value}</span>
                        </div>
                      ))}
                    </div>
                  ) : null}
                  {overrideRows.length > 0 ? (
                    <div className="collection-info-block">
                      <span className="collection-info-label">
                        {t("collection.infoOverrides")}
                      </span>
                      {overrideRows.map(([label, value]) => (
                        <div className="collection-info-row" key={label}>
                          <span className="faint">{label}</span>
                          <span>{value}</span>
                        </div>
                      ))}
                    </div>
                  ) : null}
                </>
              ) : null}
            </div>
          </div>
        </div>
      ) : null}

      {editor ? (
        <MetadataDialog
          track={editor.track}
          draft={editor.draft}
          initial={editor.initial}
          saving={editorSaving}
          resetting={editorResetting}
          success={editorSuccess}
          error={editorError}
          onChange={changeDraft}
          onSave={() => void saveMetadata()}
          onReset={() => void resetMetadata()}
          onClose={closeEditor}
        />
      ) : null}
    </section>
  );
}
