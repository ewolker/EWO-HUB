import { useEffect, useState } from "react";

import { Kanji } from "../components/Kanji";
import { Panel } from "../components/Panel";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { hub } from "../lib/ipc";
import type { CatalogItem } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

const CATALOG_TEXT: Record<string, { summary: StringKey; notes: StringKey }> = {
  "hub.demo.diagnostics": {
    summary: "store.summary.diagnostics",
    notes: "store.notes.diagnostics",
  },
  "hub.im.telegram": { summary: "store.summary.telegram", notes: "store.notes.telegram" },
  "yandex.music": { summary: "store.summary.music", notes: "store.notes.music" },
};

export function StorePage() {
  const { modules, navigate, notify } = useHub();
  const { t } = useI18n();
  const [catalog, setCatalog] = useState<CatalogItem[]>([]);

  useEffect(() => {
    void (async () => {
      try {
        setCatalog(await hub.catalog());
      } catch (err) {
        notify(errorMessage(err));
      }
    })();
  }, [notify]);

  return (
    <div className="page">
      <div className="page-head" data-index="02">
        <div>
          <h1 className="page-title">
            {t("nav.store")}
            <Kanji k="decor.store" className="page-kanji" />
          </h1>
          <p className="page-subtitle">{t("store.subtitle")}</p>
        </div>
      </div>

      <div className="grid-2">
        {catalog.map((item) => {
          const text = CATALOG_TEXT[item.id];
          const installed = item.status === "installed";
          const planned = item.status === "planned";
          const status = planned
            ? t("store.status.planned")
            : item.status === "available"
              ? t("store.status.available")
              : installed
                ? t("store.installed")
                : item.status;
          return (
            <section key={item.id} className="panel">
              <header className="panel-head">
                <span className="panel-title">{item.name}</span>
                <span className="panel-note">{item.vendor}</span>
              </header>
              <div className="panel-body">
                <div className="row">
                  <span
                    className={`badge ${installed ? "badge-ok" : planned ? "badge-warn" : ""}`}
                  >
                    {status}
                  </span>
                  {!planned ? <span className="faint mono-sm">v{item.version}</span> : null}
                  {item.tags.map((tag) => (
                    <span key={tag} className="tag">
                      {tag}
                    </span>
                  ))}
                </div>
                <div className="muted mono-sm">{text ? t(text.summary) : item.summary}</div>
                <div className="faint mono-sm">{text ? t(text.notes) : item.notes}</div>
                <div className="row">
                  <span className="faint mono-sm">id {item.id}</span>
                  <span className="grow" />
                  {installed ? (
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => navigate({ name: "modules" })}
                    >
                      {t("store.manage")}
                    </button>
                  ) : planned ? (
                    <span className="badge">{t("store.notAvailable")}</span>
                  ) : (
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => {
                        notify(t("store.hint"));
                      }}
                    >
                      {t("store.howToInstall")}
                    </button>
                  )}
                </div>
              </div>
            </section>
          );
        })}
      </div>

      <h2 className="section-title">{t("store.localPackages")}</h2>
      <Panel title={t("store.install")} note={t("store.installNote")}>
        <div className="muted mono-sm">
          {t("store.installText", {
            list:
              modules.length === 0
                ? t("store.none")
                : modules.map((module) => module.id).join(", "),
          })}
        </div>
      </Panel>
    </div>
  );
}
