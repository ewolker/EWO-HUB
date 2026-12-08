import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import { streamRefreshRequest } from "./track-key";
import type {
  AppInfo,
  CatalogItem,
  CoreEvent,
  Diagnostics,
  LocalImportResult,
  LocalTrack,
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
  controlMedia: (action: string) => invoke<MediaState>("control_media", { action }),
  /** Resolves a fresh link for the current track, used by playback recovery. */
  refreshMediaStream: (trackId: string, source?: string) =>
    invoke<MediaState>("refresh_media_stream", streamRefreshRequest(trackId, source)),
  restoreQueue: (queue: MediaTrack[], index: number) =>
    invoke<MediaState>("restore_queue", { queue, index }),
  localTracks: () => invoke<LocalTrack[]>("list_local_tracks"),
  /** Opens the native picker and imports the selection. */
  importLocalTracks: () => invoke<LocalImportResult>("import_local_tracks"),
  removeLocalTrack: (id: string) => invoke<LocalTrack[]>("remove_local_track", { id }),
  playLocalTrack: (id: string) => invoke<MediaState>("play_local_track", { id }),
  queueLocalTrack: (id: string) => invoke<MediaState>("queue_local_track", { id }),
  trackLyrics: (
    trackId: string,
    title: string,
    artist: string,
    album?: string | null,
    durationMs?: number | null,
  ) =>
    invoke<TrackLyrics>("get_track_lyrics", {
      trackId,
      title,
      artist,
      album: album ?? null,
      durationMs: durationMs ?? null,
    }),
  trackTimedLyrics: (
    trackId: string,
    title: string,
    artist: string,
    album?: string | null,
    durationMs?: number | null,
  ) =>
    invoke<TrackTimedLyrics>("get_track_timed_lyrics", {
      trackId,
      title,
      artist,
      album: album ?? null,
      durationMs: durationMs ?? null,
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
