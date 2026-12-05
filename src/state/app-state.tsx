import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";

import { hub, onCoreEvent } from "../lib/ipc";
import { uiOf, SIDEBAR_MAX, SIDEBAR_MIN, DOCK_MAX, DOCK_MIN } from "../lib/ui-settings";
import type {
  AppInfo,
  Diagnostics,
  ModuleInfo,
  Settings,
  SystemMetrics,
  UiSettings,
  MediaState,
  MediaTrack,
  UiTimedLyrics,
} from "../lib/types";

export type Route =
  | { name: "home" | "modules" | "store" | "settings" }
  | { name: "module"; id: string; action?: string; token?: number };

export type ToastAction = { label: string; run: () => void };

const VOLUME_KEY = "ewo.player.volume";

function storedVolume(): number {
  const raw = window.localStorage.getItem(VOLUME_KEY);
  if (raw === null) return 0.8;
  const value = Number(raw);
  return Number.isFinite(value) && value >= 0 && value <= 1 ? value : 0.8;
}

interface HubContextValue {
  info: AppInfo | null;
  settings: Settings | null;
  modules: ModuleInfo[];
  media: MediaState | null;
  playbackPosition: number;
  playbackDuration: number;
  seekTarget: { seconds: number; token: number } | null;
  lyricLine: string | null;
  moduleLyrics: UiTimedLyrics | null;
  volume: number;
  diagnostics: Diagnostics | null;
  systemMetrics: SystemMetrics | null;
  route: Route;
  error: string | null;
  toastAction: ToastAction | null;
  overlay: "palette" | null;
  ui: UiSettings;
  navigate: (route: Route) => void;
  refreshModules: () => Promise<void>;
  refreshDiagnostics: () => Promise<void>;
  refreshSystemMetrics: () => Promise<void>;
  saveSettings: (next: Settings) => Promise<void>;
  controlMedia: (action: string) => Promise<MediaState | null>;
  restoreQueue: (queue: MediaTrack[], index: number) => Promise<void>;
  setPlayback: (position: number, duration: number) => void;
  seekTo: (seconds: number) => void;
  setLyricLine: (line: string | null) => void;
  setModuleLyrics: (view: UiTimedLyrics | null) => void;
  setVolume: (value: number) => void;
  updateUi: (patch: Partial<UiSettings>) => void;
  notify: (message: string | null, action?: ToastAction) => void;
  setOverlay: (overlay: "palette" | null) => void;
  setDockOpen: (open: boolean) => void;
  setDockTab: (tab: "text" | "queue") => void;
  setSidebarCollapsed: (collapsed: boolean) => void;
  setSidebarWidth: (width: number) => void;
}

const HubContext = createContext<HubContextValue | null>(null);

/** Extracts a human readable message from a rejected Tauri command. */
export function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error && typeof error === "object" && "message" in error) {
    return String((error as { message: unknown }).message);
  }
  return String(error);
}

export function AppProvider({ children }: { children: ReactNode }) {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [modules, setModules] = useState<ModuleInfo[]>([]);
  const [media, setMedia] = useState<MediaState | null>(null);
  const [playbackPosition, setPlaybackPosition] = useState(0);
  const [playbackDuration, setPlaybackDuration] = useState(0);
  const [seekTarget, setSeekTarget] = useState<{ seconds: number; token: number } | null>(null);
  const [lyricLine, setLyricLineState] = useState<string | null>(null);
  const [moduleLyrics, setModuleLyricsState] = useState<UiTimedLyrics | null>(null);
  const [volume, setVolumeState] = useState(storedVolume);
  const [diagnostics, setDiagnostics] = useState<Diagnostics | null>(null);
  const [systemMetrics, setSystemMetrics] = useState<SystemMetrics | null>(null);
  const [route, setRoute] = useState<Route>({ name: "home" });
  const [error, setError] = useState<string | null>(null);
  const [toastAction, setToastAction] = useState<ToastAction | null>(null);
  const [overlay, setOverlay] = useState<"palette" | null>(null);

  const refreshModules = useCallback(async () => {
    try {
      setModules(await hub.modules());
    } catch (err) {
      setError(errorMessage(err));
    }
  }, []);

  const refreshDiagnostics = useCallback(async () => {
    try {
      setDiagnostics(await hub.diagnostics());
    } catch {
      // Diagnostics are optional - the page simply keeps the last snapshot.
    }
  }, []);

  const refreshSystemMetrics = useCallback(async () => {
    try {
      setSystemMetrics(await hub.systemMetrics());
    } catch {
      // System metrics are optional - the page keeps the last snapshot.
    }
  }, []);

  const notify = useCallback((message: string | null, action?: ToastAction) => {
    setError(message);
    setToastAction(action ?? null);
  }, []);

  const saveSettings = useCallback(async (next: Settings) => {
    try {
      const stored = await hub.updateSettings(next);
      setSettings(stored);
    } catch (err) {
      setError(errorMessage(err));
    }
  }, []);

  const controlMedia = useCallback(
    async (action: string): Promise<MediaState | null> => {
      try {
        const next = await hub.controlMedia(action);
        setMedia(next);
        return next;
      } catch (err) {
        notify(errorMessage(err));
        return null;
      }
    },
    [notify],
  );

  const restoreQueue = useCallback(
    async (queue: MediaTrack[], index: number) => {
      try {
        setMedia(await hub.restoreQueue(queue, index));
      } catch (err) {
        notify(errorMessage(err));
      }
    },
    [notify],
  );

  const setPlayback = useCallback((position: number, duration: number) => {
    setPlaybackPosition(position);
    if (Number.isFinite(duration) && duration > 0) setPlaybackDuration(duration);
  }, []);

  const seekTo = useCallback((seconds: number) => {
    setSeekTarget({ seconds, token: Date.now() });
  }, []);

  const setLyricLine = useCallback((line: string | null) => setLyricLineState(line), []);
  const setModuleLyrics = useCallback((view: UiTimedLyrics | null) => setModuleLyricsState(view), []);

  const setVolume = useCallback((value: number) => {
    const next = Math.min(1, Math.max(0, value));
    setVolumeState(next);
    window.localStorage.setItem(VOLUME_KEY, String(next));
  }, []);

  const ui = useMemo(() => uiOf(settings), [settings]);

  const updateUi = useCallback(
    (patch: Partial<UiSettings>) => {
      if (!settings) return;
      const patchUi: Partial<UiSettings> = { ...patch };
      if (typeof patchUi.sidebarWidth === "number") {
        patchUi.sidebarWidth = Math.round(
          Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, patchUi.sidebarWidth)),
        );
      }
      if (typeof patchUi.dockWidth === "number") {
        patchUi.dockWidth = Math.round(
          Math.min(DOCK_MAX, Math.max(DOCK_MIN, patchUi.dockWidth)),
        );
      }
      const next: Settings = { ...settings, ui: { ...uiOf(settings), ...patchUi } };
      setSettings(next);
      void saveSettings(next);
    },
    [settings, saveSettings],
  );

  const setDockOpen = useCallback((open: boolean) => updateUi({ dockOpen: open }), [updateUi]);
  const setDockTab = useCallback(
    (tab: "text" | "queue") => updateUi({ dockTab: tab, dockOpen: true }),
    [updateUi],
  );
  const setSidebarCollapsed = useCallback(
    (collapsed: boolean) => updateUi({ sidebarCollapsed: collapsed }),
    [updateUi],
  );
  const setSidebarWidth = useCallback(
    (width: number) => updateUi({ sidebarWidth: width }),
    [updateUi],
  );

  const navigate = useCallback((next: Route) => setRoute(next), []);

  useEffect(() => {
    let cancelled = false;

    void (async () => {
      try {
        const [appInfo, storedSettings, installedModules, mediaState] = await Promise.all([
          hub.appInfo(),
          hub.settings(),
          hub.modules(),
          hub.mediaState(),
        ]);
        if (cancelled) return;
        setInfo(appInfo);
        setSettings(storedSettings);
        setModules(installedModules);
        setMedia(mediaState);
        const startPage = storedSettings.startupPage as "home" | "modules" | "store" | "settings";
        if (startPage !== "home") {
          setRoute({ name: startPage });
        }
      } catch (err) {
        if (!cancelled) setError(errorMessage(err));
      }
    })();

    const unlisten = onCoreEvent((event) => {
      if (event.kind === "module" || event.kind === "permission") {
        void refreshModules();
      }
      if (event.kind === "module") {
        void refreshDiagnostics();
      }
      if (event.kind === "media" && event.name === "state") {
        setMedia(event.payload as MediaState);
      }
    });

    return () => {
      cancelled = true;
      void unlisten.then((off) => off());
    };
  }, [refreshModules, refreshDiagnostics]);

  // The home page shows the resource usage of the machine. The poll stops as
  // soon as the page is left, so no background work survives a page switch.
  useEffect(() => {
    if (route.name !== "home") return;
    void refreshDiagnostics();
    void refreshSystemMetrics();
    const timer = window.setInterval(() => void refreshSystemMetrics(), 3000);
    return () => window.clearInterval(timer);
  }, [route.name, refreshSystemMetrics, refreshDiagnostics]);

  // The diagnostics page polls deliberately, everything else is event driven.
  useEffect(() => {
    if (route.name !== "settings") return;
    void refreshDiagnostics();
    const timer = window.setInterval(() => void refreshDiagnostics(), 2000);
    return () => window.clearInterval(timer);
  }, [route.name, refreshDiagnostics]);

  const value = useMemo<HubContextValue>(
    () => ({
      info,
      settings,
      modules,
      media,
      playbackPosition,
      playbackDuration,
      seekTarget,
      lyricLine,
      moduleLyrics,
      volume,
      diagnostics,
      systemMetrics,
      route,
      error,
      toastAction,
      overlay,
      ui,
      navigate,
      refreshModules,
      refreshDiagnostics,
      refreshSystemMetrics,
      saveSettings,
      controlMedia,
      restoreQueue,
      setPlayback,
      seekTo,
      setLyricLine,
      setModuleLyrics,
      setVolume,
      updateUi,
      notify,
      setOverlay,
      setDockOpen,
      setDockTab,
      setSidebarCollapsed,
      setSidebarWidth,
    }),
    [
      info,
      settings,
      modules,
      media,
      playbackPosition,
      playbackDuration,
      seekTarget,
      lyricLine,
      moduleLyrics,
      volume,
      diagnostics,
      systemMetrics,
      route,
      error,
      toastAction,
      overlay,
      ui,
      navigate,
      refreshModules,
      refreshDiagnostics,
      refreshSystemMetrics,
      saveSettings,
      controlMedia,
      restoreQueue,
      setPlayback,
      seekTo,
      setLyricLine,
      setModuleLyrics,
      setVolume,
      updateUi,
      notify,
      setOverlay,
      setDockOpen,
      setDockTab,
      setSidebarCollapsed,
      setSidebarWidth,
    ],
  );

  return <HubContext.Provider value={value}>{children}</HubContext.Provider>;
}

export function useHub(): HubContextValue {
  const value = useContext(HubContext);
  if (!value) throw new Error("useHub must be used inside AppProvider");
  return value;
}
