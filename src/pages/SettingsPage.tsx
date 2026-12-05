import { useCallback, useEffect, useState } from "react";

import { LocaleSwitch } from "../components/LocaleSwitch";
import { Panel } from "../components/Panel";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { formatBytes, formatDuration, formatTime } from "../lib/format";
import { hub } from "../lib/ipc";
import type { LogEntry, Settings } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

const ACCENTS = ["green", "cyan", "amber", "violet"];
const LOG_LEVELS = ["error", "warn", "info", "debug", "trace"];
const PAGES: Array<[string, StringKey]> = [
  ["home", "nav.home"],
  ["modules", "nav.modules"],
  ["store", "nav.store"],
  ["settings", "nav.settings"],
];
export function SettingsPage() {
  const { settings, diagnostics, saveSettings, notify, ui, updateUi } = useHub();
  const { t } = useI18n();
  const [draft, setDraft] = useState<Settings | null>(settings);
  const [logs, setLogs] = useState<LogEntry[]>([]);

  useEffect(() => {
    setDraft(settings);
  }, [settings]);

  const update = useCallback(
    (patch: Partial<Settings>) => {
      if (!draft) return;
      const next = { ...draft, ...patch };
      setDraft(next);
      void saveSettings(next);
    },
    [draft, saveSettings],
  );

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

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("nav.settings")}</h1>
          <p className="page-subtitle">{t("settings.subtitle")}</p>
        </div>
      </div>

      <div className="grid-2">
        <Panel title={t("settings.appearance")}>
          <div className="row">
            <label className="grow">
              <div className="faint mono-sm">{t("settings.accent")}</div>
              <select
                className="select"
                value={draft.accent}
                onChange={(event) => update({ accent: event.target.value })}
              >
                {ACCENTS.map((accent) => (
                  <option key={accent} value={accent}>
                    {accent}
                  </option>
                ))}
              </select>
            </label>
            <label className="grow">
              <div className="faint mono-sm">
                {t("settings.fontScale", { value: draft.fontScale.toFixed(2) })}
              </div>
              <input
                type="range"
                min={0.8}
                max={1.6}
                step={0.05}
                value={draft.fontScale}
                onChange={(event) => update({ fontScale: Number(event.target.value) })}
              />
            </label>
          </div>

          <div className="row">
            <span className="faint mono-sm grow">{t("settings.language")}</span>
            <LocaleSwitch />
          </div>

          <div className="row">
            <button
              type="button"
              className={`switch ${draft.reducedMotion ? "on" : ""}`}
              onClick={() => update({ reducedMotion: !draft.reducedMotion })}
              aria-label={t("settings.reduceAnimations")}
            />
            <span className="mono-sm">{t("settings.reduceAnimations")}</span>
          </div>
        </Panel>

        <Panel title={t("settings.layout")}>
          <div className="row">
            <button
              type="button"
              className={`switch ${ui.miniLyrics ? "on" : ""}`}
              onClick={() => updateUi({ miniLyrics: !ui.miniLyrics })}
              aria-label={t("settings.miniLyrics")}
            />
            <span className="mono-sm">{t("settings.miniLyrics")}</span>
          </div>
          <div className="row">
            <button
              type="button"
              className={`switch ${ui.karaokeAutoScroll ? "on" : ""}`}
              onClick={() => updateUi({ karaokeAutoScroll: !ui.karaokeAutoScroll })}
              aria-label={t("settings.karaokeAutoScroll")}
            />
            <span className="mono-sm">{t("settings.karaokeAutoScroll")}</span>
          </div>
          <label className="row">
            <span className="faint mono-sm grow">{t("settings.density")}</span>
            <select
              className="select"
              value={ui.density}
              onChange={(event) =>
                updateUi({ density: event.target.value as "normal" | "compact" })
              }
            >
              <option value="normal">{t("settings.densityNormal")}</option>
              <option value="compact">{t("settings.densityCompact")}</option>
            </select>
          </label>
          <div className="row">
            <button type="button" className="btn btn-sm" onClick={() => updateUi({ sidebarWidth: 260, dockWidth: 380 })}>
              {t("settings.resetPanels")}
            </button>
          </div>
        </Panel>

        <Panel title={t("settings.behaviour")}>
          <label className="row">
            <span className="faint mono-sm grow">{t("settings.startupPage")}</span>
            <select
              className="select"
              value={draft.startupPage}
              onChange={(event) => update({ startupPage: event.target.value })}
            >
              {PAGES.map(([value, label]) => (
                <option key={value} value={value}>
                  {t(label)}
                </option>
              ))}
            </select>
          </label>

          <label className="row">
            <span className="faint mono-sm grow">{t("settings.tickInterval")}</span>
            <input
              className="input"
              type="number"
              min={250}
              max={10000}
              step={250}
              value={draft.tickIntervalMs}
              onChange={(event) => update({ tickIntervalMs: Number(event.target.value) })}
            />
            <span className="faint mono-sm">{t("settings.ms")}</span>
          </label>

          <label className="row">
            <span className="faint mono-sm grow">{t("settings.logLevel")}</span>
            <select
              className="select"
              value={draft.logLevel}
              onChange={(event) => update({ logLevel: event.target.value })}
            >
              {LOG_LEVELS.map((level) => (
                <option key={level} value={level}>
                  {level}
                </option>
              ))}
            </select>
          </label>

          <label className="row">
            <span className="faint mono-sm grow">{t("settings.logBuffer")}</span>
            <input
              className="input"
              type="number"
              min={32}
              max={4096}
              step={32}
              value={draft.maxLogEntries}
              onChange={(event) => update({ maxLogEntries: Number(event.target.value) })}
            />
            <span className="faint mono-sm">{t("settings.entries")}</span>
          </label>
        </Panel>

        <Panel title={t("settings.diagnostics")} note={t("common.live")}>
          <dl className="kv">
            <dt>{t("home.startup")}</dt>
            <dd>{formatDuration(diagnostics?.startupMs ?? 0)}</dd>
            <dt>{t("home.uptime")}</dt>
            <dd>{formatDuration(diagnostics?.uptimeMs ?? 0)}</dd>
            <dt>{t("settings.workingSet")}</dt>
            <dd>{formatBytes(diagnostics?.rssBytes ?? 0)}</dd>
            <dt>{t("settings.committed")}</dt>
            <dd>{formatBytes(diagnostics?.virtualBytes ?? 0)}</dd>
            <dt>{t("settings.modules")}</dt>
            <dd>
              {diagnostics?.modulesEnabled ?? 0} / {diagnostics?.modulesInstalled ?? 0}
            </dd>
            <dt>{t("home.sandboxes")}</dt>
            <dd>{diagnostics?.wasmInstances ?? 0}</dd>
            <dt>{t("settings.pluginCalls")}</dt>
            <dd>{diagnostics?.pluginCalls ?? 0}</dd>
            <dt>{t("settings.eventSubscribers")}</dt>
            <dd>{diagnostics?.eventSubscribers ?? 0}</dd>
          </dl>
        </Panel>

        <Panel title={t("settings.log")} note={t("settings.logEntries", { count: logs.length })}>
          <div className="row">
            <button type="button" className="btn btn-sm" onClick={reloadLogs}>
              {t("settings.refresh")}
            </button>
          </div>
          <div className="ui-log">
            {logs.length === 0 ? (
              <div className="ui-log-line">
                <span className="ui-log-msg">{t("settings.noEntries")}</span>
              </div>
            ) : (
              logs.map((entry, index) => (
                <div
                  key={index}
                  className={`ui-log-line level-${entry.level.toLowerCase()}`}
                >
                  <span className="ui-log-ts">{formatTime(entry.ts)}</span>
                  <span className="ui-log-msg">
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
