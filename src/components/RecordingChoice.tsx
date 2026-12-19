import { useI18n } from "../i18n";
import { alternatives, preferredRows, remember } from "../lib/recording-choice";
import type { ArtistTrack, CollectionTrack } from "../lib/types";
import { useHub } from "../state/app-state";
import { collectionKey, formatTrackDuration, sourceKey } from "./TrackRow";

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
