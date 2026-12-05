import { useEffect } from "react";

import { CommandPalette } from "./components/CommandPalette";
import { RightDock } from "./components/RightDock";
import { Sidebar } from "./components/Sidebar";
import { StatusBar } from "./components/StatusBar";
import { PlayerBar } from "./components/PlayerBar";
import { Toast } from "./components/Toast";
import { I18nProvider, useI18n } from "./i18n";
import { HomePage } from "./pages/HomePage";
import { ModulePage } from "./pages/ModulePage";
import { ModulesPage } from "./pages/ModulesPage";
import { SettingsPage } from "./pages/SettingsPage";
import { StorePage } from "./pages/StorePage";
import { AppProvider, useHub } from "./state/app-state";

const PAGES = ["home", "modules", "store", "settings"] as const;

function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

function Shell() {
  const {
    route,
    navigate,
    settings,
    info,
    ui,
    overlay,
    setOverlay,
    setSidebarCollapsed,
    setDockOpen,
    setDockTab,
    playbackPosition,
    volume,
    setVolume,
    controlMedia,
  } = useHub();
  const { t } = useI18n();

  useEffect(() => {
    const root = document.documentElement;
    root.dataset.accent = settings?.accent ?? "green";
    root.dataset.motion = settings?.reducedMotion ? "reduced" : "full";
    root.dataset.density = ui.density;
    root.style.setProperty("--fs", `${(13 * (settings?.fontScale ?? 1)).toFixed(2)}px`);
  }, [settings, ui.density]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if (overlay === "palette") {
          event.preventDefault();
          setOverlay(null);
        } else if (ui.dockOpen) {
          event.preventDefault();
          setDockOpen(false);
        } else if (route.name !== "home") {
          event.preventDefault();
          navigate({ name: "home" });
        }
        return;
      }

      if (event.ctrlKey && !event.altKey && !event.metaKey) {
        const match = /^Digit([1-4])$/.exec(event.code);
        if (match) {
          event.preventDefault();
          navigate({ name: PAGES[Number(match[1]) - 1] });
          return;
        }
        if (event.code === "KeyK") {
          event.preventDefault();
          setOverlay("palette");
        }
        return;
      }
      if (event.ctrlKey || event.altKey || event.metaKey) return;
      if (isTyping(event.target)) return;
      const focusedButton =
        event.target instanceof HTMLElement &&
        (event.target.tagName === "BUTTON" || event.target.getAttribute("role") === "button");

      switch (event.code) {
        case "Space":
          if (focusedButton) return;
          event.preventDefault();
          void controlMedia("toggle");
          break;
        case "ArrowLeft":
          event.preventDefault();
          window.dispatchEvent(
            new CustomEvent("hub://seek", { detail: playbackPosition - (event.shiftKey ? 30 : 5) }),
          );
          break;
        case "ArrowRight":
          event.preventDefault();
          window.dispatchEvent(
            new CustomEvent("hub://seek", { detail: playbackPosition + (event.shiftKey ? 30 : 5) }),
          );
          break;
        case "ArrowUp":
          event.preventDefault();
          setVolume(volume + 0.05);
          break;
        case "ArrowDown":
          event.preventDefault();
          setVolume(volume - 0.05);
          break;
        case "KeyL":
          event.preventDefault();
          setDockTab("text");
          break;
        case "KeyQ":
          event.preventDefault();
          setDockTab("queue");
          break;
        case "BracketLeft":
          event.preventDefault();
          setSidebarCollapsed(!ui.sidebarCollapsed);
          break;
        case "Slash":
          event.preventDefault();
          setOverlay("palette");
          break;
        default:
          break;
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [
    overlay,
    setOverlay,
    ui.dockOpen,
    ui.sidebarCollapsed,
    route.name,
    navigate,
    setDockOpen,
    setDockTab,
    setSidebarCollapsed,
    playbackPosition,
    volume,
    setVolume,
    controlMedia,
  ]);

  return (
    <div className="app">
      <header className="titlebar">
        <span className="titlebar-mark">[HUB]</span>
        <span className="titlebar-name">EWO HUB</span>
        <button
          type="button"
          className="titlebar-toggle"
          title={t("sidebar.toggle")}
          aria-label={t("sidebar.toggle")}
          onClick={() => setSidebarCollapsed(!ui.sidebarCollapsed)}
        >
          [{ui.sidebarCollapsed ? ">" : "<"}]
        </button>
        <span className="titlebar-sep">|</span>
        <span className="titlebar-state">
          <span className="dot" /> core {info?.coreApiVersion ?? "-"} · v{info?.version ?? "-"}
        </span>
        <span className="grow" />
      </header>

      <div className="app-body">
        <Sidebar />
        <main className="app-main">
          {route.name === "home" ? <HomePage /> : null}
          {route.name === "modules" ? <ModulesPage /> : null}
          {route.name === "store" ? <StorePage /> : null}
          {route.name === "settings" ? <SettingsPage /> : null}
          {route.name === "module" ? <ModulePage id={route.id} /> : null}
        </main>
        <RightDock />
      </div>

      <PlayerBar />
      <CommandPalette />
      <StatusBar />
      <Toast />
    </div>
  );
}

export default function App() {
  return (
    <AppProvider>
      <I18nProvider>
        <Shell />
      </I18nProvider>
    </AppProvider>
  );
}
