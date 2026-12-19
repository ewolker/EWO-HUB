import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import { streamRefreshRequest } from "./track-key";
import { preferredRows } from "./recording-choice";
import type {
  AppInfo,
  ArtistPageData,
  ArtistTrack,
  CatalogItem,
  CollectionPlaylist,
  CollectionLikesPage,
  CollectionSnapshot,
  CollectionTrack,
  CoreEvent,
  FavoriteArtist,
  Diagnostics,
  LocalImportResult,
  LocalPlaylist,
  LocalQuery,
  LocalQueryResult,
  LocalRelinkPreview,
  LocalRelinkResult,
  LocalRoot,
  LocalRootsResult,
  LocalScanProgress,
  LocalScanResult,
  LocalTrack,
  LocalTrackMetadata,
  LogEntry,
  MediaState,
  MediaTrack,
  ModuleInfo,
  ModulePackagePreview,
  ModuleView,
  PermissionSpec,
  Settings,
  SystemMetrics,
  TrackLyrics,
  TrackSearchEdition,
  TrackTimedLyrics,
  ThemeMeta,
  CustomTheme,
} from "./types";

/** Typed bridge to the Rust core. */
export const hub = {
  appInfo: () => invoke<AppInfo>("get_app_info"),
  settings: () => invoke<Settings>("get_settings"),
  updateSettings: (settings: Settings) => invoke<Settings>("update_settings", { settings }),
  permissionsCatalog: () => invoke<PermissionSpec[]>("get_permissions_catalog"),
  modules: () => invoke<ModuleInfo[]>("list_modules"),
  describe: (id: string) => invoke<ModuleView>("describe_module", { id }),
  dispatch: (id: string, event: unknown) => invoke<ModuleView>("dispatch_module_event", { id, event }),
  activate: (id: string) => invoke<ModuleView>("activate_module", { id }),
  deactivate: (id: string) => invoke<void>("deactivate_module", { id }),
  install: (path: string) => invoke<ModuleInfo>("install_module", { path }),
  inspectPackage: (path: string) =>
    invoke<ModulePackagePreview>("inspect_module_package", { path }),
  installPackage: (path: string) => invoke<ModuleInfo>("install_module_package", { path }),
  uninstall: (id: string) => invoke<void>("uninstall_module", { id }),
  setEnabled: (id: string, enabled: boolean) => invoke<ModuleInfo>("set_module_enabled", { id, enabled }),
  setPermission: (id: string, permission: string, granted: boolean) =>
    invoke<ModuleInfo>("set_module_permission", { id, permission, granted }),
  mediaState: () => invoke<MediaState>("get_media_state"),
  musicEdition: () => invoke<TrackSearchEdition>("get_music_edition"),
  setMusicEdition: (edition: TrackSearchEdition) => invoke<TrackSearchEdition>("set_music_edition", { edition }),
  controlMedia: (action: string, playedSeconds?: number, playbackId?: number) =>
    invoke<MediaState>("control_media", { action, playedSeconds, playbackId }),
  startTrackWave: (track: MediaTrack) => invoke<MediaState>("start_track_wave", { track }),
  startArtistWave: (artist: FavoriteArtist) => invoke<MediaState>("start_artist_wave", { artist }),
  setQueueDislike: (track: MediaTrack, disliked: boolean) =>
    invoke<MediaState>("set_queue_dislike", { key: { source: track.source ?? "yandex", trackId: track.id }, disliked }),
  /** Resolves a fresh link for the current track, used by playback recovery. */
  refreshMediaStream: (trackId: string, source?: string) =>
    invoke<MediaState>("refresh_media_stream", streamRefreshRequest(trackId, source)),
  restoreQueue: (revision: number) =>
    invoke<MediaState>("restore_queue", { revision }),
  localTracks: () => invoke<LocalTrack[]>("list_local_tracks"),
  queryLocalTracks: (query: LocalQuery) =>
    invoke<LocalQueryResult>("query_local_tracks", { query }),
  /** Opens the native picker and imports the selection. */
  importLocalTracks: () => invoke<LocalImportResult>("import_local_tracks"),
  localTrack: (id: string) => invoke<LocalTrack>("get_local_track", { id }),
  localRoots: () => invoke<LocalRoot[]>("list_local_roots"),
  addLocalRoot: () => invoke<LocalRootsResult>("add_local_root"),
  removeLocalRoot: (id: string) => invoke<LocalRoot[]>("remove_local_root", { id }),
  scanLocalMusic: (roots: string[]) => invoke<LocalScanResult>("scan_local_music", { roots }),
  cancelLocalScan: () => invoke<boolean>("cancel_local_scan"),
  updateLocalMetadata: (id: string, metadata: LocalTrackMetadata) =>
    invoke<LocalTrack>("update_local_metadata", { id, metadata }),
  resetLocalMetadata: (id: string) => invoke<LocalTrack>("reset_local_metadata", { id }),
  musicCollection: () => invoke<CollectionSnapshot>("get_music_collection"),
  musicCollectionLikedPage: (cursor: string, limit = 100) =>
    invoke<CollectionLikesPage>("get_music_collection_liked_page", { cursor, limit }),
  /** Searches the external catalogue of whole recordings. */
  searchHitmoz: (query: string, mode: "title" | "artist" = "title", limit = 30) =>
    invoke<CollectionTrack[]>("search_hitmoz", { query, mode, limit }),
  suggestMusicArtists: (query: string) => invoke<string[]>("suggest_music_artists", { query }),
  musicReleases: (artist: string) => invoke<ArtistPageData["albums"]>("music_releases", { artist }),
  musicSearchHistory: () => invoke<{ track: MediaTrack }[]>("music_search_history"),
  musicSearchLibrary: () => invoke<CollectionTrack[]>("music_search_library"),
  searchAudius: (query: string) => invoke<CollectionTrack[]>("search_audius", { query }),
  searchExternalCatalog: (query: string, limit: number, edition: TrackSearchEdition = "standard") =>
    invoke<ArtistTrack[]>("search_external_catalog", { query, limit, edition }),
  externalTrackLink: (track: Pick<CollectionTrack, "source" | "id">, download: boolean) =>
    invoke<string>("get_external_track_link", { source: track.source, id: track.id, download }),
  artistPage: (name: string, yandexId: string | undefined, pages: number, musicbrainzId?: string) =>
    invoke<ArtistPageData>("get_artist_page", { name, yandexId, pages, musicbrainzId }),
  favoriteArtists: () => invoke<FavoriteArtist[]>("list_favorite_artists"),
  exportLocalTrack: (id: string) => invoke<boolean>("export_local_track", { id }),
  setFavoriteArtist: (artist: FavoriteArtist, favorite: boolean) =>
    invoke<FavoriteArtist[]>("set_favorite_artist", { artist, favorite }),
  artistAlbumTracks: (album: ArtistPageData["albums"][number]) =>
    invoke<ArtistTrack[]>("get_artist_album_tracks", {
      source: album.source, id: album.id, geniusId: album.geniusId, title: album.title, year: album.year, artist: album.artist,
    }),
  playArtistRows: (rows: ArtistTrack[], index: number) =>
    invoke<MediaState>("play_artist_rows", { rows: preferredRows(rows), index }),
  resolveArtistTrack: (row: ArtistTrack) =>
    invoke<CollectionTrack | null>("resolve_artist_track", { row }),
  /** The direct link to the whole recording of an external track. */
  hitmozDownload: (id: string) => invoke<string>("get_hitmoz_download", { id }),
  /** The page of an external track on the site of the catalogue. */
  hitmozPage: (id: string) => invoke<string>("get_hitmoz_page", { id }),
  setCollectionLike: (track: CollectionTrack, liked: boolean) =>
    invoke<CollectionTrack>("set_collection_like", { track, liked }),
  setCollectionRecording: (track: CollectionTrack, choice: { source: string; trackId: string } | null) =>
    invoke<CollectionTrack>("set_collection_recording", { track, choice }),
  automaticCollectionRecording: (track: CollectionTrack) =>
    invoke<NonNullable<CollectionTrack["savedRecording"]>>("automatic_collection_recording", { track }),
  playCollectionTracks: (tracks: CollectionTrack[], index: number) =>
    invoke<MediaState>("play_collection_tracks", { tracks, index }),
  enqueueCollectionTracks: (tracks: CollectionTrack[]) =>
    invoke<MediaState>("enqueue_collection_tracks", { tracks }),
  createCollectionPlaylist: (name: string) =>
    invoke<CollectionPlaylist[]>("create_collection_playlist", { name }),
  renameCollectionPlaylist: (id: string, name: string) =>
    invoke<CollectionPlaylist[]>("rename_collection_playlist", { id, name }),
  deleteCollectionPlaylist: (id: string) =>
    invoke<CollectionPlaylist[]>("delete_collection_playlist", { id }),
  addCollectionPlaylistTrack: (playlistId: string, track: CollectionTrack) =>
    invoke<CollectionPlaylist[]>("add_collection_playlist_track", { playlistId, track }),
  removeCollectionPlaylistTrack: (playlistId: string, index: number) =>
    invoke<CollectionPlaylist[]>("remove_collection_playlist_track", { playlistId, index }),
  moveCollectionPlaylistTrack: (playlistId: string, from: number, to: number) =>
    invoke<CollectionPlaylist[]>("move_collection_playlist_track", { playlistId, from, to }),
  playCollectionPlaylist: (id: string) =>
    invoke<MediaState>("play_collection_playlist", { id }),
  enqueueCollectionPlaylist: (id: string) =>
    invoke<MediaState>("enqueue_collection_playlist", { id }),
  localPlaylists: () => invoke<LocalPlaylist[]>("list_local_playlists"),
  createLocalPlaylist: (name: string) =>
    invoke<LocalPlaylist[]>("create_local_playlist", { name }),
  renameLocalPlaylist: (id: string, name: string) =>
    invoke<LocalPlaylist[]>("rename_local_playlist", { id, name }),
  deleteLocalPlaylist: (id: string) =>
    invoke<LocalPlaylist[]>("delete_local_playlist", { id }),
  addLocalPlaylistTrack: (playlistId: string, trackId: string) =>
    invoke<LocalPlaylist[]>("add_local_playlist_track", { playlistId, trackId }),
  removeLocalPlaylistTrack: (playlistId: string, index: number) =>
    invoke<LocalPlaylist[]>("remove_local_playlist_track", { playlistId, index }),
  moveLocalPlaylistTrack: (playlistId: string, from: number, to: number) =>
    invoke<LocalPlaylist[]>("move_local_playlist_track", { playlistId, from, to }),
  playLocalPlaylist: (id: string) => invoke<MediaState>("play_local_playlist", { id }),
  queueLocalPlaylist: (id: string) => invoke<MediaState>("queue_local_playlist", { id }),
  chooseLocalReplacement: (id: string) =>
    invoke<LocalRelinkPreview | null>("choose_local_replacement", { id }),
  confirmLocalRelink: (id: string, accepted: boolean) =>
    invoke<LocalRelinkResult>("confirm_local_relink", { id, accepted }),
  cancelLocalRelink: () => invoke<void>("cancel_local_relink"),
  removeLocalTrack: (id: string) => invoke<LocalTrack[]>("remove_local_track", { id }),
  playLocalTrack: (id: string) => invoke<MediaState>("play_local_track", { id }),
  queueLocalTrack: (id: string) => invoke<MediaState>("queue_local_track", { id }),
  trackLyrics: (
    trackId: string,
    title: string,
    artist: string,
    album?: string | null,
    durationMs?: number | null,
    source?: string | null,
  ) =>
    invoke<TrackLyrics>("get_track_lyrics", {
      trackId,
      title,
      artist,
      album: album ?? null,
      durationMs: durationMs ?? null,
      source: source ?? null,
    }),
  trackTimedLyrics: (
    trackId: string,
    title: string,
    artist: string,
    album?: string | null,
    durationMs?: number | null,
    source?: string | null,
  ) =>
    invoke<TrackTimedLyrics>("get_track_timed_lyrics", {
      trackId,
      title,
      artist,
      album: album ?? null,
      durationMs: durationMs ?? null,
      source: source ?? null,
    }),
  openExternal: (url: string) => invoke<void>("open_external_url", { url }),
  catalog: () => invoke<CatalogItem[]>("get_catalog"),
  diagnostics: () => invoke<Diagnostics>("get_diagnostics"),
  systemMetrics: () => invoke<SystemMetrics>("get_system_metrics"),
  logs: (limit: number) => invoke<LogEntry[]>("get_logs", { limit }),
  listCustomThemes: () => invoke<ThemeMeta[]>("list_custom_themes"),
  readCustomTheme: (id: string) => invoke<CustomTheme>("read_custom_theme", { id }),
  importTheme: (path: string) => invoke<string>("import_theme", { path }),
  deleteCustomTheme: (id: string) => invoke<void>("delete_custom_theme", { id }),
  importWallpaper: (path: string) => invoke<string>("import_wallpaper", { path }),
  readWallpaper: (name: string) => invoke<[string, string] | null>("read_wallpaper", { name }),
  deleteWallpaper: () => invoke<void>("delete_wallpaper"),
};

/** Subscribes to module view updates pushed by the core. */
export function onModuleView(handler: (view: ModuleView) => void): Promise<UnlistenFn> {
  return listen<ModuleView>("hub://module-view", (event) => handler(event.payload));
}

/** Subscribes to the core event bus. */
export function onCoreEvent(handler: (event: CoreEvent) => void): Promise<UnlistenFn> {
  return listen<CoreEvent>("hub://event", (event) => handler(event.payload));
}

/** Receives throttled progress of an active local scan. */
export function onLocalScanProgress(
  handler: (progress: LocalScanProgress) => void,
): Promise<UnlistenFn> {
  return listen<LocalScanProgress>("hub://local-scan", (event) => handler(event.payload));
}
