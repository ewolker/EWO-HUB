import { useEffect, useRef, useState } from "react";

import { useI18n } from "../i18n";
import { hub, onCoreEvent } from "../lib/ipc";
import type { MediaState } from "../lib/types";

const VOLUME_KEY = "ewo.player.volume";

function formatTime(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "0:00";
  const total = Math.floor(seconds);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

function storedVolume(): number {
  const raw = window.localStorage.getItem(VOLUME_KEY);
  if (raw === null) return 0.8;
  const value = Number(raw);
  return Number.isFinite(value) && value >= 0 && value <= 1 ? value : 0.8;
}

/**
 * Persistent audio player of the hub.
 *
 * The element lives outside the module pages, so opening another module never
 * stops the music. The Rust core owns the session; this component only mirrors
 * it and forwards transport commands.
 */
export function PlayerBar() {
  const { t } = useI18n();
  const [state, setState] = useState<MediaState | null>(null);
  const [position, setPosition] = useState(0);
  const [duration, setDuration] = useState(0);
  const [volume, setVolume] = useState(storedVolume);
  const audioRef = useRef<HTMLAudioElement | null>(null);

  useEffect(() => {
    let disposed = false;
    void hub
      .mediaState()
      .then((next) => {
        if (!disposed) setState(next);
      })
      .catch(() => {
        // The player simply stays hidden if the state cannot be read.
      });

    const unlisten = onCoreEvent((event) => {
      if (event.kind === "media" && event.name === "state") {
        setState(event.payload as MediaState);
      }
    });

    return () => {
      disposed = true;
      void unlisten.then((off) => off());
    };
  }, []);

  const url = state?.url ?? null;
  const playing = state?.playing ?? false;
  const track = state?.track ?? null;

  // Load a new stream and follow the play flag of the core.
  useEffect(() => {
    const audio = audioRef.current;
    if (!audio) return;
    if (!url) {
      audio.pause();
      return;
    }
    if (audio.getAttribute("src") !== url) {
      audio.src = url;
      audio.load();
      setPosition(0);
      setDuration((track?.durationMs ?? 0) / 1000);
    }
    if (playing) {
      const attempt = audio.play();
      if (attempt) {
        attempt.catch(() => {
          // Autoplay was blocked or the stream is stale: reflect it instead of
          // showing a pause button for silent audio. A rejection for a track
          // that has already been replaced is ignored.
          if (audio.getAttribute("src") !== url) return;
          void hub
            .controlMedia("pause")
            .then(setState)
            .catch(() => undefined);
        });
      }
    } else {
      audio.pause();
    }
  }, [url, playing, track?.durationMs]);

  useEffect(() => {
    if (audioRef.current) audioRef.current.volume = volume;
  }, [volume]);

  const control = (action: string) => {
    void hub
      .controlMedia(action)
      .then(setState)
      .catch(() => {
        // A failed transport command leaves the last good state in place.
      });
  };

  const changeVolume = (next: number) => {
    setVolume(next);
    window.localStorage.setItem(VOLUME_KEY, String(next));
  };

  const total = duration > 0 ? duration : (track?.durationMs ?? 0) / 1000;

  return (
    <div className={`playerbar ${track ? "" : "hidden"}`}>
      <audio
        ref={audioRef}
        preload="metadata"
        onTimeUpdate={(event) => setPosition(event.currentTarget.currentTime)}
        onLoadedMetadata={(event) => {
          const value = event.currentTarget.duration;
          if (Number.isFinite(value)) setDuration(value);
        }}
        onEnded={() =>
          control((state?.queue.length ?? 0) > 1 || state?.station ? "ended" : "stop")
        }
        onError={() => {
          if (state?.playing) control("pause");
        }}
      />

      {track ? (
        <>
          {track.coverUrl ? (
            <img className="player-cover" src={track.coverUrl} alt="" draggable={false} />
          ) : (
            <div className="player-cover player-cover-empty">[~]</div>
          )}

          <div className="player-meta">
            <div className="player-title" title={state?.error ?? track.title}>
              {track.title}
            </div>
            {state?.error ? (
              <div className="player-sub player-error" title={state.error}>
                {state.error}
              </div>
            ) : (
              <div className="player-sub">
                {track.artists.join(", ") || t("player.unknownArtist")}
                {state && state.queue.length > 1 ? (
                  <span className="player-queue">
                    {" "}
                    · {state.index + 1}/{state.queue.length}
                  </span>
                ) : null}
                {state?.preview ? (
                  <span className="player-flag">{t("player.preview")}</span>
                ) : null}
                {state?.station ? (
                  <span className="player-flag player-flag-wave">{t("player.wave")}</span>
                ) : null}
              </div>
            )}
          </div>

          <div className="player-controls">
            <button
              type="button"
              className="player-btn"
              onClick={() => control("previous")}
              title={t("player.previous")}
            >
              |&lt;
            </button>
            <button
              type="button"
              className="player-btn player-btn-main"
              onClick={() => control("toggle")}
              title={playing ? t("player.pause") : t("player.play")}
            >
              {playing ? "||" : ">"}
            </button>
            <button type="button" className="player-btn" onClick={() => control("next")} title={t("player.next")}>
              &gt;|
            </button>
          </div>

          <div className="player-seek">
            <span className="player-time">{formatTime(position)}</span>
            <input
              className="player-range"
              type="range"
              min={0}
              max={Math.max(1, total)}
              step={1}
              value={Math.min(position, total || 1)}
              onChange={(event) => {
                const next = Number(event.target.value);
                setPosition(next);
                if (audioRef.current) audioRef.current.currentTime = next;
              }}
              aria-label={t("player.seek")}
            />
            <span className="player-time">{formatTime(total)}</span>
          </div>

          <div className="player-volume">
            <span className="player-volume-label" title={t("player.volume")} aria-hidden="true">
              vol
            </span>
            <input
              className="player-range player-range-volume"
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={volume}
              onChange={(event) => changeVolume(Number(event.target.value))}
              aria-label={t("player.volume")}
            />
          </div>

          <button type="button" className="player-btn" onClick={() => control("stop")} title={t("player.close")}>
            x
          </button>
        </>
      ) : null}
    </div>
  );
}
