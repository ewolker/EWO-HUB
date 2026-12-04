import { useEffect } from "react";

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

function Shell() {
  const { route, navigate, settings, info, ui, setSidebarCollapsed } = useHub();
  const { t } = useI18n();

  // Theme and motion preferences are applied to the document root.
  useEffect(() => {
    const root = document.documentElement;
    root.dataset.accent = settings?.accent ?? "green";
    root.dataset.motion = settings?.reducedMotion ? "reduced" : "full";
    root.dataset.density = ui.density;
    root.style.setProperty("--fs", `${(13 * (settings?.fontScale ?? 1)).toFixed(2)}px`);
  }, [settings, ui.density]);

  // Keyboard navigation: Ctrl+1..4 switches pages, Escape returns home.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!event.ctrlKey || event.altKey || event.metaKey) return;
      const pages = [
        { name: "home" },
        { name: "modules" },
        { name: "store" },
        { name: "settings" },
      ] as const;
      const index = Number(event.key) - 1;
      if (index >= 0 && index < pages.length) {
        event.preventDefault();
        navigate(pages[index]);
      }
    };

    const onEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") navigate({ name: "home" });
    };

    window.addEventListener("keydown", onKey);
    window.addEventListener("keydown", onEscape);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("keydown", onEscape);
    };
  }, [navigate]);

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
      </div>

      <PlayerBar />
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
