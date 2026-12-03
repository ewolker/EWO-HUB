import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { useHub, type Route } from "../state/app-state";

interface NavEntry {
  index: string;
  label: StringKey;
  route: Route;
  key: string;
}

const NAV: NavEntry[] = [
  { index: "01", label: "nav.home", route: { name: "home" }, key: "Ctrl+1" },
  { index: "02", label: "nav.modules", route: { name: "modules" }, key: "Ctrl+2" },
  { index: "03", label: "nav.store", route: { name: "store" }, key: "Ctrl+3" },
  { index: "04", label: "nav.settings", route: { name: "settings" }, key: "Ctrl+4" },
];

function statusDot(status: string): string {
  if (status === "active") return "on";
  if (status === "invalid" || status === "incompatible") return "err";
  if (status === "disabled") return "off";
  return "warn";
}

export function Sidebar() {
  const { route, navigate, modules, info } = useHub();
  const { t } = useI18n();
  const installed = modules.filter((module) => module.enabled);

  return (
    <aside className="sidebar">
      <div className="sidebar-section">{t("sidebar.navigation")}</div>
      <nav className="sidebar-nav">
        {NAV.map((entry) => (
          <button
            key={entry.index}
            type="button"
            className={route.name === entry.route.name ? "nav-item active" : "nav-item"}
            onClick={() => navigate(entry.route)}
          >
            <span className="nav-index">[{entry.index}]</span>
            <span>{t(entry.label)}</span>
            <span className="nav-key">{entry.key}</span>
          </button>
        ))}
      </nav>

      <div className="sidebar-section">{t("sidebar.modules")}</div>
      <div className="sidebar-list">
        {installed.length === 0 ? (
          <div className="faint mono-sm" style={{ padding: "4px 9px" }}>
            {t("sidebar.empty")}
          </div>
        ) : (
          installed.map((module) => (
            <button
              key={module.id}
              type="button"
              className={
                route.name === "module" && route.id === module.id
                  ? "module-link active"
                  : "module-link"
              }
              onClick={() => navigate({ name: "module", id: module.id })}
              title={module.description || module.id}
            >
              <span className={statusDot(module.status)} />
              <span>{module.name}</span>
            </button>
          ))
        )}
      </div>

      <div className="sidebar-footer">
        api {info?.coreApiVersion ?? "-"} · v{info?.version ?? "-"}
      </div>
    </aside>
  );
}
