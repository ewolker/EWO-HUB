import { lazy, Suspense, useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";

import { CommandPalette } from "./components/CommandPalette";
import { FxLayer } from "./components/FxLayer";
import { Kanji } from "./components/Kanji";
import { RightDock } from "./components/RightDock";
import { Sidebar } from "./components/Sidebar";
import { StatusBar } from "./components/StatusBar";
import { PlayerBar } from "./components/PlayerBar";
import { Toast } from "./components/Toast";
import { I18nProvider, useI18n } from "./i18n";
import { applyBaseColor } from "./lib/base-color";
import { rgba } from "./lib/color";
import { hub } from "./lib/ipc";
import { themeAccent } from "./lib/themes";
import { trackKeyOf } from "./lib/track-key";
import { HomePage } from "./pages/HomePage";
import { ModulePage } from "./pages/ModulePage";
import { ModulesPage } from "./pages/ModulesPage";
import { SettingsPage } from "./pages/SettingsPage";
import { StorePage } from "./pages/StorePage";
import { AppProvider, useHub } from "./state/app-state";

const PAGES = ["home", "modules", "store", "settings"] as const;
const ArtistPage = lazy(() => import("./pages/ArtistPage"));

function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

export function Shell() {
  const { t } = useI18n();
  const {
    route,
    media,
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
    seek,
    togglePlayback,
  } = useHub();
  const [wallpaperUrl, setWallpaperUrl] = useState<string | null>(null);
  const [customBase, setCustomBase] = useState("terminal");
  const main = useRef<HTMLElement | null>(null);
  const scrollPositions = useRef(new Map<string, number>());
  const moduleId = route.name === "module" ? route.id : route.name === "artist" && route.back.name === "module" ? route.back.id : undefined;
  const scrollKey = route.name === "module" ? `module:${route.id}` : route.name === "artist" ? `artist:${route.yandexId ?? route.musicbrainzId ?? route.artist}` : route.name;

  useLayoutEffect(() => {
    const element = main.current;
    if (!element) return;
    const restore = scrollPositions.current.get(scrollKey) ?? 0;
    element.scrollTop = restore;
    const frame = requestAnimationFrame(() => { element.scrollTop = restore; });
    const save = () => scrollPositions.current.set(scrollKey, element.scrollTop);
    element.addEventListener("scroll", save, { passive: true });
    return () => {
      cancelAnimationFrame(frame);
      element.removeEventListener("scroll", save);
    };
  }, [scrollKey]);

  useEffect(() => {
    const name = settings?.ui?.wallpaper ?? "";
    if (!name) {
      setWallpaperUrl(null);
      document.documentElement.dataset.wallpaper = "off";
      return;
    }
    let cancelled = false;
    void hub
      .readWallpaper(name)
      .then((result) => {
        if (cancelled) return;
        setWallpaperUrl(result ? `data:${result[0]};base64,${result[1]}` : null);
        document.documentElement.dataset.wallpaper = result ? "on" : "off";
      })
      .catch(() => {
        if (cancelled) return;
        setWallpaperUrl(null);
        document.documentElement.dataset.wallpaper = "off";
      });
    return () => {
      cancelled = true;
    };
  }, [settings?.ui?.wallpaper]);

  // Theme tokens live in their own stylesheet. The accent stays a separate
  // setting, so a theme cannot silently override the user's colour choice.
  useEffect(() => {
    const root = document.documentElement;
    const theme = settings?.theme ?? "terminal";
    let cancelled = false;

    let themeStyle = document.getElementById("hub-theme-tokens") as HTMLStyleElement | null;
    if (!themeStyle) {
      themeStyle = document.createElement("style");
      themeStyle.id = "hub-theme-tokens";
      document.head.appendChild(themeStyle);
    }

    themeStyle.textContent = "";
    root.dataset.theme = theme.startsWith("custom:") ? "terminal" : theme;
    if (!theme.startsWith("custom:")) {
      setCustomBase(theme);
      return;
    }

    const id = theme.slice("custom:".length);
    void hub
      .readCustomTheme(id)
      .then((custom) => {
        if (cancelled) return;
        root.dataset.theme = custom.base;
        setCustomBase(custom.base);
        const declarations = Object.entries(custom.tokens)
          .filter(([key]) => !key.startsWith("--accent"))
          .map(([key, value]) => `${key}:${value}`)
          .join(";");
        // `:root:root` outranks the `html[data-theme]` blocks, so a custom
        // theme really replaces the base palette instead of being ignored.
        themeStyle.textContent = declarations ? `:root:root{${declarations}}` : "";
      })
      .catch(() => {
        if (cancelled) return;
        root.dataset.theme = "terminal";
        setCustomBase("terminal");
        themeStyle.textContent = "";
      });

    return () => {
      cancelled = true;
    };
  }, [settings?.theme]);

  // The base colour is a separate layer on top of the theme: it recolours the
  // surfaces and the text but never the accent. A theme switch clears the base
  // tone; the independent text override remains active until the user resets it.
  useEffect(() => {
    const theme = settings?.theme ?? "terminal";
    const profileTheme = theme.startsWith("custom:") ? customBase : theme;
    const root = document.documentElement;
    applyBaseColor(root, settings?.baseColor, profileTheme);
    const textColor = settings?.textColor;
    if (textColor && /^#[0-9a-f]{6}$/i.test(textColor)) {
      root.style.setProperty("--text", textColor);
      root.style.setProperty("--text-dim", `color-mix(in srgb, ${textColor} 78%, var(--bg-root))`);
      root.style.setProperty("--text-faint", `color-mix(in srgb, ${textColor} 58%, var(--bg-root))`);
    }
    return () => {
      if (textColor && /^#[0-9a-f]{6}$/i.test(textColor)) {
        ["--text", "--text-dim", "--text-faint"].forEach((key) => root.style.removeProperty(key));
      }
    };
  }, [settings?.baseColor, settings?.textColor, settings?.theme, customBase]);

  useEffect(() => {
    const root = document.documentElement;
    const theme = settings?.theme ?? "terminal";
    // A theme that names its own accent owns the colour: its frames, glow and
    // alarm contrast are drawn around it. The accent setting is left untouched
    // for the themes that let the user choose.
    const owned = themeAccent(theme.startsWith("custom:") ? customBase : theme);
    if (owned) {
      root.removeAttribute("data-accent");
      ["--accent", "--accent-soft", "--accent-line", "--accent-dim"].forEach((key) =>
        root.style.removeProperty(key),
      );
      return;
    }
    const accent = settings?.accent ?? "green";
    root.dataset.accent = accent;
    if (accent === "custom") {
      const hex = settings?.customAccent ?? "#35d17f";
      root.style.setProperty("--accent", hex);
      root.style.setProperty("--accent-soft", rgba(hex, 0.14));
      root.style.setProperty("--accent-line", rgba(hex, 0.34));
      root.style.setProperty("--accent-dim", rgba(hex, 0.5));
    } else {
      ["--accent", "--accent-soft", "--accent-line", "--accent-dim"].forEach((key) =>
        root.style.removeProperty(key),
      );
    }
  }, [settings?.accent, settings?.customAccent, settings?.theme, customBase]);

  useEffect(() => {
    const root = document.documentElement;
    root.dataset.motion = settings?.reducedMotion ? "reduced" : "full";
    root.dataset.density = ui.density;
    root.style.setProperty("--fs", `${(13 * (settings?.fontScale ?? 1)).toFixed(2)}px`);
  }, [settings?.reducedMotion, settings?.fontScale, ui.density]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // A modal dialog owns the keyboard: Escape closes it and its own field
      // navigation must not trigger playback or leave the current page.
      if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      if (event.defaultPrevented) return;
      if (event.altKey && event.key === "ArrowLeft" && route.name === "artist") {
        event.preventDefault();
        if (window.dispatchEvent(new Event("hub://artist-back", { cancelable: true }))) navigate(route.back);
        return;
      }
      if (event.key === "Escape") {
        if (overlay === "palette") {
          event.preventDefault();
          setOverlay(null);
        } else if (route.name === "artist") {
          event.preventDefault();
          if (window.dispatchEvent(new Event("hub://artist-back", { cancelable: true }))) navigate(route.back);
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
        (event.target.matches("button, summary, a[href], [role=button]"));

      switch (event.code) {
        case "Space":
          if (focusedButton) return;
          event.preventDefault();
          togglePlayback();
          break;
        case "ArrowLeft":
          event.preventDefault();
          if (media?.track) {
            seek(trackKeyOf(media.track), playbackPosition - (event.shiftKey ? 30 : 5));
          }
          break;
        case "ArrowRight":
          event.preventDefault();
          if (media?.track) {
            seek(trackKeyOf(media.track), playbackPosition + (event.shiftKey ? 30 : 5));
          }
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
    route,
    navigate,
    setDockOpen,
    setDockTab,
    setSidebarCollapsed,
    playbackPosition,
    volume,
    setVolume,
    seek,
    media?.track?.id,
    togglePlayback,
  ]);

  return (
    <>
      {wallpaperUrl ? (
        <div
          className="wallpaper-layer"
          aria-hidden
          style={
            {
              "--wp-image": `url(${wallpaperUrl})`,
              "--wp-opacity": String(settings?.ui?.wallpaperOpacity ?? 0.18),
              "--wp-dim": String(settings?.ui?.wallpaperDim ?? 0.35),
              "--wp-blur": `${settings?.ui?.wallpaperBlur ?? 0}px`,
            } as CSSProperties
          }
        />
      ) : null}
      <div className="app">
        <header className="titlebar">
        <span className="titlebar-mark">[HUB]</span>
        <span className="titlebar-name">EWO HUB</span>
        <Kanji k="decor.hub" className="titlebar-kanji" />
        <span className="titlebar-sep">|</span>
        <span className="titlebar-state">
          <span className="dot" /> core {info?.coreApiVersion ?? "-"} · v{info?.version ?? "-"}
        </span>
        <span className="grow" />
      </header>

      <div className="app-body">
        <Sidebar />
        <main className="app-main" ref={main}>
          {route.name === "home" ? <HomePage /> : null}
          {route.name === "modules" ? <ModulesPage /> : null}
          {route.name === "store" ? <StorePage /> : null}
          {route.name === "settings" ? <SettingsPage /> : null}
          {moduleId ? <div key={moduleId} hidden={route.name !== "module"}><ModulePage id={moduleId} visible={route.name === "module"} /></div> : null}
          {route.name === "artist" ? (
            <Suspense fallback={<div className="ui-empty" role="status">{t("artist.loading")}</div>}>
              <ArtistPage key={JSON.stringify([route.artist, route.yandexId, route.musicbrainzId])} route={route} />
            </Suspense>
          ) : null}
        </main>
        <RightDock />
      </div>

      <PlayerBar />
      <CommandPalette />
      <StatusBar />
      <Toast />
      <FxLayer />
      </div>
    </>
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
