import { useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";

import { Kanji } from "../components/Kanji";
import { Panel } from "../components/Panel";
import { useI18n } from "../i18n";
import { hub } from "../lib/ipc";
import { formatBytes, formatDateTime } from "../lib/format";
import type { ModulePackagePreview } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

interface PendingPackage {
  path: string;
  info: ModulePackagePreview;
}

export function ModulesPage() {
  const { modules, navigate, refreshModules, notify } = useHub();
  const { t } = useI18n();
  const [busy, setBusy] = useState(false);
  const [inspecting, setInspecting] = useState(false);
  const [pending, setPending] = useState<PendingPackage | null>(null);

  const inspectPackage = async () => {
    try {
      const selected = await open({
        multiple: false,
        title: t("modules.packageDialog"),
        filters: [{ name: t("modules.packageFilter"), extensions: ["ehub"] }],
      });
      if (typeof selected !== "string") return;
      setInspecting(true);
      const info = await hub.inspectPackage(selected);
      setPending({ path: selected, info });
    } catch (err) {
      notify(errorMessage(err));
    } finally {
      setInspecting(false);
    }
  };

  const confirmInstall = async () => {
    if (!pending) return;
    try {
      setBusy(true);
      const info = await hub.installPackage(pending.path);
      await refreshModules();
      notify(t("modules.packageInstalled", { name: info.name, version: info.version }));
      setPending(null);
    } catch (err) {
      notify(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const installFolder = async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: t("modules.dialogTitle"),
      });
      if (typeof selected !== "string") return;
      setBusy(true);
      await hub.install(selected);
      await refreshModules();
      notify(t("modules.installed", { path: selected }));
    } catch (err) {
      notify(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const toggle = async (id: string, enabled: boolean) => {
    try {
      await hub.setEnabled(id, enabled);
      await refreshModules();
    } catch (err) {
      notify(errorMessage(err));
    }
  };

  const togglePermission = async (id: string, permission: string, granted: boolean) => {
    try {
      await hub.setPermission(id, permission, granted);
      await refreshModules();
    } catch (err) {
      notify(errorMessage(err));
    }
  };

  const remove = async (id: string, name: string) => {
    try {
      await hub.uninstall(id);
      await refreshModules();
      notify(t("modules.removed", { name }));
    } catch (err) {
      notify(errorMessage(err));
    }
  };

  return (
    <div className="page">
      <div className="page-head" data-index="01">
        <div>
          <h1 className="page-title">
            {t("nav.modules")}
            <Kanji k="decor.modulesPage" className="page-kanji" />
          </h1>
          <p className="page-subtitle">
            {t("modules.subtitle", { count: modules.length })}
          </p>
        </div>
        <div className="row">
          <button
            type="button"
            className="btn btn-accent"
            onClick={inspectPackage}
            disabled={busy || inspecting}
          >
            {inspecting ? t("modules.inspecting") : t("modules.installPackage")}
          </button>
          <button type="button" className="btn" onClick={installFolder} disabled={busy || inspecting}>
            {t("modules.install")}
          </button>
        </div>
      </div>

      {pending ? (
        <section className="panel">
          <header className="panel-head">
            <span className="panel-title">{t("modules.cardTitle")}</span>
            <span className="panel-note">{pending.info.id}</span>
          </header>
          <div className="panel-body">
            <div className="row">
              <b>{pending.info.name}</b>
              <span className="tag">v{pending.info.version}</span>
              <span
                className={`badge ${pending.info.compatible ? "badge-ok" : "badge-err"}`}
              >
                {pending.info.compatible
                  ? t("modules.packageCompatible")
                  : t("modules.packageRejected")}
              </span>
              {pending.info.installedVersion ? (
                <span className="badge badge-warn">
                  {t("modules.packageUpgrade", {
                    from: pending.info.installedVersion,
                    to: pending.info.version,
                  })}
                </span>
              ) : null}
            </div>

            {pending.info.description ? (
              <div className="muted mono-sm">{pending.info.description}</div>
            ) : null}

            <dl className="kv">
              <dt>{t("modules.packageId")}</dt>
              <dd>{pending.info.id}</dd>
              <dt>{t("modules.packageVersion")}</dt>
              <dd>{pending.info.version}</dd>
              <dt>{t("modules.packageApi")}</dt>
              <dd>
                {pending.info.apiVersion} / {pending.info.coreApiVersion}
              </dd>
              <dt>{t("modules.packageFiles")}</dt>
              <dd>{pending.info.fileCount}</dd>
              <dt>{t("modules.packageSize")}</dt>
              <dd>{formatBytes(pending.info.sizeBytes)}</dd>
              <dt>{t("modules.packagePermissions")}</dt>
              <dd>
                {pending.info.permissions.length > 0
                  ? pending.info.permissions.join(", ")
                  : t("modules.packageNoPermissions")}
              </dd>
            </dl>

            {pending.info.compatible ? null : (
              <div className="mono-sm" style={{ color: "var(--amber)" }}>
                {t("modules.packageIncompatible", {
                  api: pending.info.apiVersion,
                  core: pending.info.coreApiVersion,
                })}
              </div>
            )}

            <div className="row">
              <button
                type="button"
                className="btn btn-accent"
                onClick={confirmInstall}
                disabled={busy || !pending.info.compatible}
              >
                {busy ? t("modules.installing") : t("modules.packageInstall")}
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => setPending(null)}
                disabled={busy}
              >
                {t("common.cancel")}
              </button>
              <span className="grow" />
              <span className="faint mono-sm">{pending.path}</span>
            </div>
          </div>
        </section>
      ) : null}

      {modules.length === 0 ? (
        <div className="ui-empty">{t("modules.empty")}</div>
      ) : (
        <div className="grid-2">
          {modules.map((module) => {
            const pendingPermissions = module.permissions.filter(
              (permission) => permission.required && !permission.granted,
            );
            return (
              <section key={module.id} className="panel">
                <header className="panel-head">
                  <span className="panel-title">{module.name}</span>
                  <span className="panel-note">v{module.version}</span>
                </header>
                <div className="panel-body">
                  <div className="row">
                    <span
                      className={`badge ${
                        module.status === "active"
                          ? "badge-ok"
                          : module.status === "disabled"
                            ? ""
                            : "badge-err"
                      }`}
                    >
                      {module.status}
                    </span>
                    <span className="tag">api {module.apiVersion}</span>
                    <span className="tag">{module.runtime}</span>
                    {module.builtin ? <span className="tag">{t("modules.builtin")}</span> : null}
                    {pendingPermissions.length > 0 ? (
                      <span className="badge badge-warn">
                        {t("modules.permissionsPending", { count: pendingPermissions.length })}
                      </span>
                    ) : null}
                  </div>

                  <div className="muted mono-sm">{module.description || module.id}</div>

                  {module.statusDetail ? (
                    <div className="mono-sm" style={{ color: "var(--amber)" }}>
                      {module.statusDetail}
                    </div>
                  ) : null}

                  <div className="row">
                    <button
                      type="button"
                      className={`switch ${module.enabled ? "on" : ""}`}
                      aria-label={t("modules.enable")}
                      onClick={() => toggle(module.id, !module.enabled)}
                    />
                    <span className="faint mono-sm">
                      {module.enabled ? t("modules.enabled") : t("modules.disabled")}
                    </span>
                    <span className="grow" />
                    <span className="faint mono-sm">
                      {t("modules.installedAt", { date: formatDateTime(Number(module.installedAt)) })}
                    </span>
                  </div>

                  {module.permissions.length > 0 ? (
                    <table className="table">
                      <thead>
                        <tr>
                          <th>{t("modules.permission")}</th>
                          <th>{t("modules.risk")}</th>
                          <th>{t("modules.state")}</th>
                          <th />
                        </tr>
                      </thead>
                      <tbody>
                        {module.permissions
                          .filter((permission) => permission.required || permission.granted)
                          .map((permission) => (
                            <tr key={permission.name}>
                              <td>
                                {permission.name}
                                <div className="faint mono-sm">{permission.description}</div>
                              </td>
                              <td>{permission.risk}</td>
                              <td>
                                {permission.granted ? (
                                  <span className="badge badge-ok">{t("modules.granted")}</span>
                                ) : permission.implicit ? (
                                  <span className="badge">{t("modules.implicit")}</span>
                                ) : (
                                  <span className="badge badge-warn">{t("modules.denied")}</span>
                                )}
                              </td>
                              <td>
                                {permission.implicit ? null : (
                                  <button
                                    type="button"
                                    className="btn btn-sm"
                                    onClick={() =>
                                      togglePermission(
                                        module.id,
                                        permission.name,
                                        !permission.granted,
                                      )
                                    }
                                  >
                                    {permission.granted ? t("modules.revoke") : t("modules.grant")}
                                  </button>
                                )}
                              </td>
                            </tr>
                          ))}
                      </tbody>
                    </table>
                  ) : null}

                  <div className="row">
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={module.status !== "active"}
                      onClick={() => navigate({ name: "module", id: module.id })}
                    >
                      {t("common.open")}
                    </button>
                    <span className="grow" />
                    <button
                      type="button"
                      className="btn btn-sm btn-danger"
                      onClick={() => remove(module.id, module.name)}
                    >
                      {t("modules.uninstall")}
                    </button>
                  </div>
                </div>
              </section>
            );
          })}
        </div>
      )}

      <h2 className="section-title">{t("modules.howLoaded")}</h2>
      <Panel title={t("modules.sandbox")} note="wasmtime">
        <div className="muted mono-sm">{t("modules.sandboxText")}</div>
      </Panel>
    </div>
  );
}
