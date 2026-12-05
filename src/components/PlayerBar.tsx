import { useEffect, useRef, useState, type MouseEvent } from "react";

import { useI18n } from "../i18n";
import { useHub } from "../state/app-state";

const VOLUME_STEP = 0.05;

function formatTime(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "0:00";
  const total = Math.floor(seconds);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

/** Persistent shell player. The stream stays in the core, never in a module. */
export function PlayerBar() {
  const { t } = useI18n();
  const {
    media,
    playbackPosition,
    playbackDuration,
    seekTarget,
    lyricLine,
    ui,
    volume,
    setVolume,
    navigate,
    controlMedia,
    setPlayback,
    setDockOpen,
    setDockTab,
  } = useHub();
  const [previousVolume, setPreviousVolume] = useState(volume || 0.8);
  const [hoverSeek, setHoverSeek] = useState<number | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const volumeValue = useRef(volume);

  const track = media?.track ?? null;
  const playing = media?.playing ?? false;
  const url = media?.url ?? null;
  const total = playbackDuration > 0 ? playbackDuration : (track?.durationMs ?? 0) / 1000;

  useEffect(() => {
    volumeValue.current = volume;
  }, [volume]);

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
      setPlayback(0, (track?.durationMs ?? 0) / 1000);
    }
    if (playing) {
      const attempt = audio.play();
      if (attempt) {
        attempt.catch(() => {
          if (audio.getAttribute("src") !== url) return;
          void controlMedia("pause");
        });
      }
    } else {
      audio.pause();
    }
  }, [url, playing, track?.durationMs, setPlayback, controlMedia]);

  useEffect(() => {
    if (audioRef.current) audioRef.current.volume = volume;
  }, [volume]);

  useEffect(() => {
    if (!seekTarget) return;
    const audio = audioRef.current;
    if (!audio) return;
    const limit = media?.preview ? 30 : total > 0 ? total : audio.duration;
    if (!Number.isFinite(limit) || limit <= 0) return;
    const next = clamp(seekTarget.seconds, 0, limit);
    audio.currentTime = next;
    setPlayback(next, audio.duration);
  }, [seekTarget, media?.preview, total, setPlayback]);

  useEffect(() => {
    const onSeek = (event: Event) => {
      const seconds = (event as CustomEvent<number>).detail;
      if (!Number.isFinite(seconds)) return;
      const audio = audioRef.current;
      if (!audio) return;
      const limit = media?.preview ? 30 : total > 0 ? total : audio.duration;
      if (!Number.isFinite(limit) || limit <= 0) return;
      const next = clamp(seconds, 0, limit);
      audio.currentTime = next;
      setPlayback(next, audio.duration);
    };
    window.addEventListener("hub://seek", onSeek);
    return () => window.removeEventListener("hub://seek", onSeek);
  }, [media?.preview, total, setPlayback]);

  const changeVolume = (next: number) => {
    const value = clamp(next, 0, 1);
    if (value > 0) setPreviousVolume(value);
    volumeValue.current = value;
    setVolume(value);
  };

  const toggleMute = () => changeVolume(volume > 0 ? 0 : previousVolume || 0.8);

  const openInModule = (action: string) => {
    if (!media?.owner) return;
    navigate({ name: "module", id: media.owner, action, token: Date.now() });
  };

  const repeatLabel =
    media?.repeat === "one"
      ? t("player.repeatOne")
      : media?.repeat === "all"
        ? t("player.repeatAll")
        : t("player.repeatOff");

  const seekTooltip =
    hoverSeek === null
      ? t("player.seekHint")
      : `${formatTime(hoverSeek)} / ${formatTime(total)}`;

  const onSeekMove = (event: MouseEvent<HTMLInputElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    if (box.width <= 0) return;
    setHoverSeek(clamp(((event.clientX - box.left) / box.width) * total, 0, total));
  };

  return (
    <div className={`player-shell${track ? "" : " hidden"}`}>
      {ui.miniLyrics && !ui.dockOpen && lyricLine ? (
        <button
          type="button"
          className="player-mini-line"
          title={t("dock.mini")}
          onClick={() => setDockOpen(true)}
        >
          {lyricLine}
          {media?.preview ? (
            <span className="player-flag player-flag-preview" title={t("dock.previewLimit")}>
              30s
            </span>
          ) : null}
        </button>
      ) : null}

      <div className="playerbar">
        <audio
          ref={audioRef}
          preload="metadata"
          onTimeUpdate={(event) => setPlayback(event.currentTarget.currentTime, event.currentTarget.duration)}
          onLoadedMetadata={(event) => {
            if (Number.isFinite(event.currentTarget.duration)) {
              setPlayback(event.currentTarget.currentTime, event.currentTarget.duration);
            }
          }}
          onEnded={() =>
            void controlMedia((media?.queue.length ?? 0) > 1 || media?.station ? "ended" : "stop")
          }
          onError={() => {
            if (media?.playing) void controlMedia("pause");
          }}
        />

        {track ? (
          <>
            {track.coverUrl ? (
              <img
                className="player-cover player-link"
                src={track.coverUrl}
                alt=""
                draggable={false}
                onClick={() => track.albumId && openInModule(`open:album:${track.albumId}`)}
              />
            ) : (
              <div className="player-cover player-cover-empty">[~]</div>
            )}

            <div className="player-meta">
              {track.albumId ? (
                <button
                  type="button"
                  className="player-title player-link"
                  onClick={() => openInModule(`open:album:${track.albumId}`)}
                  title={t("player.openAlbum")}
                >
                  {track.title}
                </button>
              ) : (
                <div className="player-title" title={track.title}>
                  {track.title}
                </div>
              )}
              {media?.error ? (
                <div className="player-sub player-error" title={media.error}>
                  {media.error}
                </div>
              ) : (
                <div className="player-sub">
                  <span className="player-artists">
                    {(track.artists.length > 0 ? track.artists : [t("player.unknownArtist")]).map(
                      (artist, index) => {
                        const hasId = Boolean(track.artistIds?.[index]);
                        return (
                          <span key={`${artist}-${index}`}>
                            {index > 0 ? <span className="player-sep">, </span> : null}
                            {hasId ? (
                              <button
                                type="button"
                                className="player-artist player-link"
                                onClick={() => openInModule(`open:artist:${track.artistIds?.[index]}`)}
                                title={t("player.openArtist")}
                              >
                                {artist}
                              </button>
                            ) : (
                              <span>{artist}</span>
                            )}
                          </span>
                        );
                      },
                    )}
                  </span>
                  {media && media.queue.length > 0 ? (
                    <button
                      type="button"
                      className="player-queue player-link"
                      onClick={() => setDockTab("queue")}
                      title={t("dock.queue")}
                    >
                      {" · "}
                      {t("player.trackNumber", { index: media.index + 1, total: media.queue.length })}
                    </button>
                  ) : null}
                  {media?.preview ? (
                    <span className="player-flag player-flag-preview" title={t("dock.previewLimit")}>
                      {t("player.preview")}
                    </span>
                  ) : null}
                  {media?.station ? (
                    <span className="player-flag player-flag-wave">{t("player.wave")}</span>
                  ) : null}
                </div>
              )}
            </div>

            <div className="player-controls">
              <button type="button" className="player-btn" onClick={() => void controlMedia("previous")} title={t("player.previous")}>
                |&lt;
              </button>
              <button
                type="button"
                className="player-btn player-btn-main"
                onClick={() => void controlMedia("toggle")}
                title={playing ? t("player.pause") : t("player.play")}
              >
                {playing ? "||" : ">"}
              </button>
              <button type="button" className="player-btn" onClick={() => void controlMedia("next")} title={t("player.next")}>
                &gt;|
              </button>
              <button
                type="button"
                className={`player-btn player-like${track.liked ? " active" : ""}`}
                onClick={() => void controlMedia("like")}
                title={track.liked ? t("player.unlike") : t("player.like")}
              >
                &lt;3
              </button>
              <button type="button" className="player-btn" onClick={() => void controlMedia("shuffle")} title={t("player.shuffle")}>
                {media?.shuffle ? "~" : "-"}
              </button>
              <button
                type="button"
                className={`player-btn${media?.repeat && media.repeat !== "off" ? " active" : ""}`}
                onClick={() => void controlMedia("repeat")}
                title={repeatLabel}
              >
                {media?.repeat === "one" ? "1x" : media?.repeat === "all" ? "ax" : "1>"}
              </button>
              <button
                type="button"
                className={`player-btn${ui.dockOpen && ui.dockTab === "text" ? " player-btn-main" : ""}`}
                onClick={() => setDockTab("text")}
                title={t("dock.text")}
              >
                txt
              </button>
              <button
                type="button"
                className={`player-btn${ui.dockOpen && ui.dockTab === "queue" ? " player-btn-main" : ""}`}
                onClick={() => setDockTab("queue")}
                title={t("dock.queue")}
              >
                list
              </button>
            </div>

            <div className="player-seek" title={seekTooltip}>
              <span className="player-time">{formatTime(playbackPosition)}</span>
              <input
                className="player-range"
                type="range"
                min={0}
                max={Math.max(1, media?.preview ? 30 : total)}
                step={1}
                value={Math.min(playbackPosition, media?.preview ? 30 : total || 1)}
                onMouseMove={onSeekMove}
                onMouseLeave={() => setHoverSeek(null)}
                onChange={(event) => {
                  const next = Number(event.target.value);
                  const audio = audioRef.current;
                  const limit = media?.preview ? 30 : total;
                  const limited = clamp(next, 0, limit || 1);
                  if (audio) audio.currentTime = limited;
                  setPlayback(limited, audio?.duration ?? total);
                }}
                aria-label={t("player.seek")}
              />
              <span className="player-time">{formatTime(total)}</span>
            </div>

            <div
              className="player-volume"
              onWheel={(event) => changeVolume(volumeValue.current + (event.deltaY < 0 ? VOLUME_STEP : -VOLUME_STEP))}
            >
              <button
                type="button"
                className="player-volume-label"
                onClick={toggleMute}
                title={volume > 0 ? t("player.mute") : t("player.unmute")}
              >
                {Math.round(volume * 100)}%
              </button>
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

            <button type="button" className="player-btn" onClick={() => void controlMedia("stop")} title={t("player.close")}>
              x
            </button>
          </>
        ) : null}
      </div>
    </div>
  );
}
