import { useI18n } from "../i18n";
import { formatBytes, formatDuration } from "../lib/format";
import { useHub } from "../state/app-state";

export function StatusBar() {
  const { info, diagnostics, modules } = useHub();
  const { t } = useI18n();
  const active = modules.filter((module) => module.enabled).length;

  return (
    <footer className="statusbar">
      <span className="statusbar-item">
        <span className="dot" /> <b>{t("status.ready")}</b>
      </span>
      <span className="statusbar-item">
        {t("status.modules")} <b>{active}/{modules.length}</b>
      </span>
      <span className="statusbar-item">
        {t("status.sandboxes")} <b>{diagnostics?.wasmInstances ?? "-"}</b>
      </span>
      <span className="grow" />
      <span className="statusbar-item">
        {t("status.startup")} <b>{formatDuration(info?.startupMs ?? 0)}</b>
      </span>
      <span className="statusbar-item">
        {t("status.uptime")} <b>{formatDuration(info?.uptimeMs ?? 0)}</b>
      </span>
      <span className="statusbar-item">
        {t("status.rss")} <b>{diagnostics ? formatBytes(diagnostics.rssBytes) : "-"}</b>
      </span>
      <span className="statusbar-item">
        v{info?.version ?? "-"} <span className="caret" />
      </span>
    </footer>
  );
}
