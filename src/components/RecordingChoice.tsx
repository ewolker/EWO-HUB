import { useState } from "react";
import { useI18n } from "../i18n";
import { hub } from "../lib/ipc";
import { alternatives, preferredRows, remember } from "../lib/recording-choice";
import type { ArtistTrack, CollectionTrack } from "../lib/types";
import { useHub } from "../state/app-state";
import { collectionKey, formatTrackDuration, sourceKey } from "./TrackRow";
import type { CollectionKey } from "../lib/types";

export function RecordingChoice({ row }: { row: ArtistTrack }) {
  const { t } = useI18n();
  const { notify } = useHub();
  const options = alternatives(row);
  if (options.length < 2 && !options.some((item) => ["fkcensor", "liberty"].includes(item.source))) return null;
  const current = preferredRows([row])[0];
  const selected = "preferred" in current ? current.preferred : null;
  const save = (choice?: CollectionTrack) => {
    try {
      remember(row.track, choice);
      notify(t("player.choiceSaved"));
    } catch { notify(t("player.choiceError"), undefined, "error"); }
  };
  return <>
    {options.map((item) => {
      const active = selected?.source === item.source && selected.trackId === item.id;
      return <button type="button" className="track-menu-item" key={collectionKey(item)}
        data-recording={item.source} aria-pressed={active} onClick={() => save(item)}>
        {t("player.preferRecording")} {t(sourceKey(item.source) ?? "collection.source.external")} · {formatTrackDuration(item.durationMs)}{active && " ✓"}
      </button>;
    })}
    {selected && <button type="button" data-recording="auto" className="track-menu-item" onClick={() => save()}>{t("player.autoRecording")}</button>}
  </>;
}

export function CollectionRecordingChoice({ track, save }: {
  track: CollectionTrack;
  save: (choice: CollectionKey | null) => void;
}) {
  const { t } = useI18n();
  const { notify } = useHub();
  const [discovered, setDiscovered] = useState<CollectionKey | null>(null);
  const [finding, setFinding] = useState(false);
  const selected = track.savedRecording;
  const choices = [
    { source: track.source, trackId: track.id },
    ...(track.recordingSources ?? []),
    ...(selected ? [selected.key] : []),
    ...(discovered ? [discovered] : []),
  ].filter((key, index, list) =>
    ["yandex", "local", "hitmoz", "drivemusic", "audius", "fkcensor", "liberty"].includes(key.source)
    && list.findIndex((other) => other.source === key.source && other.trackId === key.trackId) === index);
  if (!track.liked) return null;
  return <>
    {choices.map((key) => {
      const active = selected?.key.source === key.source && selected.key.trackId === key.trackId;
      return <button type="button" className="track-menu-item" key={collectionKey({ source: key.source, id: key.trackId })}
        aria-pressed={active} onClick={() => save(key)}>
        {t("player.preferRecording")} {t(sourceKey(key.source) ?? "collection.source.external")}
        {active && selected?.version ? ` · ${selected.version}` : ""}{active && " ✓"}
      </button>;
    })}
    {selected && <button type="button" className="track-menu-item" onClick={() => save(null)}>{t("player.autoRecording")}</button>}
    {track.source !== "local" && !discovered && <button type="button" className="track-menu-item" disabled={finding}
      onClick={() => {
        setFinding(true);
        void hub.automaticCollectionRecording(track).then((value) => setDiscovered(value.key))
          .catch(() => notify(t("player.originalUnavailable"), undefined, "error"))
          .finally(() => setFinding(false));
      }}>{t(finding ? "artist.resolving" : "player.findAlternateRecording")}</button>}
  </>;
}
