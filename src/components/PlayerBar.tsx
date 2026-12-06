import { useCallback, useEffect, useRef, useState, type CSSProperties, type MouseEvent } from "react";

import { Icon } from "./Icon";
import { useI18n } from "../i18n";
import type { MediaTrack } from "../lib/types";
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
    lyricLine,
    setLyricLine,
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

  const loadedTrackId = useRef<string | null>(null);

  // One place loads a track. Every caller starts at zero unless explicitly
  // asked otherwise; no saved seek is ever used as a start position.
  const loadTrack = useCallback(
    (nextTrack: MediaTrack | null, src: string, startAt = 0) => {
      const audio = audioRef.current;
      if (!audio) return;
      const id = nextTrack?.id ?? "";
      const changed = loadedTrackId.current !== id;
      if (audio.getAttribute("src") !== src) {
        audio.src = src;
        audio.load();
      }
      if (changed || startAt > 0) {
        const limit = (nextTrack?.durationMs ?? 0) / 1000;
        const start = changed ? clamp(startAt, 0, limit || 0) : startAt;
        audio.currentTime = start;
        setPlayback(0, limit);
        setLyricLine(null);
      }
      loadedTrackId.current = id;
    },
    [setPlayback, setLyricLine],
  );

  useEffect(() => {
    const audio = audioRef.current;
    if (!audio) return;
    if (!url) {
      audio.pause();
      loadedTrackId.current = null;
      return;
    }
    loadTrack(track, url, 0);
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
  }, [url, playing, track, loadTrack, controlMedia]);

  useEffect(() => {
    if (audioRef.current) audioRef.current.volume = volume;
  }, [volume]);

  useEffect(() => {
    const onSeek = (event: Event) => {
      const detail = (event as CustomEvent<{ trackId: string; seconds: number }>).detail;
      if (!detail || !Number.isFinite(detail.seconds)) return;
      if (!track || detail.trackId !== track.id) return;
      const audio = audioRef.current;
      if (!audio) return;
      const limit = media?.preview ? 30 : total > 0 ? total : audio.duration;
      if (!Number.isFinite(limit) || limit <= 0) return;
      const next = clamp(detail.seconds, 0, limit);
      audio.currentTime = next;
      setPlayback(next, audio.duration);
    };
    window.addEventListener("hub://seek", onSeek);
    return () => window.removeEventListener("hub://seek", onSeek);
  }, [track, media?.preview, total, setPlayback]);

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

  const seekMax = Math.max(1, media?.preview ? 30 : total);
  const seekStyle = {
    "--range-fill": `${clamp((playbackPosition / seekMax) * 100, 0, 100)}%`,
  } as CSSProperties;
  const volumeStyle = { "--range-fill": `${clamp(volume * 100, 0, 100)}%` } as CSSProperties;
  const muted = volume === 0;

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
                      data-tip={t("dock.queue")}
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
              <button
                type="button"
                className="player-btn"
                onClick={() => void controlMedia("previous")}
                data-tip={t("player.previous")}
                aria-label={t("player.previous")}
              >
                <Icon name="prev" />
              </button>
              <button
                type="button"
                className="player-btn player-btn-main"
                onClick={() => void controlMedia("toggle")}
                data-tip={playing ? t("player.pause") : t("player.play")}
                aria-label={playing ? t("player.pause") : t("player.play")}
              >
                <Icon name={playing ? "pause" : "play"} />
              </button>
              <button
                type="button"
                className="player-btn"
                onClick={() => void controlMedia("next")}
                data-tip={t("player.next")}
                aria-label={t("player.next")}
              >
                <Icon name="next" />
              </button>
              <button
                type="button"
                className={`player-btn player-like${track.liked ? " active" : ""}`}
                onClick={() => void controlMedia("like")}
                data-tip={track.liked ? t("player.unlike") : t("player.like")}
                aria-label={track.liked ? t("player.unlike") : t("player.like")}
              >
                <Icon name="like" />
              </button>
              <button
                type="button"
                className={`player-btn${media?.shuffle ? " active" : ""}`}
                onClick={() => void controlMedia("shuffle")}
                data-tip={t("player.shuffle")}
                aria-label={t("player.shuffle")}
              >
                <Icon name="shuffle" />
              </button>
              <button
                type="button"
                className={`player-btn${media?.repeat && media.repeat !== "off" ? " active" : ""}`}
                onClick={() => void controlMedia("repeat")}
                data-tip={repeatLabel}
                aria-label={repeatLabel}
              >
                <Icon name="repeat" />
              </button>
              <button
                type="button"
                className={`player-btn${ui.dockOpen && ui.dockTab === "text" ? " player-btn-main" : ""}`}
                onClick={() => setDockTab("text")}
                data-tip={t("dock.text")}
                aria-label={t("dock.text")}
              >
                <Icon name="lyrics" />
              </button>
              <button
                type="button"
                className={`player-btn${ui.dockOpen && ui.dockTab === "queue" ? " player-btn-main" : ""}`}
                onClick={() => setDockTab("queue")}
                data-tip={t("dock.queue")}
                aria-label={t("dock.queue")}
              >
                <Icon name="queue" />
              </button>
            </div>

            <div className="player-seek" title={seekTooltip}>
              <span className="player-time">{formatTime(playbackPosition)}</span>
              <input
                className="player-range"
                type="range"
                min={0}
                max={seekMax}
                step={1}
                value={Math.min(playbackPosition, seekMax)}
                style={seekStyle}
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
                className={`player-volume-label${muted ? " muted" : ""}`}
                onClick={toggleMute}
                data-tip={muted ? t("player.unmute") : t("player.mute")}
                aria-label={muted ? t("player.unmute") : t("player.mute")}
              >
                <Icon name="volume" />
              </button>
              <span
                className={`player-volume-value${muted ? " muted" : ""}`}
                onClick={toggleMute}
                data-tip={muted ? t("player.unmute") : t("player.mute")}
              >
                {muted
                  ? t("player.muted")
                  : `${String(Math.round(volume * 100)).padStart(3, "0")}%`}
              </span>
              <input
                className={`player-range player-range-volume${muted ? " muted" : ""}`}
                type="range"
                min={0}
                max={1}
                step={0.01}
                value={volume}
                style={volumeStyle}
                onChange={(event) => changeVolume(Number(event.target.value))}
                aria-label={t("player.volume")}
              />
            </div>

            <button
              type="button"
              className="player-btn"
              onClick={() => void controlMedia("stop")}
              data-tip={t("player.close")}
              aria-label={t("player.close")}
            >
              <Icon name="close" />
            </button>
          </>
        ) : null}
      </div>
    </div>
  );
}
