import { useCallback, useRef, useState } from "react";

import { useI18n } from "../i18n";
import { errorMessage, useHub } from "../state/app-state";
import { hub } from "./ipc";
import type { MediaTrack } from "./types";

export function canStartTrackWave(track: MediaTrack): boolean {
  const source = track.source ?? "yandex";
  return ["yandex", "hitmoz", "drivemusic"].includes(source) ||
    (["fkcensor", "liberty"].includes(source) && track.artists.length > 0);
}

export function useTrackWave(onModuleAction?: (action: string) => void) {
  const { navigate, notify } = useHub();
  const { t } = useI18n();
  const [building, setBuilding] = useState(false);
  const pending = useRef(false);
  const start = useCallback(async (track: MediaTrack) => {
    if (!canStartTrackWave(track) || pending.current) return;
    const source = track.source ?? "yandex";
    pending.current = true;
    setBuilding(true);
    try {
      const result = await hub.startTrackWave({ ...track, source });
      if (result.error) {
        notify(t(result.error === "original_version_unavailable" ? "player.originalUnavailable"
          : result.error === "track_wave_empty" ? "player.trackWaveEmpty" : "player.trackWaveError"), undefined, "error");
        return;
      }
      if (result.waveSeed?.id === track.id && result.waveSeed.source === source) {
        if (onModuleAction) onModuleAction("tab:wave");
        else navigate({ name: "module", id: "yandex.music", action: "tab:wave" });
      }
    } catch (err) {
      notify(errorMessage(err) || t("player.trackWaveError"), undefined, "error");
    } finally {
      pending.current = false;
      setBuilding(false);
    }
  }, [navigate, notify, onModuleAction, t]);
  return { start, building };
}
