import {
  useCallback,
  useEffect,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";

import { LocaleSwitch } from "../components/LocaleSwitch";
import { Panel } from "../components/Panel";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { formatBytes, formatDuration, formatTime } from "../lib/format";
import { hub } from "../lib/ipc";
import type { LogEntry, Settings } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

const ACCENTS = [
  { id: "green", swatch: "#35d17f" },
  { id: "cyan", swatch: "#4cc9f0" },
  { id: "amber", swatch: "#f5b942" },
  { id: "violet", swatch: "#a78bfa" },
];
const LOG_LEVELS = ["error", "warn", "info", "debug", "trace"];
const PAGES: Array<[string, StringKey]> = [
  ["home", "nav.home"],
  ["modules", "nav.modules"],
  ["store", "nav.store"],
  ["settings", "nav.settings"],
];

type TabId = "appearance" | "behaviour" | "diagnostics" | "log";
const TABS: Array<[TabId, StringKey]> = [
  ["appearance", "settings.appearance"],
  ["behaviour", "settings.behaviour"],
  ["diagnostics", "settings.diagnostics"],
  ["log", "settings.log"],
];

/** One settings row: label on the left, control on the right. */
function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <label className="field">
      <span className="field-label">{label}</span>
      <span className="field-control">{children}</span>
    </label>
  );
}

export function SettingsPage() {
  const { settings, diagnostics, saveSettings, notify } = useHub();
  const { t } = useI18n();
  const [draft, setDraft] = useState<Settings | null>(settings);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [tab, setTab] = useState<TabId>("appearance");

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

  const appearanceCard = (
    <Panel title={t("settings.appearance")}>
      <div className="settings-grid-2">
        <div className="setting-block">
          <div className="faint mono-sm">{t("settings.accent")}</div>
          <div className="swatches" role="radiogroup" aria-label={t("settings.accent")}>
            {ACCENTS.map((accent) => (
              <button
                key={accent.id}
                type="button"
                role="radio"
                aria-checked={draft.accent === accent.id}
                title={accent.id}
                className={`swatch${draft.accent === accent.id ? " active" : ""}`}
                style={{ "--swatch": accent.swatch } as CSSProperties}
                onClick={() => update({ accent: accent.id })}
              />
            ))}
          </div>
        </div>
        <div className="setting-block">
          <div className="faint mono-sm">
            {t("settings.fontScaleValue")} <span className="value-num">{draft.fontScale.toFixed(2)}</span>
          </div>
          <input
            className="range"
            type="range"
            min={0.8}
            max={1.6}
            step={0.05}
            value={draft.fontScale}
            onChange={(event) => update({ fontScale: Number(event.target.value) })}
          />
        </div>
        <Field label={t("settings.language")}>
          <LocaleSwitch />
        </Field>
      </div>

      <div className="row settings-foot">
        <button
          type="button"
          className={`switch ${draft.reducedMotion ? "on" : ""}`}
          onClick={() => update({ reducedMotion: !draft.reducedMotion })}
          aria-label={t("settings.reduceAnimations")}
          aria-pressed={draft.reducedMotion}
        />
        <span className="mono-sm">{t("settings.reduceAnimations")}</span>
        <span className="faint mono-sm">{t("settings.reduceAnimationsHint")}</span>
      </div>
    </Panel>
  );

  const behaviourCard = (
    <Panel title={t("settings.behaviour")}>
      <Field label={t("settings.startupPage")}>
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
      </Field>

      <Field label={t("settings.tickInterval")}>
        <span className="field-suffix">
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
        </span>
      </Field>

      <Field label={t("settings.logLevel")}>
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
      </Field>

      <Field label={t("settings.logBuffer")}>
        <span className="field-suffix">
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
        </span>
      </Field>
    </Panel>
  );

  const diagnosticsCard = (
    <Panel title={t("settings.diagnostics")} note={t("common.live")}>
      <dl className="kv kv-cols">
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
  );

  const logCard = (
    <Panel title={t("settings.log")} note={t("settings.logEntries", { count: logs.length })}>
      <div className="row log-toolbar">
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
              <span className="ui-log-tag">{entry.target}</span>
              <span className="ui-log-msg">{entry.message}</span>
            </div>
          ))
        )}
      </div>
    </Panel>
  );

  const cards: Record<TabId, ReactNode> = {
    appearance: appearanceCard,
    behaviour: behaviourCard,
    diagnostics: diagnosticsCard,
    log: logCard,
  };

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("nav.settings")}</h1>
          <p className="page-subtitle">{t("settings.subtitle")}</p>
        </div>
      </div>

      <nav className="tabs" role="tablist" aria-label={t("nav.settings")}>
        {TABS.map(([id, label]) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className={`tab${tab === id ? " active" : ""}`}
            onClick={() => setTab(id)}
          >
            {t(label)}
          </button>
        ))}
      </nav>

      {/* Wide window: all four cards in a 2x2 grid. Narrow window: only
          the active tab card, so the tabs stay functional on small sizes. */}
      <div className="settings-cards">{cards[tab]}</div>
      <div className="settings-grid">{cards.appearance}{cards.behaviour}{cards.diagnostics}{cards.log}</div>
    </div>
  );
}
