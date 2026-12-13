import { Kanji } from "./Kanji";
import { useI18n } from "../i18n";
import { formatBytes, formatDuration } from "../lib/format";
import { useHub } from "../state/app-state";

export function StatusBar() {
  const { info, diagnostics, media, modules, settings } = useHub();
  const { t } = useI18n();
  const active = modules.filter((module) => module.enabled).length;
  const detailed = settings?.showInternalLogs ?? false;

  return (
    <footer className="statusbar">
      <span className="statusbar-item">
        <span className="dot" /> <b>{t("status.ready")}</b>
        <Kanji k="decor.ready" className="status-kanji" />
      </span>
      <span className="statusbar-item">
        {t("status.modules")} <b>{active}/{modules.length}</b>
      </span>
      {detailed && diagnostics ? (
        <>
          <span className="statusbar-item">
            {t("status.sandboxes")} <b>{diagnostics.wasmInstances}</b>
          </span>
          <span className="statusbar-item">
            {t("status.startup")} <b>{formatDuration(info?.startupMs ?? 0)}</b>
          </span>
          <span className="statusbar-item">
            {t("status.uptime")} <b>{formatDuration(info?.uptimeMs ?? 0)}</b>
          </span>
          <span className="statusbar-item">
            {t("status.rss")} <b>{formatBytes(diagnostics.rssBytes)}</b>
          </span>
        </>
      ) : null}
      <span className="grow" />
      {media?.track ? (
        <span className="statusbar-item statusbar-hints">{t("status.hints.player")}</span>
      ) : null}
      <span className="statusbar-item statusbar-hints">{t("status.hints")}</span>
      {info?.version ? <span className="statusbar-item">v{info.version}</span> : null}
    </footer>
  );
}
