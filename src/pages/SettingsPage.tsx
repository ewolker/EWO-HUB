import { useCallback, useEffect, useState, type CSSProperties, type ReactNode } from "react";

import { LocaleSwitch } from "../components/LocaleSwitch";
import { Panel } from "../components/Panel";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { formatBytes, formatDuration, formatTime } from "../lib/format";
import { hub } from "../lib/ipc";
import type { LogEntry, Settings } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

const ACCENTS = [
  { id: "green", color: "#35d17f" },
  { id: "cyan", color: "#4cc9f0" },
  { id: "amber", color: "#f5b942" },
  { id: "violet", color: "#a78bfa" },
];
const LOG_LEVELS = ["error", "warn", "info", "debug", "trace"];
const PAGES: Array<[string, StringKey]> = [
  ["home", "nav.home"],
  ["modules", "nav.modules"],
  ["store", "nav.store"],
  ["settings", "nav.settings"],
];

function SettingField({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="settings-field">
      <span className="settings-field-label">{label}</span>
      <span className="settings-field-control">{children}</span>
    </div>
  );
}

export function SettingsPage() {
  const { settings, diagnostics, saveSettings, notify } = useHub();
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

      <div className="settings-layout">
        <Panel title={t("settings.appearance")} className="settings-panel">
          <div className="settings-appearance-grid">
            <div className="settings-setting">
              <div className="faint mono-sm">{t("settings.accent")}</div>
              <div className="settings-swatches" role="radiogroup" aria-label={t("settings.accent")}>
                {ACCENTS.map((accent) => (
                  <button
                    key={accent.id}
                    type="button"
                    role="radio"
                    aria-label={accent.id}
                    aria-checked={draft.accent === accent.id}
                    title={accent.id}
                    className={`settings-swatch${draft.accent === accent.id ? " active" : ""}`}
                    style={{ "--swatch-color": accent.color } as CSSProperties}
                    onClick={() => update({ accent: accent.id })}
                  />
                ))}
              </div>
            </div>

            <div className="settings-setting">
              <div className="settings-value-label">
                <span className="faint mono-sm">{t("settings.fontScale", { value: "" }).replace(/\s*[·:]?\s*$/, "")}</span>
                <span className="settings-value">{draft.fontScale.toFixed(2)}</span>
              </div>
              <input
                className="settings-range"
                type="range"
                min={0.8}
                max={1.6}
                step={0.05}
                value={draft.fontScale}
                aria-label={t("settings.fontScale", { value: draft.fontScale.toFixed(2) })}
                onChange={(event) => update({ fontScale: Number(event.target.value) })}
              />
            </div>

            <SettingField label={t("settings.language")}>
              <LocaleSwitch />
            </SettingField>
          </div>

          <div className="settings-motion-row">
            <button
              type="button"
              className={`switch ${draft.reducedMotion ? "on" : ""}`}
              onClick={() => update({ reducedMotion: !draft.reducedMotion })}
              aria-label={t("settings.reduceAnimations")}
              aria-pressed={draft.reducedMotion}
            />
            <span className="mono-sm">{t("settings.reduceAnimations")}</span>
          </div>
        </Panel>

        <Panel title={t("settings.behaviour")} className="settings-panel">
          <SettingField label={t("settings.startupPage")}>
            <select
              className="select"
              value={draft.startupPage}
              aria-label={t("settings.startupPage")}
              onChange={(event) => update({ startupPage: event.target.value })}
            >
              {PAGES.map(([value, label]) => (
                <option key={value} value={value}>{t(label)}</option>
              ))}
            </select>
          </SettingField>

          <SettingField label={t("settings.tickInterval")}>
            <span className="settings-suffix">
              <input
                className="input"
                type="number"
                min={250}
                max={10000}
                step={250}
                value={draft.tickIntervalMs}
                aria-label={t("settings.tickInterval")}
                onChange={(event) => update({ tickIntervalMs: Number(event.target.value) })}
              />
              <span className="faint mono-sm">{t("settings.ms")}</span>
            </span>
          </SettingField>

          <SettingField label={t("settings.logLevel")}>
            <select
              className="select"
              value={draft.logLevel}
              aria-label={t("settings.logLevel")}
              onChange={(event) => update({ logLevel: event.target.value })}
            >
              {LOG_LEVELS.map((level) => <option key={level} value={level}>{level}</option>)}
            </select>
          </SettingField>

          <SettingField label={t("settings.logBuffer")}>
            <span className="settings-suffix">
              <input
                className="input"
                type="number"
                min={32}
                max={4096}
                step={32}
                value={draft.maxLogEntries}
                aria-label={t("settings.logBuffer")}
                onChange={(event) => update({ maxLogEntries: Number(event.target.value) })}
              />
              <span className="faint mono-sm">{t("settings.entries")}</span>
            </span>
          </SettingField>
        </Panel>

        <Panel title={t("settings.diagnostics")} note={t("common.live")} className="settings-panel">
          <dl className="kv settings-kv">
            <dt>{t("home.startup")}</dt>
            <dd>{formatDuration(diagnostics?.startupMs ?? 0)}</dd>
            <dt>{t("home.uptime")}</dt>
            <dd>{formatDuration(diagnostics?.uptimeMs ?? 0)}</dd>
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

        <Panel
          title={t("settings.log")}
          note={t("settings.logEntries", { count: logs.length })}
          className="settings-panel"
        >
          <div className="settings-log-toolbar">
            <button type="button" className="btn btn-sm" onClick={() => void reloadLogs()}>
              {t("settings.refresh")}
            </button>
          </div>
          <div className="ui-log settings-log" aria-live="polite">
            {logs.length === 0 ? (
              <div className="ui-log-line">
                <span className="ui-log-msg">{t("settings.noEntries")}</span>
              </div>
            ) : (
              logs.map((entry, index) => (
                <div key={index} className={`ui-log-line level-${entry.level.toLowerCase()}`}>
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
