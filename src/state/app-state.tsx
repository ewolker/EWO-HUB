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
import { uiOf } from "../lib/ui-settings";
import type {
  AppInfo,
  Diagnostics,
  ModuleInfo,
  Settings,
  SystemMetrics,
  UiSettings,
} from "../lib/types";

export type Route =
  | { name: "home" | "modules" | "store" | "settings" }
  | { name: "module"; id: string; action?: string; token?: number };

export type ToastAction = { label: string; run: () => void };

interface HubContextValue {
  info: AppInfo | null;
  settings: Settings | null;
  modules: ModuleInfo[];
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

  const ui = useMemo(() => uiOf(settings), [settings]);

  const updateUi = useCallback(
    (patch: Partial<UiSettings>) => {
      if (!settings) return;
      const next: Settings = { ...settings, ui: { ...uiOf(settings), ...patch } };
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
        const [appInfo, storedSettings, installedModules] = await Promise.all([
          hub.appInfo(),
          hub.settings(),
          hub.modules(),
        ]);
        if (cancelled) return;
        setInfo(appInfo);
        setSettings(storedSettings);
        setModules(installedModules);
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
    void refreshSystemMetrics();
    const timer = window.setInterval(() => void refreshSystemMetrics(), 3000);
    return () => window.clearInterval(timer);
  }, [route.name, refreshSystemMetrics]);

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
