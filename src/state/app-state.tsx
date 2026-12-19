import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { hub, onCoreEvent } from "../lib/ipc";
import type { TrackKey } from "../lib/track-key";
import { uiOf, SIDEBAR_MAX, SIDEBAR_MIN, DOCK_MAX, DOCK_MIN } from "../lib/ui-settings";
import type {
  AppInfo,
  Diagnostics,
  ModuleInfo,
  Settings,
  SystemMetrics,
  UiSettings,
  MediaState,
  TrackSearchEdition,
  UiTimedLyrics,
} from "../lib/types";

type MainRoute =
  | { name: "home" | "modules" | "store" | "settings" }
  | { name: "module"; id: string; action?: string; token?: number; section?: string };

export type Route = MainRoute | {
  name: "artist";
  artist: string;
  yandexId?: string;
  musicbrainzId?: string;
  back: MainRoute;
  backLabel?: "search" | "collection" | "wave";
};

export type ToastAction = { label: string; run: () => void };
export type ToastTone = "error" | "ok";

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
  edition: TrackSearchEdition | null;
  savingEdition: boolean;
  toggleEdition: () => Promise<void>;
  playbackPosition: number;
  playbackDuration: number;
  lyricLine: string | null;
  moduleLyrics: UiTimedLyrics | null;
  volume: number;
  diagnostics: Diagnostics | null;
  systemMetrics: SystemMetrics | null;
  route: Route;
  error: string | null;
  toastAction: ToastAction | null;
  toastTone: ToastTone;
  overlay: "palette" | null;
  ui: UiSettings;
  navigate: (route: Route) => void;
  refreshModules: () => Promise<void>;
  refreshDiagnostics: () => Promise<void>;
  refreshSystemMetrics: () => Promise<void>;
  saveSettings: (next: Settings) => Promise<void>;
  patchSettings: (patch: Partial<Settings>) => void;
  controlMedia: (action: string, playedSeconds?: number, playbackId?: number) => Promise<MediaState | null>;
  /** Re-resolves the current link; failures are handled by the player. */
  refreshMediaStream: (trackId: string, source?: string) => Promise<MediaState>;
  /** Recovery-aware transport state shared by the keyboard and palette. */
  transportPlaying: boolean;
  /** Runs the single Play/Pause implementation registered by PlayerBar. */
  togglePlayback: () => void;
  registerPlaybackToggle: (handler: (() => void) | null) => void;
  reportTransportPlaying: (playing: boolean) => void;
  restoreQueue: (revision: number) => Promise<void>;
  setPlayback: (position: number, duration: number) => void;
  seek: (key: TrackKey, seconds: number) => void;
  setLyricLine: (line: string | null) => void;
  setModuleLyrics: (view: UiTimedLyrics | null) => void;
  setVolume: (value: number) => void;
  updateUi: (patch: Partial<UiSettings>) => void;
  notify: (message: string | null, action?: ToastAction, tone?: ToastTone) => void;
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
  const [media, updateMedia] = useState<MediaState | null>(null);
  const setMedia = useCallback((next: MediaState) => {
    updateMedia((current) => current && current.revision >= next.revision ? current : next);
  }, []);
  const [edition, setEdition] = useState<TrackSearchEdition | null>(null);
  const [savingEdition, setSavingEdition] = useState(false);
  const [playbackPosition, setPlaybackPosition] = useState(0);
  const [playbackDuration, setPlaybackDuration] = useState(0);
  const [lyricLine, setLyricLineState] = useState<string | null>(null);
  const [moduleLyrics, setModuleLyricsState] = useState<UiTimedLyrics | null>(null);
  const [volume, setVolumeState] = useState(storedVolume);
  const [diagnostics, setDiagnostics] = useState<Diagnostics | null>(null);
  const [systemMetrics, setSystemMetrics] = useState<SystemMetrics | null>(null);
  const [route, setRoute] = useState<Route>({ name: "home" });
  const [error, setError] = useState<string | null>(null);
  const [toastAction, setToastAction] = useState<ToastAction | null>(null);
  const [toastTone, setToastTone] = useState<ToastTone>("error");
  const [overlay, setOverlay] = useState<"palette" | null>(null);
  const [transportPlaying, setTransportPlaying] = useState(false);
  const playbackToggle = useRef<(() => void) | null>(null);
  const settingsTimer = useRef<number | null>(null);
  const pendingSettings = useRef<Settings | null>(null);
  const settingsRef = useRef<Settings | null>(null);
  const saveInFlight = useRef(false);
  const flushRef = useRef<() => void>(() => {});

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

  const notify = useCallback(
    (message: string | null, action?: ToastAction, tone: ToastTone = "error") => {
      setError(message);
      setToastAction(action ?? null);
      setToastTone(tone);
    },
    [],
  );

  const scheduleFlush = useCallback(() => {
    if (settingsTimer.current !== null) window.clearTimeout(settingsTimer.current);
    settingsTimer.current = window.setTimeout(() => {
      settingsTimer.current = null;
      flushRef.current();
    }, 180);
  }, []);

  const flushSettings = useCallback(() => {
    // One request at a time: two concurrent writes can reach the config store
    // out of order and an older payload would win the last write.
    if (saveInFlight.current) return;
    const payload = pendingSettings.current;
    if (!payload) return;
    pendingSettings.current = null;
    saveInFlight.current = true;
    void hub
      .updateSettings(payload)
      .then((stored) => {
        // Do not overwrite edits that were made while the request was running.
        if (!pendingSettings.current) {
          settingsRef.current = stored;
          setSettings(stored);
        }
      })
      .catch((err) => setError(errorMessage(err)))
      .finally(() => {
        saveInFlight.current = false;
        if (pendingSettings.current && settingsTimer.current === null) scheduleFlush();
      });
  }, [scheduleFlush]);

  useEffect(() => {
    flushRef.current = flushSettings;
  }, [flushSettings]);

  const commitSettings = useCallback(
    (next: Settings) => {
      // Keep the freshest value in a ref: several controls can be changed in one
      // tick, and each patch must merge into the previous one, not a stale copy.
      settingsRef.current = next;
      setSettings(next);
      pendingSettings.current = next;
      scheduleFlush();
    },
    [scheduleFlush],
  );

  const saveSettings = useCallback(
    async (next: Settings) => commitSettings(next),
    [commitSettings],
  );

  const patchSettings = useCallback(
    (patch: Partial<Settings>) => {
      const current = settingsRef.current;
      if (!current) return;
      commitSettings({ ...current, ...patch });
    },
    [commitSettings],
  );

  useEffect(
    () => () => {
      if (settingsTimer.current !== null) window.clearTimeout(settingsTimer.current);
    },
    [],
  );

  const musicVisible = route.name === "artist" || (route.name === "module" && route.id === "yandex.music");
  useEffect(() => {
    if (!musicVisible || edition !== null) return;
    let active = true;
    void hub.musicEdition().then((value) => {
      if (active) setEdition(value);
    }).catch((err) => { if (active) notify(errorMessage(err), undefined, "error"); });
    return () => { active = false; };
  }, [musicVisible, edition, notify]);

  const toggleEdition = useCallback(async () => {
    if (savingEdition || edition === null) return;
    setSavingEdition(true);
    try {
      setEdition(await hub.setMusicEdition(edition === "uncensored" ? "standard" : "uncensored"));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setSavingEdition(false);
    }
  }, [edition, savingEdition, notify]);

  const controlMedia = useCallback(
    async (action: string, playedSeconds?: number, playbackId?: number): Promise<MediaState | null> => {
      try {
        const next = await hub.controlMedia(action, playedSeconds, playbackId);
        setMedia(next);
        return next;
      } catch (err) {
        notify(errorMessage(err));
        return null;
      }
    },
    [notify],
  );

  const refreshMediaStream = useCallback(
    async (trackId: string, source?: string): Promise<MediaState> => {
      const next = await hub.refreshMediaStream(trackId, source);
      setMedia(next);
      return next;
    },
    [],
  );

  // PlayerBar owns the single audio element and the recovery state machine.
  // Every other Play/Pause entry point goes through this one registered
  // handler, so a `failed` recovery is retried instead of being paused.
  const togglePlayback = useCallback(() => {
    if (playbackToggle.current) {
      playbackToggle.current();
      return;
    }
    void controlMedia("toggle");
  }, [controlMedia]);

  const registerPlaybackToggle = useCallback((handler: (() => void) | null) => {
    playbackToggle.current = handler;
  }, []);

  const reportTransportPlaying = useCallback((playing: boolean) => {
    setTransportPlaying(playing);
  }, []);

  const restoreQueue = useCallback(
    async (revision: number) => {
      try {
        setMedia(await hub.restoreQueue(revision));
      } catch (err) {
        notify(errorMessage(err));
      }
    },
    [notify],
  );

  const setPlayback = useCallback((position: number, duration: number) => {
    setPlaybackPosition(position);
    setPlaybackDuration(Number.isFinite(duration) && duration > 0 ? duration : 0);
  }, []);

  const seek = useCallback((key: TrackKey, seconds: number) => {
    window.dispatchEvent(
      new CustomEvent("hub://seek", {
        detail: { source: key.source, trackId: key.trackId, seconds },
      }),
    );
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
      const current = settingsRef.current;
      if (!current) return;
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
      commitSettings({ ...current, ui: { ...uiOf(current), ...patchUi } });
    },
    [commitSettings],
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

  const navigationToken = useRef(0);
  const navigate = useCallback((next: Route) => {
    setRoute(next.name === "module" && next.action ? { ...next, token: ++navigationToken.current } : next);
  }, []);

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
        settingsRef.current = storedSettings;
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
      edition,
      savingEdition,
      toggleEdition,
      playbackPosition,
      playbackDuration,
      lyricLine,
      moduleLyrics,
      volume,
      diagnostics,
      systemMetrics,
      route,
      error,
      toastAction,
      toastTone,
      overlay,
      ui,
      navigate,
      refreshModules,
      refreshDiagnostics,
      refreshSystemMetrics,
      saveSettings,
      patchSettings,
      controlMedia,
      refreshMediaStream,
      transportPlaying,
      togglePlayback,
      registerPlaybackToggle,
      reportTransportPlaying,
      restoreQueue,
      setPlayback,
      seek,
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
      edition,
      savingEdition,
      toggleEdition,
      playbackPosition,
      playbackDuration,
      lyricLine,
      moduleLyrics,
      volume,
      diagnostics,
      systemMetrics,
      route,
      error,
      toastAction,
      toastTone,
      overlay,
      ui,
      navigate,
      refreshModules,
      refreshDiagnostics,
      refreshSystemMetrics,
      saveSettings,
      patchSettings,
      controlMedia,
      refreshMediaStream,
      transportPlaying,
      togglePlayback,
      registerPlaybackToggle,
      reportTransportPlaying,
      restoreQueue,
      setPlayback,
      seek,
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
