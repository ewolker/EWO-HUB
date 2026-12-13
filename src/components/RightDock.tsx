import { useRef, useState, type PointerEvent } from "react";

import { Icon } from "./Icon";
import { Kanji } from "./Kanji";
import { LyricsPanel } from "./LyricsPanel";
import { QueuePanel } from "./QueuePanel";
import { useI18n } from "../i18n";
import { DOCK_DEFAULT, DOCK_MAX, DOCK_MIN } from "../lib/ui-settings";
import { useHub } from "../state/app-state";

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

export function RightDock() {
  const { ui, media, setDockOpen, setDockTab, updateUi } = useHub();
  const { t } = useI18n();
  const drag = useRef<{ x: number; width: number } | null>(null);
  const [dragWidth, setDragWidth] = useState<number | null>(null);
  if (!ui.dockOpen || !media?.track) return null;

  const width = dragWidth ?? ui.dockWidth;

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { x: event.clientX, width };
    setDragWidth(width);
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (!drag.current) return;
    setDragWidth(
      Math.round(clamp(drag.current.width + drag.current.x - event.clientX, DOCK_MIN, DOCK_MAX)),
    );
  };

  const finishDrag = () => {
    if (!drag.current) return;
    drag.current = null;
    if (dragWidth !== null) updateUi({ dockWidth: dragWidth });
    setDragWidth(null);
  };

  const resetWidth = () => {
    drag.current = null;
    setDragWidth(null);
    updateUi({ dockWidth: DOCK_DEFAULT });
  };

  return (
    <aside
      className={`right-dock${dragWidth !== null ? " dragging" : ""}`}
      style={{ width: `${width}px` }}
    >
      <div
        className="dock-resizer"
        role="separator"
        aria-orientation="vertical"
        title={t("dock.resetWidth")}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={finishDrag}
        onPointerCancel={finishDrag}
        onDoubleClick={resetWidth}
      />
      <div className="dock-head">
        <button
          type="button"
          className={`dock-tab${ui.dockTab === "text" ? " active" : ""}`}
          onClick={() => setDockTab("text")}
          data-tip={t("dock.text")}
          aria-label={t("dock.text")}
        >
          <Icon name="lyrics" />
        </button>
        <button
          type="button"
          className={`dock-tab${ui.dockTab === "queue" ? " active" : ""}`}
          onClick={() => setDockTab("queue")}
          data-tip={t("dock.queue")}
          aria-label={t("dock.queue")}
        >
          <Icon name="queue" />
        </button>
        <Kanji k="decor.signal" className="dock-kanji" />
        <span className="grow" />
        <button
          type="button"
          className="dock-tool"
          data-tip={t("dock.close")}
          aria-label={t("dock.close")}
          onClick={() => setDockOpen(false)}
        >
          <Icon name="close" />
        </button>
      </div>
      {ui.dockTab === "text" ? <LyricsPanel /> : <QueuePanel />}
      {dragWidth !== null ? (
        <span className="dock-width-badge">{t("sidebar.width", { value: String(width) })}</span>
      ) : null}
    </aside>
  );
}
