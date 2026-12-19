import { useCallback, useEffect, useRef, useState } from "react";
import { patchArtistLikes, useRecordingLike } from "../lib/recording-like";
import { artistMatches, findTracks, knownArtists, localRows, mediaRow, mergeRows, normalize as normalizeQuery, queries, rememberTracks, restoreCatalogue } from "../lib/catalog-index";

import { useI18n } from "../i18n";
import { hub } from "../lib/ipc";
import type { ArtistTrack, CollectionTrack, TrackSearchEdition } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";
import { collectionKey, TrackRow } from "./TrackRow";
import { useTrackWave } from "../lib/use-track-wave";
import { RecordingChoice } from "./RecordingChoice";

/** Rows requested for a title search. */
const CATALOG_LIMIT = 30;
const pending = new Map<string, Promise<ArtistTrack[]>>();
const streams = new Map<string, Promise<CollectionTrack[]>>();
const artistCache = new Map<string, Promise<string[]>>();
const pendingNames = new Set<Promise<string[]>>();
async function suggestions(term: string, valid: () => boolean): Promise<string[]> {
  while (valid() && !artistCache.has(term) && pendingNames.size >= 2) await Promise.race(pendingNames);
  const cached = artistCache.get(term);
  if (cached) return cached;
  if (!valid()) return [];
  const request = hub.suggestMusicArtists(term).catch(() => {
    artistCache.delete(term);
    return [];
  });
  if (artistCache.size >= 64) artistCache.delete(artistCache.keys().next().value!);
  artistCache.set(term, request);
  pendingNames.add(request);
  void request.then(() => pendingNames.delete(request));
  return request;
}
async function audiusRows(term: string, valid: () => boolean) {
  while (valid() && streams.size >= 2 && !streams.has(term)) {
    await Promise.race(streams.values()).catch(() => undefined);
  }
  if (!valid()) return [];
  const task = streams.get(term) ?? hub.searchAudius(term).finally(() => streams.delete(term));
  streams.set(term, task);
  return (await task).map(track => ({ track, sources: [track], isrcs: [], popular: false }));
}
async function catalogRequest(term: string, edition: TrackSearchEdition, valid: () => boolean) {
  const key = JSON.stringify([term, edition]);
  while (valid()) {
    const active = pending.get(key);
    if (active) return active;
    if (pending.size < 2) {
      const request = hub.searchExternalCatalog(term, CATALOG_LIMIT, edition)
        .finally(() => pending.delete(key));
      pending.set(key, request);
      return request;
    }
    await Promise.race(pending.values()).catch(() => undefined);
  }
  return [];
}

/**
 * External catalogue results under the single search field of the music module.
 *
 * The module owns the query, the shell owns the request, the file and the
 * playback. The component is rendered by the host, so no module ever sees a
 * download link or a path.
 */
export function CatalogSearch({ query = "", edition = "standard", allowAudio = true, filter = "all" }: {
  filter?: "all" | "artist" | "track";
  query?: string;
  edition?: TrackSearchEdition;
  allowAudio?: boolean;
}) {
  const wave = useTrackWave();
  const { t } = useI18n();
  const { media, notify, navigate, route } = useHub();
  const [artists, setArtists] = useState<string[]>([]);
  const [rows, setRows] = useState<ArtistTrack[]>([]);
  const [searchedQuery, setSearchedQuery] = useState("");
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const request = useRef(0);
  const recentLikes = useRef<CollectionTrack[]>([]);
  const mounted = useRef(true);
  const hydration = useRef(Promise.resolve());

  useEffect(() => {
    mounted.current = true;
    let active = true;
    if (allowAudio) {
      restoreCatalogue();
      hydration.current = Promise.allSettled([hub.musicSearchHistory(), hub.musicSearchLibrary()]).then(([history, library]) => {
        if (!active) return;
        if (history.status === "fulfilled") rememberTracks(history.value.map(item => mediaRow(item.track)));
        if (library.status === "fulfilled") rememberTracks(library.value.map(mediaRow));
      });
    }
    return () => {
      active = false;
      mounted.current = false;
    };
  }, [allowAudio]);

  useEffect(() => {
    const value = query.trim();
    const id = ++request.current;
    const valid = () => mounted.current && request.current === id;
    const standard = edition === "standard";
    const ready = value.length >= 2 && queries(value).length > 0;
    const showTracks = filter !== "artist";
    const showArtists = filter !== "track";
    const applyLikes = (rows: ArtistTrack[]) => recentLikes.current.reduce(
      (current, update) => patchArtistLikes(current, update), rows);
    const initial = ready && allowAudio && showTracks ? applyLikes(findTracks(value)) : [];
    setArtists(ready && allowAudio && showArtists ? knownArtists(value) : []);
    setError(null);
    setRows(initial);
    setSearchedQuery(ready ? value : "");
    setLoading(ready);
    if (!ready) return;
    let current = initial;
    const publish = (next: ArtistTrack[], first = false) => {
      if (!valid()) return;
      current = applyLikes(mergeRows(first ? [...next, ...current] : [...current, ...next]));
      if (current.length) setError(null);
      setRows(current);
    };
    void hydration.current.then(() => {
      if (!valid() || !allowAudio) return;
      if (showArtists) setArtists(knownArtists(value));
      if (showTracks) publish(findTracks(value));
    });
    const extra = allowAudio && showTracks && value.length >= 3 ? window.setTimeout(() => {
      void audiusRows(value, valid).then(batch => {
        if (!valid()) return;
        const matches = findTracks(value, batch, false);
        rememberTracks(matches);
        publish(matches);
      }).catch(() => undefined);
    }, 550) : undefined;
    const timer = window.setTimeout(async () => {
      const [expanded, ...variants] = queries(value);
      const words = expanded.split(" ");
      const names = words[0].length >= 2 ? suggestions(showTracks ? words[0] : value, valid).then(list => {
        if (valid() && showArtists) setArtists(previous => artistMatches(value, [...previous, ...list]));
        return artistMatches(words[0], list);
      }).catch(() => []) : Promise.resolve([]);
      if (!showTracks) {
        await names;
        if (valid()) setLoading(false);
        return;
      }
      const local = allowAudio ? hub.queryLocalTracks({
        text: expanded.split(" ").sort((a,b) => b.length - a.length)[0],
        availability: "available", sort: "title", direction: "asc",
      }).then(({ tracks }) => {
        if (!valid()) return;
        const batch = localRows(tracks.slice(0, 500));
        rememberTracks(batch);
        publish(findTracks(value, batch, false));
      }).catch(() => undefined) : Promise.resolve();
      const fetchRows = async (term: string, broad = false) => {
        const batch = await catalogRequest(term, edition, valid);
        if (!valid()) return;
        if (standard && allowAudio) rememberTracks(batch);
        const ranked = findTracks(value, batch, false);
        publish(standard || broad ? ranked : batch, !standard);
      };
      try {
        await fetchRows(expanded === normalizeQuery(value) ? value : expanded);
        if (valid() && !current.length) {
          const [name] = await names;
          const fallback = name ?? (words.length > 1 ? words.sort((a,b) => b.length - a.length)[0] : variants[0]);
          if (valid() && fallback && normalizeQuery(fallback) !== expanded) await fetchRows(fallback, true);
        }
      } catch (err) {
        await local;
        if (valid() && !current.length) setError(errorMessage(err));
      } finally {
        await local;
        if (valid()) setLoading(false);
      }
    }, 280);
    return () => { window.clearTimeout(timer); window.clearTimeout(extra); request.current++; };
  }, [query, edition, allowAudio, filter]);

  const play = async (row: ArtistTrack) => {
    setBusy(true);
    try {
      const state = await hub.playArtistRows(rows, rows.indexOf(row));
      if (!mounted.current) return;
      if (state.error === "artist_audio_unavailable") {
        notify(t("artist.noAudio"), undefined, "error");
        return;
      }
      if (state.error) notify(state.error === "original_version_unavailable" ? t("player.originalUnavailable") : state.error, undefined, "error");
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBusy(false);
    }
  };

  const queue = async (track: CollectionTrack) => {
    setBusy(true);
    try {
      await hub.enqueueCollectionTracks([track]);
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBusy(false);
    }
  };

  const like = async (track: CollectionTrack) => {
    setBusy(true);
    try {
      const updated = await hub.setCollectionLike(track, !track.liked);
      setRows((current) => patchArtistLikes(current, updated));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBusy(false);
    }
  };

  useRecordingLike(useCallback((updated) => {
    recentLikes.current = [...recentLikes.current.slice(-31), updated];
    setRows((current) => patchArtistLikes(current, updated));
  }, []));

  const openFile = async (track: CollectionTrack) => {
    setBusy(true);
    try {
      await hub.openExternal(await hub.externalTrackLink(track, true));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBusy(false);
    }
  };

  const openPage = async (track: CollectionTrack) => {
    setBusy(true);
    try {
      await hub.openExternal(await hub.externalTrackLink(track, false));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBusy(false);
    }
  };

  const activeKey = media?.track
    ? collectionKey({ source: media.track.source ?? "yandex", id: media.track.id })
    : null;

  return (
    <section className="ui-panel catalog-panel">
      <div className="ui-panel-head">
        <span>{t("collection.catalog.title")}</span>
        <span className="ui-panel-sub">{t(edition === "uncensored" ? "collection.catalog.uncensoredNote" : "collection.catalog.note")}</span>
      </div>
      <div className="ui-panel-body">
        {artists.length > 0 && <div className="row">{artists.map(artist =>
          <button type="button" className="btn" key={artist}
            onClick={() => navigate({ name: "artist", artist, back: route.name === "artist" ? route.back : route, backLabel: "search" })}>
            {artist}
          </button>)}</div>}
        {loading ? (
          <div className="collection-page-status mono-sm faint">
            {t("collection.catalog.searching")}
          </div>
        ) : null}
        {error ? <div className="ui-empty tone-err">{error}</div> : null}
        {wave.building ? <p role="status" className="mono-sm faint">{t("player.trackWaveBuilding")}</p> : null}
        {!loading && !error && !searchedQuery ? (
          <div className="ui-empty">{t("collection.catalog.prompt")}</div>
        ) : null}
        {!loading && !error && searchedQuery && !artists.length && rows.length === 0 ? (
          <div className="ui-empty">
            {t(edition === "uncensored" ? "collection.catalog.uncensoredEmpty" : "collection.catalog.empty", { query: searchedQuery })}
          </div>
        ) : null}
        {rows.length > 0 ? (
          <>
            <p className="collection-note mono-sm faint">
              {t("collection.catalog.found", {
                count: rows.length,
                query: searchedQuery,
              })}
            </p>
            <div className="track-list">
              {rows.map((row) => {
                const track = row.track;
                return (
                <TrackRow
                  key={collectionKey(track)}
                  track={track}
                  active={row.sources.some((source) => activeKey === collectionKey(source))}
                   busy={busy || wave.building || !allowAudio}
                  onPlay={() => void play(row)}
                  onQueue={(item) => void queue(item)}
                   onLike={(item) => void like(item)}
                   onWave={wave.start}
                   extras={
                    <>
                       {allowAudio && <RecordingChoice row={row} />}
                       {["hitmoz", "drivemusic"].includes(track.source) && <>
                      <button
                        type="button"
                        className="track-menu-item"
                        onClick={() => void openFile(track)}
                         disabled={busy || !allowAudio}
                      >
                        {t("collection.catalog.download")}
                       </button>
                       <button
                        type="button"
                        className="track-menu-item"
                        onClick={() => void openPage(track)}
                        disabled={busy}
                      >
                         {t("collection.catalog.openPage")}
                       </button>
                       </>}
                    </>
                  }
                />
                );
              })}
            </div>
          </>
        ) : null}
      </div>
    </section>
  );
}
