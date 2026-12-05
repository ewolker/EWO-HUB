import { useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";

import { NumberField, Select, Slider, Toggle } from "../components/controls";
import { ColorPicker, PRESET_HEX } from "../components/ColorPicker";
import { LocaleSwitch } from "../components/LocaleSwitch";
import { Panel } from "../components/Panel";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { formatBytes, formatDuration, formatTime } from "../lib/format";
import { hub } from "../lib/ipc";
import type { LogEntry, Settings, ThemeMeta } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

const LOG_LEVELS = ["error", "warn", "info", "debug", "trace"];
const PAGES: Array<[string, StringKey]> = [
  ["home", "nav.home"],
  ["modules", "nav.modules"],
  ["store", "nav.store"],
  ["settings", "nav.settings"],
];
const BUILTIN_THEMES: Array<{ id: string; label: StringKey; note: StringKey }> = [
  { id: "terminal", label: "settings.themeTerminal", note: "settings.themeTerminalNote" },
  { id: "win11", label: "settings.themeWin11", note: "settings.themeWin11Note" },
  { id: "glass", label: "settings.themeGlass", note: "settings.themeGlassNote" },
];

export function SettingsPage() {
  const { settings, diagnostics, info, patchSettings, notify, ui, updateUi } = useHub();
  const { t } = useI18n();
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [themes, setThemes] = useState<ThemeMeta[]>([]);
  const [wallpaperPreview, setWallpaperPreview] = useState<string | null>(null);

  // The page renders straight from the provider state: `patchSettings` applies
  // changes synchronously and merges into the freshest settings.
  const draft = settings;

  const update = useCallback(
    (patch: Partial<Settings>) => patchSettings(patch),
    [patchSettings],
  );

  const loadThemes = useCallback(async () => {
    try {
      setThemes(await hub.listCustomThemes());
    } catch (err) {
      notify(errorMessage(err));
    }
  }, [notify]);

  useEffect(() => {
    void loadThemes();
  }, [loadThemes]);

  useEffect(() => {
    const name = settings?.ui?.wallpaper ?? "";
    if (!name) {
      setWallpaperPreview(null);
      return;
    }
    let cancelled = false;
    void hub
      .readWallpaper(name)
      .then((result) => {
        if (cancelled) return;
        setWallpaperPreview(result ? `data:${result[0]};base64,${result[1]}` : null);
      })
      .catch(() => {
        if (!cancelled) setWallpaperPreview(null);
      });
    return () => {
      cancelled = true;
    };
  }, [settings?.ui?.wallpaper]);

  const chooseWallpaper = async () => {
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: t("settings.wallpaperFile"), extensions: ["png", "jpg", "jpeg", "webp"] }],
      });
      if (typeof selected !== "string") return;
      const name = await hub.importWallpaper(selected);
      updateUi({ wallpaper: name });
      notify(t("settings.wallpaperImported", { name }));
    } catch (err) {
      notify(t("settings.wallpaperError", { message: errorMessage(err) }));
    }
  };

  const removeWallpaper = async () => {
    try {
      await hub.deleteWallpaper();
      updateUi({ wallpaper: "" });
      notify(null);
    } catch (err) {
      notify(t("settings.wallpaperError", { message: errorMessage(err) }));
    }
  };

  const reloadLogs = useCallback(async () => {
    try {
      setLogs(await hub.logs(200));
    } catch (err) {
      notify(errorMessage(err));
    }
  }, [notify]);

  useEffect(() => {
    void reloadLogs();
  }, [reloadLogs]);

  if (!draft) {
    return (
      <div className="page">
        <div className="page-head">
          <h1 className="page-title">{t("nav.settings")}</h1>
        </div>
        <div className="ui-empty">{t("settings.loading")}</div>
      </div>
    );
  }

  const levelOptions = LOG_LEVELS.map((value) => ({ value, label: value }));
  const pageOptions = PAGES.map(([value, label]) => ({ value, label: t(label) }));
  const densityOptions = [
    { value: "normal", label: t("settings.densityNormal") },
    { value: "compact", label: t("settings.densityCompact") },
  ];
  const activeCustom = draft.theme.startsWith("custom:")
    ? draft.theme.slice("custom:".length)
    : null;
  const accentHex = draft.accent === "custom" ? draft.customAccent : PRESET_HEX[draft.accent] ?? "#35d17f";

  const importThemeFile = async () => {
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: t("settings.themeCustom"), extensions: ["json"] }],
      });
      if (typeof selected !== "string") return;
      const id = await hub.importTheme(selected);
      await loadThemes();
      update({ theme: `custom:${id}` });
      notify(t("settings.themeImported", { name: id }));
    } catch (err) {
      notify(t("settings.themeError", { message: errorMessage(err) }));
    }
  };

  const deleteTheme = async () => {
    if (!activeCustom) return;
    try {
      await hub.deleteCustomTheme(activeCustom);
      update({ theme: "terminal" });
      await loadThemes();
      notify(null);
    } catch (err) {
      notify(t("settings.themeError", { message: errorMessage(err) }));
    }
  };

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("nav.settings")}</h1>
          <p className="page-subtitle">{t("settings.subtitle")}</p>
        </div>
      </div>

      <div className="settings-grid">
        <Panel title={t("settings.appearance")} className="panel-wide">
          <div className="srow srow-top">
            <span className="srow-label faint mono-sm">{t("settings.accent")}</span>
            <div className="srow-ctl">
              <ColorPicker
                accent={draft.accent}
                hex={accentHex}
                onAccent={(name) => update({ accent: name })}
                onHex={(hex) => update({ accent: "custom", customAccent: hex })}
              />
            </div>
          </div>

          <div className="srow srow-stack">
            <span className="srow-label faint mono-sm">{t("settings.theme")}</span>
            <div className="theme-grid" role="radiogroup" aria-label={t("settings.theme")}>
              {BUILTIN_THEMES.map((theme) => (
                <button
                  key={theme.id}
                  type="button"
                  role="radio"
                  aria-checked={draft.theme === theme.id}
                  className={
                    "theme-card" + (draft.theme === theme.id ? " active" : "")
                  }
                  onClick={() => update({ theme: theme.id })}
                >
                  <span className="theme-preview" data-preview={theme.id}>
                    <span className="theme-preview-bar" />
                    <span className="theme-preview-side" />
                    <span className="theme-preview-panel" />
                    <span className="theme-preview-accent" style={{ background: accentHex }} />
                  </span>
                  <span className="theme-card-text">
                    <span className="theme-card-name">{t(theme.label)}</span>
                    <span className="theme-card-note faint">{t(theme.note)}</span>
                  </span>
                </button>
              ))}
            </div>
          </div>

          <div className="srow srow-stack">
            <span className="srow-label faint mono-sm">{t("settings.themeCustom")}</span>
            <div className="theme-custom-row">
              {themes.length > 0 ? (
                <div className="theme-chips">
                  {themes.map((theme) => (
                    <button
                      key={theme.id}
                      type="button"
                      className={
                        "theme-chip" + (activeCustom === theme.id ? " active" : "")
                      }
                      title={t(
                        BUILTIN_THEMES.find((item) => item.id === theme.base)?.label ??
                          "settings.themeTerminal",
                      )}
                      onClick={() => update({ theme: `custom:${theme.id}` })}
                    >
                      {theme.name}
                    </button>
                  ))}
                </div>
              ) : (
                <span className="faint mono-sm">{t("settings.noCustomThemes")}</span>
              )}
              <div className="row">
                <button type="button" className="btn btn-sm" onClick={importThemeFile}>
                  {t("settings.importTheme")}
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-danger"
                  disabled={!activeCustom}
                  onClick={deleteTheme}
                >
                  {t("settings.deleteTheme")}
                </button>
              </div>
            </div>
          </div>

          <div className="srow">
            <span className="srow-label faint mono-sm">
              {t("settings.fontScale", { value: draft.fontScale.toFixed(2) })}
            </span>
            <div className="srow-ctl">
              <Slider className="ctl-range" value={draft.fontScale} min={0.8} max={1.6} step={0.05}
                onChange={(value) => update({ fontScale: value })} />
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.language")}</span>
            <div className="srow-ctl"><LocaleSwitch /></div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.reduceAnimations")}</span>
            <div className="srow-ctl">
              <Toggle checked={draft.reducedMotion} label={t("settings.reduceAnimations")}
                onChange={(value) => update({ reducedMotion: value })} />
            </div>
          </div>
        </Panel>

        <Panel title={t("settings.wallpapers")} note={ui.wallpaper || t("settings.wallpaperNone")}>
          <div className="wallpaper-block">
            <div
              className={"wallpaper-shot" + (wallpaperPreview ? "" : " empty")}
              style={wallpaperPreview ? { backgroundImage: `url(${wallpaperPreview})` } : undefined}
            >
              {wallpaperPreview ? null : (
                <span className="wallpaper-shot-empty">{t("settings.wallpaperEmpty")}</span>
              )}
            </div>
            <div className="wallpaper-actions">
              <button type="button" className="btn btn-sm btn-accent" onClick={chooseWallpaper}>
                {t("settings.selectWallpaper")}
              </button>
              <button
                type="button"
                className="btn btn-sm"
                disabled={!ui.wallpaper}
                onClick={removeWallpaper}
              >
                {t("settings.removeWallpaper")}
              </button>
              <span className="faint mono-sm wallpaper-hint">{t("settings.wallpaperHint")}</span>
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.wallpaperOpacity")}</span>
            <div className="srow-ctl">
              <Slider className="ctl-range" value={ui.wallpaperOpacity} min={0.05} max={0.8} step={0.01}
                onChange={(value) => updateUi({ wallpaperOpacity: value })} />
              <span className="ctl-value mono-sm">{Math.round(ui.wallpaperOpacity * 100)}%</span>
            </div>
          </div>
        </Panel>

        <Panel title={t("settings.layout")}>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.miniLyrics")}</span>
            <div className="srow-ctl">
              <Toggle checked={ui.miniLyrics} label={t("settings.miniLyrics")}
                onChange={(value) => updateUi({ miniLyrics: value })} />
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.karaokeAutoScroll")}</span>
            <div className="srow-ctl">
              <Toggle checked={ui.karaokeAutoScroll} label={t("settings.karaokeAutoScroll")}
                onChange={(value) => updateUi({ karaokeAutoScroll: value })} />
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.density")}</span>
            <div className="srow-ctl">
              <Select className="ctl-select" value={ui.density} options={densityOptions}
                onChange={(value) => updateUi({ density: value as "normal" | "compact" })} />
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.resetPanels")}</span>
            <div className="srow-ctl">
              <button type="button" className="btn btn-sm"
                onClick={() => updateUi({ sidebarWidth: 260, dockWidth: 380 })}>
                {t("settings.resetPanels")}
              </button>
            </div>
          </div>
        </Panel>

        <Panel title={t("settings.behaviour")}>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.startupPage")}</span>
            <div className="srow-ctl">
              <Select className="ctl-select" value={draft.startupPage} options={pageOptions}
                onChange={(value) => update({ startupPage: value })} />
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.tickInterval")}</span>
            <NumberField value={draft.tickIntervalMs} min={250} max={10000}
              unit={t("settings.ms")} onChange={(value) => update({ tickIntervalMs: value })} />
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.logLevel")}</span>
            <div className="srow-ctl">
              <Select className="ctl-select" value={draft.logLevel} options={levelOptions}
                onChange={(value) => update({ logLevel: value })} />
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.logBuffer")}</span>
            <NumberField value={draft.maxLogEntries} min={32} max={4096}
              unit={t("settings.entries")} onChange={(value) => update({ maxLogEntries: value })} />
          </div>
        </Panel>

        <Panel title={t("settings.diagnostics")} note={t("common.live")}>
          <dl className="kv">
            <dt>{t("home.startup")}</dt>
            <dd>{formatDuration(diagnostics?.startupMs ?? 0)}</dd>
            <dt>{t("home.uptime")}</dt>
            <dd>{formatDuration(info?.uptimeMs ?? 0)}</dd>
            <dt>{t("settings.workingSet")}</dt>
            <dd>{formatBytes(diagnostics?.rssBytes ?? 0)}</dd>
            <dt>{t("settings.committed")}</dt>
            <dd>{formatBytes(diagnostics?.virtualBytes ?? 0)}</dd>
            <dt>{t("settings.modules")}</dt>
            <dd>{diagnostics?.modulesEnabled ?? 0} / {diagnostics?.modulesInstalled ?? 0}</dd>
            <dt>{t("home.sandboxes")}</dt>
            <dd>{diagnostics?.wasmInstances ?? 0}</dd>
            <dt>{t("settings.pluginCalls")}</dt>
            <dd>{diagnostics?.pluginCalls ?? 0}</dd>
            <dt>{t("settings.eventSubscribers")}</dt>
            <dd>{diagnostics?.eventSubscribers ?? 0}</dd>
          </dl>
        </Panel>

        <Panel title={t("settings.log")} note={t("settings.logEntries", { count: logs.length })} className="panel-wide">
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.refresh")}</span>
            <div className="srow-ctl">
              <button type="button" className="btn btn-sm" onClick={reloadLogs}>
                {t("settings.refresh")}
              </button>
            </div>
          </div>
          <div className="ui-log">
            {logs.length === 0 ? (
              <div className="ui-log-line">
                <span className="ui-log-msg">{t("settings.noEntries")}</span>
              </div>
            ) : (
              logs.map((entry, index) => (
                <div key={index} className={`ui-log-line level-${entry.level.toLowerCase()}`}>
                  <span className="ui-log-ts">{formatTime(entry.ts)}</span>
                  <span className="ui-log-msg" title={`[${entry.target}] ${entry.message}`}>
                    <span className="faint">[{entry.target}]</span> {entry.message}
                  </span>
                </div>
              ))
            )}
          </div>
        </Panel>
      </div>
    </div>
  );
}