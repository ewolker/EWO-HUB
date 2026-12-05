import type { Settings, UiSettings } from "./types";

export const DEFAULT_UI: UiSettings = {
  sidebarWidth: 260,
  sidebarCollapsed: false,
  dockWidth: 380,
  dockOpen: false,
  dockTab: "text",
  miniLyrics: true,
  karaokeAutoScroll: true,
  density: "normal",
  wallpaper: "",
  wallpaperOpacity: 0.18,
  wallpaperDim: 0.35,
  wallpaperBlur: 0,
};

export const SIDEBAR_MIN = 200;
export const SIDEBAR_MAX = 420;
export const SIDEBAR_RAIL = 62;
export const SIDEBAR_DEFAULT = 260;
export const DOCK_MIN = 300;
export const DOCK_MAX = 560;
export const DOCK_DEFAULT = 380;

/** Old configs have no `ui` object; fill every missing value from defaults. */
export function uiOf(settings: Settings | null): UiSettings {
  return { ...DEFAULT_UI, ...(settings?.ui ?? {}) };
}
