import { Fragment, useRef, useState, type DragEvent } from "react";

import { useI18n } from "../i18n";
import type { MediaTrack } from "../lib/types";
import { hub } from "../lib/ipc";
import { canStartTrackWave, useTrackWave } from "../lib/use-track-wave";
import { errorMessage, useHub } from "../state/app-state";
import { SourceMark, TrackDislike, TrackMenu, TrackMenuItems } from "./TrackRow";

export function QueuePanel() {
  const { t } = useI18n();
  const { media, controlMedia, restoreQueue, notify } = useHub();
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const queue = media?.queue ?? [];
  const currentIndex = media?.index ?? 0;
  const wave = useTrackWave();
  const mix = media?.station === "ewo:mix";
  const setDislike = (track: MediaTrack, disliked: boolean) => {
    void hub.setQueueDislike(track, disliked).catch((err) => notify(errorMessage(err), undefined, "error"));
  };

  const clear = () => {
    if (!media || queue.length <= 1) return;
    const scrollTop = listRef.current?.scrollTop ?? 0;
    void controlMedia("clearQueue").then((cleared) => {
      if (!cleared || cleared.queue.length !== 1) return;
      notify(t("dock.clear"), {
        label: t("common.undo"),
        run: () => {
          void restoreQueue(cleared.revision).then(() => {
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

  const renderTrack = (track: MediaTrack, index: number) => {
    const disliked = media?.dislikedTracks?.some((key) => key.source === (track.source ?? "yandex") && key.trackId === track.id) ?? false;
    return (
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
        disabled={disliked}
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
      {mix ? <TrackDislike disliked={disliked} onClick={() => setDislike(track, !disliked)} /> : null}
      <TrackMenu label={t("collection.actions")} above={index > 1 && index >= queue.length - 2}>
        <TrackMenuItems track={track} play={() => void controlMedia(`jump:${index}`)} playDisabled={disliked}
          wave={canStartTrackWave(track) && !wave.building ? () => void wave.start(track) : undefined}
          dislike={mix ? () => setDislike(track, !disliked) : undefined} disliked={disliked}>
          <button type="button" className="track-menu-item" onClick={() => void controlMedia(`remove:${index}`)}>{t("dock.remove")}</button>
        </TrackMenuItems>
      </TrackMenu>
    </div>
    );
  };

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
      {wave.building ? <p role="status" className="dock-note">{t("player.trackWaveBuilding")}</p> : null}
      <div className="dock-queue" ref={listRef} onDragOver={dragOverList}>
        {queue.length === 0 ? (
          <p className="dock-note">{t("dock.queueEmpty")}</p>
        ) : (
          queue.map((track, index) => (
            <Fragment key={`${track.source}-${track.id}-${index}`}>
              {media?.mixStart === index && index > currentIndex && <p className="dock-note">{t("player.nextMix")}</p>}
              {renderTrack(track, index)}
            </Fragment>
          ))
        )}
      </div>
    </div>
  );
}
