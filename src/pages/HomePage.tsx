import { useEffect, useState } from "react";

import { HubLogo } from "../components/HubLogo";
import { EvaStatusRail } from "../components/EvaDecor";
import { useThemeName } from "../components/Icon";
import { Kanji } from "../components/Kanji";
import { Panel } from "../components/Panel";
import { ResourceMeter } from "../components/ResourceMeter";
import { useI18n } from "../i18n";
import { formatBytes, formatDuration } from "../lib/format";
import { useHub } from "../state/app-state";
import { KANJI_THEMES } from "../lib/themes";

export function HomePage() {
  const { info, modules, diagnostics, systemMetrics, navigate } = useHub();
  const { t } = useI18n();
  const theme = useThemeName();
  const sourceUptime = diagnostics?.uptimeMs ?? info?.uptimeMs;
  const [elapsed, setElapsed] = useState(0);
  const live = KANJI_THEMES.has(theme);
  useEffect(() => {
    if (!live || sourceUptime === undefined) return;
    const start = performance.now();
    let timer: number;
    const update = () => {
      window.clearTimeout(timer);
      if (document.hidden) return;
      const delta = performance.now() - start;
      setElapsed(delta);
      timer = window.setTimeout(update, Math.ceil(1000 - (sourceUptime + delta) % 1000));
    };
    update();
    document.addEventListener("visibilitychange", update);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", update);
    };
  }, [live, sourceUptime]);
  const uptimeMs = sourceUptime === undefined ? null : sourceUptime + (live ? elapsed : 0);
  const installed = modules.filter((module) => module.status === "active");

  return (
    <div className="page">
      <div className="page-head" data-index="00">
        <div>
          <h1 className="page-title">
            EWO HUB
            <Kanji k="decor.home" className="page-kanji" />
          </h1>
          <p className="page-subtitle">
            {t("home.subtitle", {
              api: info?.coreApiVersion ?? "-",
              platform: info?.platform ?? "-",
            })}
          </p>
        </div>
        <HubLogo />
      </div>

      <EvaStatusRail uptimeMs={uptimeMs} />

      <div className="grid-3">
        <Panel title={t("home.runtime")} kanji="decor.runtime">
          <dl className="kv">
            <dt>{t("home.version")}</dt>
            <dd>{info?.version ?? "-"}</dd>
            <dt>{t("home.startup")}</dt>
            <dd>{formatDuration(info?.startupMs ?? 0)}</dd>
            <dt>{t("home.uptime")}</dt>
            <dd>{uptimeMs === null ? "-" : formatDuration(uptimeMs)}</dd>
            {diagnostics ? (
              <>
                <dt>{t("home.memory")}</dt>
                <dd>{formatBytes(diagnostics.rssBytes)}</dd>
                <dt>{t("home.sandboxes")}</dt>
                <dd>{diagnostics.wasmInstances}</dd>
                <dt>{t("home.pluginCalls")}</dt>
                <dd>{diagnostics.pluginCalls}</dd>
              </>
            ) : null}
            <dt>{t("home.dataDir")}</dt>
            <dd className="kv-path">{info?.dataDir ?? "-"}</dd>
          </dl>
        </Panel>

        <Panel title={t("home.modules")} kanji="decor.modulesPage" note={t("home.activeModules", { count: installed.length })}>
          {modules.length === 0 ? (
            <div className="faint mono-sm">{t("home.emptyModules")}</div>
          ) : (
            <dl className="kv">
              {modules.map((module) => (
                <div key={module.id} style={{ display: "contents" }}>
                  <dt>{module.name}</dt>
                  <dd>
                    {module.status} · v{module.version}
                  </dd>
                </div>
              ))}
            </dl>
          )}
        </Panel>

        <Panel title={t("home.system")} kanji="decor.system" note={t("common.live")}>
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
                    <span key={capability} className="tag">
                      {capability}
                    </span>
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
