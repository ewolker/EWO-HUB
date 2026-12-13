import { useCallback, useEffect, useRef, useState } from "react";

import { useI18n } from "../i18n";
import { hub } from "../lib/ipc";
import type { CollectionTrack } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";
import { collectionKey, TrackRow } from "./TrackRow";

/** Rows requested for a title search. */
const CATALOG_LIMIT = 30;

/**
 * HitMoz results under the single search field of the music module.
 *
 * The module owns the query, the shell owns the request, the file and the
 * playback. The component is rendered by the host, so no module ever sees a
 * download link or a path.
 */
export function CatalogSearch({ query = "" }: { query?: string }) {
  const { t } = useI18n();
  const { media, notify } = useHub();
  const [tracks, setTracks] = useState<CollectionTrack[]>([]);
  const [searchedQuery, setSearchedQuery] = useState("");
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const request = useRef(0);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const search = useCallback(async (value: string) => {
    const trimmed = value.trim();
    if (!trimmed) return;
    const id = ++request.current;
    setLoading(true);
    setError(null);
    try {
      const rows = await hub.searchHitmoz(trimmed, "title", CATALOG_LIMIT);
      if (!mounted.current || id !== request.current) return;
      setTracks(rows);
      setSearchedQuery(trimmed);
    } catch (err) {
      if (!mounted.current || id !== request.current) return;
      setTracks([]);
      setError(errorMessage(err));
    } finally {
      if (mounted.current && id === request.current) setLoading(false);
    }
  }, []);

  // The query of the module search field is the query of the catalogue. A
  // new search overwrites the previous list; there is no second input.
  useEffect(() => {
    if (query.trim()) void search(query);
  }, [query, search]);

  const play = async (track: CollectionTrack) => {
    setBusy(true);
    try {
      const index = tracks.findIndex((item) => collectionKey(item) === collectionKey(track));
      await hub.playCollectionTracks(index >= 0 ? tracks : [track], index >= 0 ? index : 0);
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
      setTracks((current) =>
        current.map((item) =>
          collectionKey(item) === collectionKey(updated)
            ? { ...item, liked: updated.liked }
            : item,
        ),
      );
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBusy(false);
    }
  };

  const openFile = async (track: CollectionTrack) => {
    setBusy(true);
    try {
      await hub.openExternal(await hub.hitmozDownload(track.id));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBusy(false);
    }
  };

  const openPage = async (track: CollectionTrack) => {
    setBusy(true);
    try {
      await hub.openExternal(await hub.hitmozPage(track.id));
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
        <span className="ui-panel-sub">{t("collection.catalog.note")}</span>
      </div>
      <div className="ui-panel-body">
        {loading ? (
          <div className="collection-page-status mono-sm faint">
            {t("collection.catalog.searching")}
          </div>
        ) : null}
        {error ? <div className="ui-empty tone-err">{error}</div> : null}
        {!loading && !error && searchedQuery && tracks.length === 0 ? (
          <div className="ui-empty">
            {t("collection.catalog.empty", { query: searchedQuery })}
          </div>
        ) : null}
        {tracks.length > 0 ? (
          <>
            <p className="collection-note mono-sm faint">
              {t("collection.catalog.found", {
                count: tracks.length,
                query: searchedQuery,
              })}
            </p>
            <div className="track-list">
              {tracks.map((track) => (
                <TrackRow
                  key={collectionKey(track)}
                  track={track}
                  active={activeKey === collectionKey(track)}
                  busy={busy || loading}
                  onPlay={(item) => void play(item)}
                  onQueue={(item) => void queue(item)}
                  onLike={(item) => void like(item)}
                  extras={
                    <>
                      <button
                        type="button"
                        className="track-menu-item"
                        onClick={() => void openFile(track)}
                        disabled={busy}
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
                    </>
                  }
                />
              ))}
            </div>
          </>
        ) : null}
      </div>
    </section>
  );
}
