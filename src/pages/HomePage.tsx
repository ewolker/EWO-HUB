import { useEffect, useState } from "react";

import { HubLogo } from "../components/HubLogo";
import { Panel } from "../components/Panel";
import { ResourceMeter } from "../components/ResourceMeter";
import { useI18n } from "../i18n";
import { formatBytes, formatDuration } from "../lib/format";
import { useHub } from "../state/app-state";

function useClock(locale: string) {
  const [now, setNow] = useState(() => new Date());

  useEffect(() => {
    const timer = window.setInterval(() => setNow(new Date()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  const time = new Intl.DateTimeFormat(locale === "ru" ? "ru-RU" : "en-US", {
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  }).format(now);
  const date = new Intl.DateTimeFormat(locale === "ru" ? "ru-RU" : "en-US", {
    weekday: "short",
    day: "numeric",
    month: "long",
  }).format(now);

  return { time, date };
}

export function HomePage() {
  const { info, modules, diagnostics, systemMetrics, navigate } = useHub();
  const { t, locale } = useI18n();
  const { time, date } = useClock(locale);
  const installed = modules.filter((module) => module.status === "active");

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1 className="page-title">EWO HUB</h1>
          <p className="page-subtitle">
            {t("home.subtitle", {
              api: info?.coreApiVersion ?? "-",
              platform: info?.platform ?? "-",
            })}
          </p>
        </div>
        <div className="head-clock">
          <div className="clock-block">
            <div className="clock-time">{time}</div>
            <div className="clock-date">{date}</div>
          </div>
          <div className="clock-sep" />
          <HubLogo />
        </div>
      </div>

      <div className="grid-3">
        <Panel title={t("home.runtime")}>
          <dl className="kv">
            <dt>{t("home.version")}</dt>
            <dd>{info?.version ?? "-"}</dd>
            <dt>{t("home.startup")}</dt>
            <dd>{formatDuration(info?.startupMs ?? 0)}</dd>
            <dt>{t("home.uptime")}</dt>
            <dd>{formatDuration(info?.uptimeMs ?? 0)}</dd>
            <dt>{t("home.memory")}</dt>
            <dd>{diagnostics ? formatBytes(diagnostics.rssBytes) : "-"}</dd>
            <dt>{t("home.sandboxes")}</dt>
            <dd>{diagnostics ? diagnostics.wasmInstances : "-"}</dd>
            <dt>{t("home.pluginCalls")}</dt>
            <dd>{diagnostics ? diagnostics.pluginCalls : "-"}</dd>
            <dt>{t("home.dataDir")}</dt>
            <dd className="kv-path">{info?.dataDir ?? "-"}</dd>
          </dl>
        </Panel>

        <Panel title={t("home.modules")} note={t("home.activeModules", { count: installed.length })}>
          {modules.length === 0 ? (
            <div className="faint mono-sm">{t("home.emptyModules")}</div>
          ) : (
            <dl className="kv">
              {modules.map((module) => (
                <div key={module.id} style={{ display: "contents" }}>
                  <dt>{module.name}</dt>
                  <dd>{module.status} · v{module.version}</dd>
                </div>
              ))}
            </dl>
          )}
        </Panel>

        <Panel title={t("home.system")} note={t("common.live")}>
          {systemMetrics ? (
            <div className="meters">
              <ResourceMeter
                label={t("home.cpu")}
                value={`${systemMetrics.cpuPercent.toFixed(0)}% · ${t("home.cores", {
                  count: systemMetrics.cpuCores,
                })}`}
                percent={systemMetrics.cpuPercent}
                tone="accent"
              />
              <ResourceMeter
                label={t("home.memory")}
                value={t("home.memoryUsed", {
                  used: formatBytes(systemMetrics.memoryUsedBytes),
                  total: formatBytes(systemMetrics.memoryTotalBytes),
                })}
                percent={systemMetrics.memoryPercent}
              />
              <ResourceMeter
                label={`${t("home.disk")} ${systemMetrics.diskLabel}`}
                value={t("home.diskFree", {
                  free: formatBytes(systemMetrics.diskFreeBytes),
                  total: formatBytes(systemMetrics.diskTotalBytes),
                })}
                percent={systemMetrics.diskPercent}
              />
            </div>
          ) : (
            <div className="faint mono-sm">—</div>
          )}
        </Panel>
      </div>

      <h2 className="section-title">{t("home.installedModules")}</h2>
      {installed.length === 0 ? (
        <div className="ui-empty">{t("home.emptyModules")}</div>
      ) : (
        <div className="grid-2">
          {installed.map((module) => (
            <section key={module.id} className="panel">
              <header className="panel-head">
                <span className="panel-title">{module.name}</span>
                <span className="panel-note">v{module.version}</span>
              </header>
              <div className="panel-body">
                <div className="muted mono-sm">{module.description || module.id}</div>
                <div className="row">
                  <span className="badge badge-ok">{module.runtime}</span>
                  {module.capabilities.map((capability) => (
                    <span key={capability} className="tag">{capability}</span>
                  ))}
                  <button
                    type="button"
                    className="btn btn-accent btn-sm"
                    onClick={() => navigate({ name: "module", id: module.id })}
                  >
                    {t("common.open")}
                  </button>
                </div>
              </div>
            </section>
          ))}
        </div>
      )}
    </div>
  );
}
