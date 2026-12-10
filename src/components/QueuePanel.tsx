import { useRef, useState, type DragEvent } from "react";

import { useI18n } from "../i18n";
import type { MediaTrack } from "../lib/types";
import { useHub } from "../state/app-state";
import { SourceMark } from "./TrackRow";

export function QueuePanel() {
  const { t } = useI18n();
  const { media, controlMedia, restoreQueue, notify } = useHub();
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const queue = media?.queue ?? [];
  const currentIndex = media?.index ?? 0;

  const clear = () => {
    if (!media || queue.length <= 1) return;
    const snapshot = { queue: [...queue], index: currentIndex };
    const scrollTop = listRef.current?.scrollTop ?? 0;
    void controlMedia("clearQueue").then(() => {
      notify(t("dock.clear"), {
        label: t("common.undo"),
        run: () => {
          void restoreQueue(snapshot.queue, snapshot.index).then(() => {
            if (listRef.current) listRef.current.scrollTop = scrollTop;
          });
        },
      });
    });
  };

  const dragOverList = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    const box = listRef.current;
    if (!box) return;
    const rect = box.getBoundingClientRect();
    const edge = 28;
    if (event.clientY < rect.top + edge) box.scrollTop -= 14;
    else if (event.clientY > rect.bottom - edge) box.scrollTop += 14;
  };

  const dropOn = (index: number) => {
    if (dragIndex === null || dragIndex === index) return;
    void controlMedia(`move:${dragIndex}:${index}`);
    setDragIndex(null);
  };

  const renderTrack = (track: MediaTrack, index: number) => (
    <div
      key={`${track.source ?? "yandex"}-${track.id}-${index}`}
      className={`dock-track${index === currentIndex ? " active" : ""}`}
      draggable
      onDragStart={() => setDragIndex(index)}
      onDragOver={(event) => event.preventDefault()}
      onDrop={() => dropOn(index)}
      onDragEnd={() => setDragIndex(null)}
      title={t("dock.reorder")}
    >
      {track.coverUrl ? (
        <img className="dock-track-cover" src={track.coverUrl} alt="" draggable={false} />
      ) : (
        <div className="dock-track-cover empty">[~]</div>
      )}
      <button
        type="button"
        className="dock-track-main"
        onClick={() => void controlMedia(`jump:${index}`)}
        title={t("dock.play")}
      >
        <span className="dock-track-title">{track.title}</span>
        <span className="dock-track-sub">{track.artists.join(", ")}</span>
      </button>
      <SourceMark source={track.source ?? "yandex"} />
      {media?.preview && index === currentIndex ? (
        <span className="dock-track-flag" title={t("dock.previewLimit")}>
          30s
        </span>
      ) : null}
      <button
        type="button"
        className="dock-track-remove"
        onClick={() => void controlMedia(`remove:${index}`)}
        title={t("dock.remove")}
      >
        [x]
      </button>
    </div>
  );

  return (
    <div className="dock-pane">
      <div className="dock-subhead">
        <span className="dock-source">
          {t("player.trackNumber", { index: currentIndex + 1, total: queue.length })}
        </span>
        <span className="grow" />
        <button type="button" className="dock-tool" onClick={clear} title={t("dock.clear")}>
          {t("dock.clear")}
        </button>
      </div>
      <div className="dock-queue" ref={listRef} onDragOver={dragOverList}>
        {queue.length === 0 ? (
          <p className="dock-note">{t("dock.queueEmpty")}</p>
        ) : (
          queue.map(renderTrack)
        )}
      </div>
    </div>
  );
}
