import { useRef, useState, type PointerEvent } from "react";

import { HexEmblem } from "./EvaDecor";
import { Icon, type IconName } from "./Icon";
import { Kanji } from "./Kanji";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import {
  SIDEBAR_DEFAULT,
  SIDEBAR_MAX,
  SIDEBAR_MIN,
  SIDEBAR_RAIL,
} from "../lib/ui-settings";
import { useHub, type Route } from "../state/app-state";

interface NavEntry {
  index: string;
  label: StringKey;
  icon: IconName;
  route: Route;
  key: string;
}

const NAV: NavEntry[] = [
  { index: "01", label: "nav.home", icon: "home", route: { name: "home" }, key: "Ctrl+1" },
  { index: "02", label: "nav.modules", icon: "modules", route: { name: "modules" }, key: "Ctrl+2" },
  { index: "03", label: "nav.store", icon: "catalog", route: { name: "store" }, key: "Ctrl+3" },
  { index: "04", label: "nav.settings", icon: "settings", route: { name: "settings" }, key: "Ctrl+4" },
];

function statusDot(status: string): string {
  if (status === "active") return "on";
  if (status === "invalid" || status === "incompatible") return "err";
  if (status === "disabled") return "off";
  return "warn";
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

export function Sidebar() {
  const {
    route,
    navigate,
    modules,
    info,
    ui,
    setSidebarCollapsed,
    setSidebarWidth,
  } = useHub();
  const { t } = useI18n();
  const installed = modules.filter((module) => module.enabled);
  const drag = useRef<{ x: number; width: number } | null>(null);
  const [dragWidth, setDragWidth] = useState<number | null>(null);

  const collapsed = ui.sidebarCollapsed && dragWidth === null;
  const width = collapsed ? SIDEBAR_RAIL : (dragWidth ?? ui.sidebarWidth);

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { x: event.clientX, width };
    setDragWidth(width);
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (!drag.current) return;
    const next = clamp(
      Math.round(drag.current.width + event.clientX - drag.current.x),
      SIDEBAR_MIN,
      SIDEBAR_MAX,
    );
    setDragWidth(next);
  };

  const finishDrag = () => {
    if (!drag.current) return;
    drag.current = null;
    const next = Math.round(dragWidth ?? SIDEBAR_DEFAULT);
    setSidebarWidth(next);
    setSidebarCollapsed(false);
    setDragWidth(null);
  };

  const resetWidth = () => {
    drag.current = null;
    setDragWidth(null);
    setSidebarWidth(SIDEBAR_DEFAULT);
    setSidebarCollapsed(false);
  };

  const isActive = (entry: NavEntry) =>
    route.name === entry.route.name ||
    (entry.route.name === "modules" && route.name === "module");

  return (
    <aside
      className={`sidebar${collapsed ? " collapsed" : ""}${dragWidth !== null ? " dragging" : ""}`}
      style={{ width: `${width}px` }}
    >
      {collapsed ? (
        <nav className="sidebar-rail" aria-label={t("sidebar.navigation")}>
          <button
            type="button"
            className="rail-button rail-toggle"
            data-tip={t("sidebar.expand")}
            aria-label={t("sidebar.expand")}
            aria-expanded={false}
            onClick={() => setSidebarCollapsed(false)}
          >
            <Icon name="expand" />
          </button>
          {NAV.map((entry) => (
            <button
              key={entry.index}
              type="button"
              className={`rail-button${isActive(entry) ? " active" : ""}`}
              title={t(entry.label)}
              onClick={() => navigate(entry.route)}
            >
              {entry.index}
            </button>
          ))}
          <div className="rail-divider" />
          {installed.map((module) => (
            <button
              key={module.id}
              type="button"
              className={
                route.name === "module" && route.id === module.id
                  ? "rail-button active"
                  : "rail-button"
              }
              title={module.name}
              onClick={() => navigate({ name: "module", id: module.id })}
            >
              <span className={statusDot(module.status)} />
              {module.name.slice(0, 1).toUpperCase()}
            </button>
          ))}
        </nav>
      ) : (
        <>
          <div className="sidebar-head-row">
            <div className="sidebar-section">
              {t("sidebar.navigation")}
              <Kanji k="decor.nav" className="sidebar-kanji" />
            </div>
            <button
              type="button"
              className="sidebar-collapse"
              data-tip={t("sidebar.toggle")}
              aria-label={t("sidebar.toggle")}
              aria-expanded={true}
              onClick={() => setSidebarCollapsed(true)}
            >
              <Icon name="collapse" />
            </button>
          </div>
          <nav className="sidebar-nav">
            {NAV.map((entry) => (
              <button
                key={entry.index}
                type="button"
                className={isActive(entry) ? "nav-item active" : "nav-item"}
                onClick={() => navigate(entry.route)}
              >
                <Icon name={entry.icon} className="nav-icon" />
                <span className="nav-index">[{entry.index}]</span>
                <span>{t(entry.label)}</span>
                <span className="nav-key">{entry.key}</span>
              </button>
            ))}
          </nav>

          <div className="sidebar-section">
            {t("sidebar.modules")}
            <Kanji k="decor.modules" className="sidebar-kanji" />
          </div>
          <div className="sidebar-list">
            {installed.length === 0 ? (
              <div className="faint mono-sm sidebar-empty">{t("sidebar.empty")}</div>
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
            <HexEmblem className="sidebar-hex" />
            <span className="sidebar-footer-text">
              api {info?.coreApiVersion ?? "-"} · v{info?.version ?? "-"}
            </span>
            <Kanji k="decor.hub" className="sidebar-footer-kanji" />
          </div>
        </>
      )}

      <div
        className="sidebar-resizer"
        role="separator"
        aria-orientation="vertical"
        aria-label={t("sidebar.resetWidth")}
        title={t("sidebar.resetWidth")}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={finishDrag}
        onPointerCancel={finishDrag}
        onDoubleClick={resetWidth}
      />
      {dragWidth !== null ? (
        <span className="sidebar-width-badge">
          {t("sidebar.width", { value: String(width) })}
        </span>
      ) : null}
    </aside>
  );
}
