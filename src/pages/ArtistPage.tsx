import { useCallback, useEffect, useRef, useState } from "react";

import { EditionToggle } from "../components/EditionToggle";
import { RecordingChoice } from "../components/RecordingChoice";
import { CatalogSearch } from "../components/CatalogSearch";
import { normalize, rememberTracks } from "../lib/catalog-index";
import { MusicCover } from "../components/MusicCover";
import { collectionKey, TrackMenu, TrackMenuItems } from "../components/TrackRow";
import { Icon } from "../components/Icon";
import { canStartTrackWave, useTrackWave } from "../lib/use-track-wave";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { formatDuration } from "../lib/format";
import { hub } from "../lib/ipc";
import { patchArtistLikes, sameRecording, useRecordingLike } from "../lib/recording-like";
import type { ArtistPageData, ArtistTrack, CollectionTrack, FavoriteArtist } from "../lib/types";
import { errorMessage, useHub, type Route } from "../state/app-state";

const sections = ["tracks", "albums"] as const;
const filters = ["all", "popular", "yandex", "other", "audio"] as const;
type ArtistAlbum = ArtistPageData["albums"][number];

function sourceLabel(source: string): StringKey {
  switch (source) {
    case "yandex": return "collection.source.yandex";
    case "hitmoz": return "collection.source.hitmoz";
    case "drivemusic": return "collection.source.drivemusic";
    case "fkcensor": return "collection.source.fkcensor";
    case "liberty": return "collection.source.liberty";
    case "local": return "collection.source.local";
    case "musicbrainz": return "artist.musicbrainz";
    case "genius": return "artist.genius";
    case "deezer": return "artist.deezer";
    default: return "collection.source.external";
  }
}

export default function ArtistPage({ route }: { route: Extract<Route, { name: "artist" }> }) {
  const { t } = useI18n();
  const { media, navigate, notify, edition, toggleEdition } = useHub();
  const wave = useTrackWave();
  const [page, setPage] = useState<ArtistPageData | null>(null);
  const [section, setSection] = useState<(typeof sections)[number] | "search">("tracks");
  const [filter, setFilter] = useState<(typeof filters)[number]>("all");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [pages, setPages] = useState(1);
  const [retry, setRetry] = useState(0);
  const [pending, setPending] = useState<string | null>(null);
  const [resolved, setResolved] = useState<Record<string, CollectionTrack | null>>({});
  const [draft, setDraft] = useState("");
  const [query, setQuery] = useState("");
  const [album, setAlbum] = useState<ArtistAlbum | null>(null);
  const [albumRows, setAlbumRows] = useState<ArtistTrack[] | null>(null);
  const [albumError, setAlbumError] = useState(false);
  const [albumRetry, setAlbumRetry] = useState(0);
  const patchLike = useCallback((updated: CollectionTrack) => {
    setPage((current) => current && { ...current, tracks: patchArtistLikes(current.tracks, updated) });
    setAlbumRows((current) => current && patchArtistLikes(current, updated));
  }, []);
  useRecordingLike(patchLike);
  const toggleLike = async (row: ArtistTrack) => {
    const track = row.sources.find((source) => source.source === "yandex" && sameRecording(source, row.track)) ?? row.track;
    try {
      patchLike(await hub.setCollectionLike(track, !row.track.liked));
    } catch (error) {
      notify(errorMessage(error), undefined, "error");
    }
  };
  const [releases, setReleases] = useState<{ artist: string; albums: ArtistAlbum[] }>();
  const artistName = page?.name;
  useEffect(() => {
    if (section !== "albums" || !artistName || releases?.artist === artistName) return;
    let active = true;
    void hub.musicReleases(artistName).then(albums => {
      if (active) setReleases({ artist: artistName, albums });
    }).catch(() => undefined);
    return () => { active = false; };
  }, [artistName, section, releases]);
  const albums = [...(page?.albums ?? [])];
  if (section === "albums" && releases && releases.artist === artistName) {
    for (const extra of releases.albums) {
      const i = albums.findIndex(a => normalize(a.title) === normalize(extra.title) && (!a.year || !extra.year || a.year === extra.year));
      if (i < 0) albums.push(extra);
      else if (!albums[i].coverUrl) albums[i] = { ...albums[i], coverUrl: extra.coverUrl };
    }
  }
  const [favorites, setFavorites] = useState<FavoriteArtist[] | null>(null);
  const [savingFavorite, setSavingFavorite] = useState(false);
  const [buildingArtistWave, setBuildingArtistWave] = useState(false);
  const playbackRequest = useRef(0);
  const backButton = useRef<HTMLButtonElement | null>(null);
  useEffect(() => () => { playbackRequest.current += 1; }, []);
  useEffect(() => { backButton.current?.focus({ preventScroll: true }); }, []);

  useEffect(() => { setResolved({}); }, [edition]);

  useEffect(() => {
    let active = true;
    void hub.favoriteArtists().then((items) => {
      if (active) setFavorites(items);
    }).catch((err) => { if (active) notify(errorMessage(err), undefined, "error"); });
    return () => { active = false; };
  }, [notify]);

  useEffect(() => {
    let current = true;
    setLoading(true);
    setError(null);
    void hub.artistPage(route.artist, route.yandexId, pages, route.musicbrainzId).then((next) => {
      if (current) {
        rememberTracks(next.tracks);
        setPage(next);
      }
    }).catch((err) => {
      if (current) setError(errorMessage(err));
    }).finally(() => {
      if (current) setLoading(false);
    });
    return () => { current = false; };
  }, [route.artist, route.yandexId, route.musicbrainzId, pages, retry]);

  useEffect(() => {
    if (!album) return;
    let current = true;
    setAlbumRows(null);
    setAlbumError(false);
    void hub.artistAlbumTracks(album).then((rows) => {
      if (current) {
        const enriched = rows.map(row => ({ ...row, track: { ...row.track,
          album: row.track.album ?? album.title, coverUrl: row.track.coverUrl ?? album.coverUrl } }));
        rememberTracks(enriched);
        setAlbumRows(enriched);
      }
    }).catch(() => {
      if (current) setAlbumError(true);
    });
    return () => { current = false; };
  }, [album, albumRetry]);

  const search = (track: CollectionTrack) => {
    const value = [...track.artists, track.title].join(" ");
    setDraft(value);
    setQuery(value);
    setSection("search");
  };

  const play = async (row: ArtistTrack, index: number) => {
    const request = ++playbackRequest.current;
    const key = collectionKey(row.track);
    setPending(`${index}:${key}`);
    try {
      const state = await hub.playArtistRows(visibleTracks, index);
      if (request !== playbackRequest.current) return;
      if (state.error === "artist_audio_unavailable") {
        setResolved((results) => ({ ...results, [key]: null }));
        return;
      }
      if (state.error === "original_version_unavailable") {
        notify(t("player.originalUnavailable"), { label: t("player.playStandard"), run: () => {
          void (async () => {
            if (request !== playbackRequest.current) return;
            if (await hub.musicEdition() === "uncensored") await toggleEdition();
            if (request === playbackRequest.current && await hub.musicEdition() === "standard") await play(row, index);
          })().catch((err) => notify(errorMessage(err), undefined, "error"));
        } }, "error");
        return;
      }
      if (state.error) throw new Error(state.error);
      if (state.track) {
        const track = { ...state.track, source: state.track.source ?? "yandex", available: true, liked: Boolean(state.track.liked) };
        setResolved((results) => ({ ...results, [key]: track }));
      }
    } catch (err) {
      if (request === playbackRequest.current) {
        notify(errorMessage(err), { label: t("artist.search"), run: () => {
          if (request === playbackRequest.current) search(row.track);
        } }, "error");
      }
    } finally {
      if (request === playbackRequest.current) setPending(null);
    }
  };

  const tracks = (page?.tracks ?? []).filter((row) => {
    if (filter === "popular") return row.popular;
    if (filter === "all") return true;
    if (filter === "yandex") return row.sources.some((track) => track.source === filter);
    if (filter === "other") return row.sources.some((track) => track.source !== "yandex");
    const result = resolved[collectionKey(row.track)];
    return result === undefined
      ? row.sources.some((track) => track.available && ["local", "yandex", "fkcensor", "liberty"].includes(track.source))
      : result !== null;
  });
  const showingAlbum = section === "albums" && album !== null;
  const artistTracksBySource = new Map<string, ArtistTrack>();
  if (showingAlbum) {
    for (const row of page?.tracks ?? []) {
      for (const source of row.sources) artistTracksBySource.set(collectionKey(source), row);
    }
  }
  const visibleTracks = (showingAlbum ? albumRows ?? [] : tracks).map((row) => {
    const related = new Set(row.sources.flatMap((source) => {
      const known = artistTracksBySource.get(collectionKey(source));
      return known ? [known] : [];
    }));
    const known = related.size === 1 ? related.values().next().value : undefined;
    return known ? {
      ...row,
      sources: [...new Map([...known.sources, ...row.sources].map((source) => [collectionKey(source), source])).values()],
    } : row;
  });
  const activeRows = visibleTracks.flatMap((row, index) => {
    if (!media?.track) return [];
    const result = resolved[collectionKey(row.track)];
    const matches = media.artistOrigin
      ? row.track.source === media.artistOrigin.source && row.track.id === media.artistOrigin.trackId
      : [...row.sources, ...(result ? [result] : [])].some((item) =>
        item.id === media.track?.id && item.source === (media.track.source ?? "yandex"));
    return matches ? [index] : [];
  });
  const activeIndex = media && activeRows.includes(media.index) ? media.index : activeRows[0];
  useEffect(() => {
    if (!showingAlbum) return;
    const back = (event: Event) => {
      event.preventDefault();
      setAlbum(null);
    };
    window.addEventListener("hub://artist-back", back);
    return () => window.removeEventListener("hub://artist-back", back);
  }, [showingAlbum]);
  const openExternal = (url: string) => void hub.openExternal(url).catch((err) => notify(errorMessage(err)));
  const yandexId = route.yandexId ?? page?.yandexId;
  const musicbrainzId = route.musicbrainzId ?? page?.musicbrainzId;
  const artistKey: FavoriteArtist["key"] | undefined = yandexId ? { source: "yandex", id: yandexId }
    : musicbrainzId ? { source: "musicbrainz", id: musicbrainzId } : undefined;
  const name = page?.name || route.artist;
  const favorite = favorites?.some(({ key }) => key.source === artistKey?.source && key.id === artistKey.id) ?? false;
  const toggleFavorite = async (key: FavoriteArtist["key"]) => {
    setSavingFavorite(true);
    try {
      setFavorites(await hub.setFavoriteArtist({ key, name }, !favorite));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setSavingFavorite(false);
    }
  };
  const shareArtist = async (key: FavoriteArtist["key"]) => {
    try {
      const id = encodeURIComponent(key.id);
      await navigator.clipboard.writeText(key.source === "yandex" ? `https://music.yandex.ru/artist/${id}` : `https://musicbrainz.org/artist/${id}`);
      notify(t("collection.linkCopied"));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    }
  };
  const startArtistWave = async (key: FavoriteArtist["key"]) => {
    setBuildingArtistWave(true);
    try {
      const result = await hub.startArtistWave({ key, name });
      if (result.error) {
        notify(t(result.error === "track_wave_empty" ? "artist.waveEmpty" : "player.trackWaveError"), undefined, "error");
      } else if (result.waveArtist?.key.source === key.source && result.waveArtist.key.id === key.id) {
        navigate({ name: "module", id: "yandex.music", action: "tab:wave" });
      }
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBuildingArtistWave(false);
    }
  };

  return (
    <div className="page">
      <div className="music-header">
      <button ref={backButton} type="button" className="btn crumb-with-icon page-back" onClick={() => showingAlbum ? setAlbum(null) : navigate(route.back)}>
        <Icon name="back" className="icon-sm" />
        {t(showingAlbum ? "artist.backToAlbums" : route.backLabel === "search" ? "artist.backToSearch" : route.backLabel === "collection" ? "artist.backToCollection" : route.backLabel === "wave" ? "artist.backToWave" : "module.back")}
      </button>
      <EditionToggle />
      </div>
      <section className="ui-hero">
        {page?.coverUrl ? <img className="ui-hero-cover" src={page.coverUrl} alt="" /> : null}
        <div className="ui-hero-body">
          <div className="ui-hero-kicker">{t("artist.title")}</div>
          <h1 className="ui-hero-title">{page?.name || route.artist || t("artist.title")}</h1>
          <div className="ui-hero-sub">{t("artist.all")}</div>
          <div className="ui-hero-actions">
            {page?.yandexId ? <button className="btn" type="button" onClick={() => openExternal(`https://music.yandex.ru/artist/${encodeURIComponent(page.yandexId ?? "")}`)}>{t("collection.source.yandex")}</button> : null}
            {page?.musicbrainzId ? <button className="btn" type="button" onClick={() => openExternal(`https://musicbrainz.org/artist/${encodeURIComponent(page.musicbrainzId ?? "")}`)}>{t("artist.musicbrainz")}</button> : null}
            {artistKey ? <TrackMenu label={t("collection.actions")}>
              {name ? <button type="button" className="track-menu-item" disabled={savingFavorite || favorites === null} onClick={() => void toggleFavorite(artistKey)}>
                {t(favorite ? "artist.unfavorite" : "artist.favorite")}
              </button> : null}
              {name ? <button type="button" className="track-menu-item" disabled={buildingArtistWave || wave.building} onClick={() => void startArtistWave(artistKey)}>
                {t("artist.wave")}
              </button> : null}
              <button type="button" className="track-menu-item" onClick={() => void shareArtist(artistKey)}>{t("collection.copyLink")}</button>
            </TrackMenu> : null}
          </div>
        </div>
      </section>
      {loading ? <p role="status" className="mono-sm faint">{t("artist.loading")}</p> : null}
      {wave.building || buildingArtistWave ? <p role="status" className="mono-sm faint">{t("player.trackWaveBuilding")}</p> : null}
      {error ? <div className="ui-empty tone-err">{error} <button type="button" className="btn" onClick={() => setRetry(retry + 1)}>{t("artist.retry")}</button></div> : null}
      {page?.failedSources.length ? (
        <p className="mono-sm faint">
          {t("artist.partial", { sources: page.failedSources.map((source) => t(sourceLabel(source))).join(", ") })}{" "}
          <button type="button" className="btn" disabled={loading} onClick={() => setRetry(retry + 1)}>{t("artist.retry")}</button>
        </p>
      ) : null}
      {page ? (
        <div className="ui-tabs collection-tabs" aria-label={t("artist.title")}>
          {sections.map((item) => (
            <button key={item} type="button" className={`ui-tab${section === item ? " active" : ""}`} aria-pressed={section === item} onClick={() => setSection(item)}>{t(`artist.${item}`)}</button>
          ))}
          {section === "search" ? <span className="ui-tab active">{t("artist.search")}</span> : null}
        </div>
      ) : null}
      {section === "search" ? (
        <>
          <form className="ui-tabs collection-tabs" onSubmit={(event) => { event.preventDefault(); setQuery(draft.trim()); }}>
            <input className="input grow" aria-label={t("artist.search")} value={draft} onChange={(event) => setDraft(event.target.value)} />
            <button type="submit" className="btn" disabled={!draft.trim()}>{t("artist.search")}</button>
          </form>
          {query || draft ? <CatalogSearch key={edition} query={draft} edition={edition ?? undefined} /> : null}
        </>
      ) : null}
      {page && section === "albums" && !album ? (
        <div className="ui-shelf-track">
          {albums.length ? albums.map((album) => (
            <div key={`${album.source}:${album.id}`} className="ui-shelf-item">
              <button className="ui-card" type="button" onClick={() => setAlbum(album)}>
                <span className="ui-card-cover"><MusicCover kind="ui-card" url={album.coverUrl} title={album.title} /></span>
                <span className="ui-card-title">{album.title}</span>
                <span className="ui-card-sub">{[t(sourceLabel(album.source)), album.source === "fkcensor" && t("artist.recovered"), album.geniusId && t("artist.genius"), album.year].filter(Boolean).join(" · ")}</span>
              </button>
            </div>
          )) : <p className="ui-empty">{t("artist.empty")}</p>}
        </div>
      ) : null}
      {page && (section === "tracks" || showingAlbum) ? (
        <section className="ui-panel">
          {showingAlbum ? (
            <div className="ui-panel-head">
              <h2>{album.title}</h2>
            </div>
          ) : (
            <div className="panel-head">
              <select className="select" aria-label={t("artist.filter")} value={filter}
                onChange={(event) => setFilter(filters.find((item) => item === event.target.value) ?? "all")}>
                {filters.map((item) => <option key={item} value={item}>{t(`artist.${item}`)}</option>)}
              </select>
            </div>
          )}
          <div className="ui-panel-body">
            {showingAlbum && albumError ? (
              <div role="alert" className="ui-empty tone-err">
                {t("artist.albumError")} <button type="button" className="btn" onClick={() => setAlbumRetry(albumRetry + 1)}>{t("artist.retry")}</button>
              </div>
            ) : null}
            {showingAlbum && !albumRows && !albumError ? <p role="status" className="ui-empty">{t("artist.albumLoading")}</p> : null}
            {visibleTracks.length === 0 && (!showingAlbum || albumRows) ? <p className="ui-empty">{t(showingAlbum ? "artist.albumEmpty" : "artist.empty")}</p> : null}
            {visibleTracks.map((row, index) => {
              const track = row.track;
              const key = collectionKey(track);
               const result = resolved[key];
               const waveTrack = [result, ...row.sources, track].find((candidate) => candidate && canStartTrackWave(candidate));
              const sources = new Set([...row.sources.map((item) => item.source), ...(result ? [result.source] : [])]);
              const unknown = result === undefined && !row.sources.some((item) => item.available && item.source !== "hitmoz" && item.source !== "drivemusic");
              const searchOnly = edition === "standard" && track.source !== "genius" && !track.durationMs && !row.sources.some((item) => item.available);
              const active = index === activeIndex;
              const resolving = pending === `${index}:${key}`;
              return (
                <div className={`ui-track${active ? " active" : ""}`} key={`${index}:${key}`}>
                  <button type="button" className="ui-track-main" disabled={resolving} onClick={() => result === null || searchOnly ? search(track) : void play(row, index)}>
                    <span className="ui-track-index" aria-hidden="true">{active ? ">" : index + 1}</span>
                    <MusicCover kind="ui-track" url={track.coverUrl} title={track.title} />
                    <span className="ui-track-text">
                      <span className="ui-track-title">{track.title}{track.version ? ` (${track.version})` : ""}</span>
                      <span className="ui-track-sub" title={track.artists.join(", ")}>{[track.artists.join(", "), ...Array.from(sources, (source) => t(sourceLabel(source)))].join(" · ")}</span>
                    </span>
                    <span className="ui-track-note">{resolving ? t("artist.resolving") : result === null ? t("artist.noAudio") : searchOnly ? t("artist.search") : unknown ? t("artist.findAudio") : t("player.play")}</span>
                    {track.durationMs ? <span className="ui-track-note">{formatDuration(track.durationMs)}</span> : null}
                  </button>
                   {result === null ? <button type="button" className="btn" onClick={() => search(track)}>{t("artist.search")}</button> : null}
                   <TrackMenu label={t("collection.actions")}>
                      <TrackMenuItems track={result ?? track} like={() => void toggleLike(row)} liked={track.liked} play={result !== null && !searchOnly ? () => void play(row, index) : undefined}
                       wave={waveTrack ? () => void wave.start(waveTrack) : undefined} disabled={wave.building || resolving}>
                       <RecordingChoice row={row} />
                       <button type="button" className="track-menu-item" onClick={() => search(track)}>{t("artist.search")}</button>
                     </TrackMenuItems>
                   </TrackMenu>
                </div>
              );
            })}
            {section === "tracks" && page.moreRecordings ? <button type="button" className="btn" disabled={loading} onClick={() => setPages(pages + 1)}>{t("artist.more")}</button> : null}
          </div>
        </section>
      ) : null}
    </div>
  );
}
