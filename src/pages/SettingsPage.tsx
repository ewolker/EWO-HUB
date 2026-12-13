import { Fragment, useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";

import { NumberField, Select, Slider, Toggle } from "../components/controls";
import { ColorPicker, PRESET_HEX, type ColorPreset } from "../components/ColorPicker";
import { Kanji } from "../components/Kanji";
import { LocaleSwitch } from "../components/LocaleSwitch";
import { Panel } from "../components/Panel";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { BASE_PRESETS, DEFAULT_BASE_COLORS } from "../lib/base-color";
import { formatBytes, formatDuration, formatTime } from "../lib/format";
import { hub } from "../lib/ipc";
import { BUILTIN_THEMES, themeAccent } from "../lib/themes";
import type { LogEntry, Settings, ThemeMeta } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

const LOG_LEVELS = ["error", "warn", "info", "debug", "trace"];
const PAGES: Array<[string, StringKey]> = [
  ["home", "nav.home"],
  ["modules", "nav.modules"],
  ["store", "nav.store"],
  ["settings", "nav.settings"],
];
const TEXT_PRESETS: ColorPreset[] = [
  { name: "white", hex: "#f1f5f9", label: "settings.textColorWhite" },
  { name: "warm", hex: "#ffe8c7", label: "settings.textColorWarm" },
  { name: "blue", hex: "#d9eaff", label: "settings.textColorBlue" },
  { name: "mint", hex: "#d8ffe9", label: "settings.textColorMint" },
  { name: "rose", hex: "#f6d8ff", label: "settings.textColorRose" },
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
        <div className="page-head" data-index="03">
          <h1 className="page-title">
            {t("nav.settings")}
            <Kanji k="decor.settings" className="page-kanji" />
          </h1>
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
  const accentHex = draft.accent === "custom" ? draft.customAccent : PRESET_HEX[draft.accent] ?? "#35d17f";

  const activeBaseTheme = draft.theme.startsWith("custom:")
    ? themes.find((theme) => `custom:${theme.id}` === draft.theme)?.base ?? "terminal"
    : draft.theme;
  // EVA themes draw their own accent; the picker would contradict the palette.
  const accentOwned = themeAccent(activeBaseTheme);
  const basePresets = BASE_PRESETS[activeBaseTheme] ?? BASE_PRESETS.terminal;
  const baseHex =
    draft.baseColor ?? DEFAULT_BASE_COLORS[activeBaseTheme] ?? DEFAULT_BASE_COLORS.terminal;
  const basePreset =
    basePresets.find((preset) => preset.hex.toLowerCase() === baseHex.toLowerCase())?.name ??
    "custom";
  const textPreset = TEXT_PRESETS.find(
    (preset) => preset.hex.toLowerCase() === draft.textColor?.toLowerCase(),
  )?.name ?? (draft.textColor ? "custom" : "");
  const textHex = draft.textColor ?? TEXT_PRESETS[0].hex;

  const baseLabel = (base: string) =>
    t(BUILTIN_THEMES.find((item) => item.id === base)?.label ?? "settings.themeTerminal");

  const importThemeFile = async () => {
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: t("settings.themeCustom"), extensions: ["json"] }],
      });
      if (typeof selected !== "string") return;
      const id = await hub.importTheme(selected);
      await loadThemes();
      update({ theme: `custom:${id}`, baseColor: undefined });
      notify(t("settings.themeImported", { name: id }));
    } catch (err) {
      notify(t("settings.themeError", { message: errorMessage(err) }));
    }
  };

  const deleteTheme = async (id: string) => {
    try {
      await hub.deleteCustomTheme(id);
      if (draft.theme === `custom:${id}`) update({ theme: "terminal", baseColor: undefined });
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
          <h1 className="page-title">
            {t("nav.settings")}
            <Kanji k="decor.settings" className="page-kanji" />
          </h1>
          <p className="page-subtitle">{t("settings.subtitle")}</p>
        </div>
      </div>

      <div className="settings-grid">
        <Panel title={t("settings.appearance")} className="panel-wide">
          <div className="srow srow-top">
            <span className="srow-label faint mono-sm">{t("settings.accent")}</span>
            <div className="srow-ctl">
              {accentOwned ? (
                <span className="accent-owned">
                  <span
                    className="accent-owned-swatch"
                    style={{ background: accentOwned }}
                    aria-hidden
                  />
                  <span className="faint mono-sm">{t("settings.accentFromTheme")}</span>
                </span>
              ) : (
                <ColorPicker
                  accent={draft.accent}
                  hex={accentHex}
                  onAccent={(name) => update({ accent: name })}
                  onHex={(hex) => update({ accent: "custom", customAccent: hex })}
                />
              )}
            </div>
          </div>

          <div className="srow srow-top">
            <span className="srow-label faint mono-sm">{t("settings.baseColor")}</span>
            <div className="srow-ctl">
              <ColorPicker
                variant="base"
                accent={basePreset}
                hex={baseHex}
                presets={basePresets}
                label="settings.baseColor"
                customLabel="settings.customBaseColor"
                maxValue={0.32}
                onAccent={(name) => {
                  const preset = basePresets.find((item) => item.name === name);
                  if (preset) {
                    update({ baseColor: preset.name === "default" ? undefined : preset.hex });
                  }
                }}
                onHex={(hex) => update({ baseColor: hex })}
              />
              <button
                type="button"
                className="btn btn-sm"
                disabled={!draft.baseColor}
                onClick={() => update({ baseColor: undefined })}
              >
                {t("settings.resetBaseColor")}
              </button>
            </div>
          </div>

          <div className="srow srow-top">
            <span className="srow-label faint mono-sm">{t("settings.textColor")}</span>
            <div className="srow-ctl">
              <button
                type="button"
                className={"btn btn-sm" + (draft.textColor ? "" : " btn-accent")}
                aria-pressed={!draft.textColor}
                onClick={() => update({ textColor: undefined })}
              >
                {t("settings.textColorAuto")}
              </button>
              <ColorPicker
                accent={textPreset}
                hex={textHex}
                presets={TEXT_PRESETS}
                label="settings.textColor"
                customLabel="settings.customTextColor"
                onAccent={(name) => {
                  const preset = TEXT_PRESETS.find((item) => item.name === name);
                  if (preset) update({ textColor: preset.hex });
                }}
                onHex={(hex) => update({ textColor: hex })}
              />
            </div>
          </div>

          <div className="srow srow-stack">
            <span className="srow-label faint mono-sm">{t("settings.theme")}</span>
            <div className="theme-grid" role="radiogroup" aria-label={t("settings.theme")}>
              {BUILTIN_THEMES.map((theme) => {
                const active = draft.theme === theme.id;
                return (
                  <button
                    key={theme.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    className={"theme-card" + (active ? " active" : "")}
                    onClick={() => update({ theme: theme.id, baseColor: undefined })}
                  >
                    {active ? <span className="theme-card-badge" aria-hidden>✓</span> : null}
                    <span className="theme-preview" data-preview={theme.id}>
                      <span className="theme-preview-bar" />
                      <span className="theme-preview-side" />
                      <span className="theme-preview-panel" />
                      <span
                        className="theme-preview-accent"
                        style={{ background: theme.accent ?? accentHex }}
                      />
                    </span>
                    <span className="theme-card-text">
                      <span className="theme-card-name">{t(theme.label)}</span>
                      <span className="theme-card-note faint">{t(theme.note)}</span>
                    </span>
                  </button>
                );
              })}
              {themes.map((theme) => {
                const id = `custom:${theme.id}`;
                const active = draft.theme === id;
                return (
                  <div key={id} className="theme-card-wrap">
                    <button
                      type="button"
                      role="radio"
                      aria-checked={active}
                      className={"theme-card" + (active ? " active" : "")}
                      onClick={() => update({ theme: id, baseColor: undefined })}
                    >
                      {active ? <span className="theme-card-badge" aria-hidden>✓</span> : null}
                      <span className="theme-preview" data-preview={theme.base}>
                        <span className="theme-preview-bar" />
                        <span className="theme-preview-side" />
                        <span className="theme-preview-panel" />
                        <span
                          className="theme-preview-accent"
                          style={{ background: themeAccent(theme.base) ?? accentHex }}
                        />
                      </span>
                      <span className="theme-card-text">
                        <span className="theme-card-name" title={theme.name}>{theme.name}</span>
                        <span className="theme-card-note faint">{baseLabel(theme.base)}</span>
                      </span>
                    </button>
                    <button
                      type="button"
                      className="theme-card-del"
                      title={`${t("settings.deleteTheme")}: ${theme.name}`}
                      aria-label={`${t("settings.deleteTheme")}: ${theme.name}`}
                      onClick={() => void deleteTheme(theme.id)}
                    >
                      x
                    </button>
                  </div>
                );
              })}
            </div>
          </div>

          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.themeCustom")}</span>
            <div className="srow-ctl">
              {themes.length === 0 ? (
                <span className="faint mono-sm">{t("settings.noCustomThemes")}</span>
              ) : null}
              <button type="button" className="btn btn-sm" onClick={importThemeFile}>
                {t("settings.importTheme")}
              </button>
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
              {wallpaperPreview ? (
                <div className="wallpaper-text-sample">
                  <span>{t("settings.textColorSample")}</span>
                  <span className="wallpaper-text-sample-dim">{t("settings.textColorSampleDim")}</span>
                </div>
              ) : (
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
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.wallpaperDim")}</span>
            <div className="srow-ctl">
              <Slider className="ctl-range" value={ui.wallpaperDim} min={0} max={0.7} step={0.01}
                onChange={(value) => updateUi({ wallpaperDim: value })} />
              <span className="ctl-value mono-sm">{Math.round(ui.wallpaperDim * 100)}%</span>
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.wallpaperBlur")}</span>
            <div className="srow-ctl">
              <Slider className="ctl-range" value={ui.wallpaperBlur} min={0} max={12} step={1}
                onChange={(value) => updateUi({ wallpaperBlur: value })} />
              <span className="ctl-value mono-sm">{Math.round(ui.wallpaperBlur)}{t("settings.px")}</span>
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

        <Panel title={t("settings.lyricsProviders")}>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.lyricsGenius")}</span>
            <div className="srow-ctl">
              <Toggle
                checked={draft.lyricsGenius}
                label={t("settings.lyricsGenius")}
                onChange={(value) => update({ lyricsGenius: value })}
              />
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.lyricsOvh")}</span>
            <div className="srow-ctl">
              <Toggle
                checked={draft.lyricsOvh}
                label={t("settings.lyricsOvh")}
                onChange={(value) => update({ lyricsOvh: value })}
              />
            </div>
          </div>
          <div className="srow">
            <span className="srow-label faint mono-sm">{t("settings.lyricsLegal")}</span>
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
            {(diagnostics?.lyricsProviders ?? [])
              .filter((provider) => provider.calls > 0)
              .map((provider) => (
              <Fragment key={provider.provider}>
                <dt className="faint">{provider.provider}</dt>
                <dd>
                  {t("settings.providerSummary", {
                    calls: provider.calls,
                    ok: provider.successes,
                    err: provider.errors + provider.unavailable,
                    rate: provider.rateLimited,
                    ms: provider.calls > 0 ? Math.round(provider.totalMs / provider.calls) : 0,
                  })}
                </dd>
              </Fragment>
            ))}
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
