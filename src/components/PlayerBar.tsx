import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent,
} from "react";

import { Icon } from "./Icon";
import { SourceMark } from "./TrackRow";
import { useI18n } from "../i18n";
import {
  beginStreamLoad,
  type AudioStreamPort,
  type PendingStreamLoad,
  type StreamLoadTimers,
} from "../lib/audio-stream-loader";
import {
  initialStatus,
  PlaybackRecovery,
  transportMode,
  transportShowsPause,
  type RecoveryFailure,
  type RecoveryPhase,
  type RecoveryStatus,
  type StreamLink,
} from "../lib/playback-recovery";
import { decodeTrackKey, encodeTrackKey, trackKeyOf } from "../lib/track-key";
import { useHub } from "../state/app-state";

const VOLUME_STEP = 0.05;
/** A load that never produces metadata is a failure, not a frozen player. */
const LOAD_TIMEOUT_MS = 20000;
const STREAM_TIMERS: StreamLoadTimers = {
  after: (callback, delayMs) => window.setTimeout(callback, delayMs),
  cancel: (handle) => window.clearTimeout(handle),
};

/**
 * Phases in which a pending recovery job owns the element: a reload by the
 * declarative effect would race that job. `buffering` and `stalled` are not
 * included because they can describe an ordinary resume with no job running.
 */
function recoveryOwnsLink(phase: RecoveryPhase): boolean {
  return (
    phase === "resolving" ||
    phase === "retrying" ||
    phase === "waiting-network" ||
    phase === "failed"
  );
}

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
    modules,
    playbackPosition,
    playbackDuration,
    lyricLine,
    setLyricLine,
    ui,
    volume,
    setVolume,
    navigate,
    controlMedia,
    refreshMediaStream,
    registerPlaybackToggle,
    reportTransportPlaying,
    setPlayback,
    setDockOpen,
    setDockTab,
    requestCollectionSearch,
  } = useHub();
  const [previousVolume, setPreviousVolume] = useState(volume || 0.8);
  const [hoverSeek, setHoverSeek] = useState<number | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const volumeValue = useRef(volume);

  const track = media?.track ?? null;
  // Yandex likes are account state, local likes are stored by the shell; the
  // player can toggle either through the same control.
  const canLike = track !== null;
  const trackIdentity = track ? encodeTrackKey(trackKeyOf(track)) : null;
  const playing = media?.playing ?? false;
  const url = media?.url ?? null;
  const total = playbackDuration > 0 ? playbackDuration : (track?.durationMs ?? 0) / 1000;

  useEffect(() => {
    volumeValue.current = volume;
  }, [volume]);

  // The link that is currently in the element. The key includes the host
  // revision, so a refreshed signature reloads even when its URL text is the
  // same. `ownsElement` is set while the recovery adapter is loading, which
  // keeps this effect from starting a second load for the same link.
  const loadedKey = useRef<string | null>(null);
  const loadedIdentity = useRef<string | null>(null);
  const positionValue = useRef(0);
  const pendingLoad = useRef<PendingStreamLoad | null>(null);
  const ownsElement = useRef(false);
  const phaseValue = useRef<RecoveryPhase>("idle");
  const [recoveryStatus, setRecoveryStatus] = useState<RecoveryStatus>(initialStatus);

  /**
   * Cancels the pending metadata wait. The promise rejects with `cancelled`,
   * which the recovery treats as a stale job, and a late `loadedmetadata`
   * event is ignored because the load is already settled.
   */
  const cancelPendingLoad = useCallback(() => {
    const load = pendingLoad.current;
    pendingLoad.current = null;
    ownsElement.current = false;
    load?.cancel();
  }, []);

  // Waits for metadata, restores the saved position and only then starts
  // playback. A reload of the same URL is a full `load()` on purpose: an
  // element that failed must fetch the resource again.
  const loadStream = useCallback(
    (identity: string, link: StreamLink, position: number): Promise<void> => {
      const audio = audioRef.current;
      if (!audio) {
        return Promise.reject({
          code: "media",
          retryable: true,
        } satisfies RecoveryFailure);
      }
      cancelPendingLoad();
      ownsElement.current = true;
      loadedIdentity.current = identity;
      loadedKey.current = `${link.revision}:${link.url}`;

      const port: AudioStreamPort = {
        get errorCode() {
          return audio.error?.code;
        },
        get duration() {
          return audio.duration;
        },
        pause: () => audio.pause(),
        setSource: (nextUrl) => {
          audio.src = nextUrl;
          audio.load();
        },
        play: () => audio.play(),
        setPosition: (seconds) => {
          audio.currentTime = seconds;
        },
        listen: (type, listener) => {
          audio.addEventListener(type, listener);
          return () => audio.removeEventListener(type, listener);
        },
      };

      let settled = false;
      let created: PendingStreamLoad | null = null;
      created = beginStreamLoad({
        audio: port,
        url: link.url,
        position,
        timeoutMs: LOAD_TIMEOUT_MS,
        timers: STREAM_TIMERS,
        onPosition: (start, duration) => {
          positionValue.current = start;
          setPlayback(start, duration);
        },
        onSettled: () => {
          settled = true;
          if (pendingLoad.current === created) {
            pendingLoad.current = null;
            ownsElement.current = false;
          }
        },
      });
      pendingLoad.current = created;
      // A scripted element may settle synchronously inside `setSource`.
      if (settled) {
        pendingLoad.current = null;
        ownsElement.current = false;
      }
      return created.promise;
    },
    [cancelPendingLoad, setPlayback],
  );

  const resolveStream = useCallback(
    async (identity: string): Promise<StreamLink> => {
      const key = decodeTrackKey(identity);
      if (!key) {
        throw {
          code: "unsupported",
          message: "the player lost the source of the current track",
          retryable: false,
        } satisfies RecoveryFailure;
      }
      const next = await refreshMediaStream(key.trackId, key.source);
      if (!next.url) {
        throw {
          code: "api",
          message: "the host returned no stream",
          retryable: true,
        } satisfies RecoveryFailure;
      }
      return { url: next.url, revision: next.streamRevision };
    },
    [refreshMediaStream],
  );

  const recovery = useMemo(
    () =>
      new PlaybackRecovery({
        resolve: resolveStream,
        load: loadStream,
        schedule: (callback, delayMs) => window.setTimeout(callback, delayMs),
        cancel: (handle) => window.clearTimeout(handle),
        random: () => Math.random(),
        isOnline: () => navigator.onLine !== false,
        report: (status) => {
          phaseValue.current = status.phase;
          setRecoveryStatus(status);
        },
      }),
    [resolveStream, loadStream],
  );

  /**
   * A declarative `play()` rejection is not necessarily an autoplay block:
   * the element may have hit an expired link or a decode error. The recovery
   * classifies the DOM error and decides whether to reload or to ask for a
   * fresh signature.
   */
  const handlePlayRejection = useCallback(
    (identity: string, error: unknown) => {
      recovery.notifyPlayRejected(
        identity,
        error,
        audioRef.current?.error?.code,
        positionValue.current,
      );
    },
    [recovery],
  );

  useEffect(() => {
    recovery.adopt(
      trackIdentity,
      url ? { url, revision: media?.streamRevision ?? 0 } : null,
      playing,
    );
  }, [recovery, trackIdentity, url, media?.streamRevision, playing]);

  useEffect(() => {
    const online = () => recovery.notifyOnline();
    const offline = () => recovery.notifyOffline();
    window.addEventListener("online", online);
    window.addEventListener("offline", offline);
    return () => {
      window.removeEventListener("online", online);
      window.removeEventListener("offline", offline);
    };
  }, [recovery]);

  useEffect(() => () => recovery.manualPause(), [recovery]);

  useEffect(() => {
    const audio = audioRef.current;
    if (!audio) return;
    if (!url) {
      // A close/unload must invalidate a metadata wait before the corresponding
      // host state event arrives. `cancelPendingLoad` rejects the load, so a
      // late `loadedmetadata` cannot start playback.
      const hadSource = loadedKey.current !== null;
      cancelPendingLoad();
      audio.pause();
      if (hadSource) {
        audio.removeAttribute("src");
        audio.load();
      }
      loadedKey.current = null;
      loadedIdentity.current = null;
      positionValue.current = 0;
      return;
    }
    // A pause from anywhere (keyboard, dock, host command) must also cancel a
    // recovery load that has not produced metadata yet; otherwise its handler
    // would start playback after the pause.
    if (!playing) cancelPendingLoad();
    const identity = trackIdentity ?? "";
    const key = `${media?.streamRevision ?? 0}:${url}`;
    const changed = loadedIdentity.current !== identity;

    // A new track belongs to a new recovery cycle: its first load is normal.
    if (changed) {
      cancelPendingLoad();
      loadedIdentity.current = identity;
      loadedKey.current = key;
      audio.src = url;
      audio.load();
      positionValue.current = 0;
      setPlayback(0, (track?.durationMs ?? 0) / 1000);
      setLyricLine(null);
      if (playing) {
        const attempt = audio.play();
        attempt?.catch((error: unknown) => handlePlayRejection(identity, error));
      } else {
        audio.pause();
      }
      return;
    }

    if (loadedKey.current === key) {
      if (!playing) {
        audio.pause();
        return;
      }
      if (ownsElement.current || recoveryOwnsLink(phaseValue.current)) return;
      if (audio.error) {
        // `play()` cannot revive a resource that failed to load; ask recovery
        // for a fresh attempt instead of leaving the element dead.
        recovery.manualPlay();
        return;
      }
      if (audio.paused) {
        const attempt = audio.play();
        attempt?.catch((error: unknown) => handlePlayRejection(identity, error));
      }
      return;
    }

    // The same track got a new link. While recovery is active it loads the
    // link itself; otherwise this is an external refresh and the shell loads it.
    if (ownsElement.current || recoveryOwnsLink(phaseValue.current)) return;
    loadedKey.current = key;
    audio.src = url;
    audio.load();
    if (playing) {
      const attempt = audio.play();
      attempt?.catch((error: unknown) => handlePlayRejection(identity, error));
    } else {
      audio.pause();
    }
  }, [
    url,
    media?.streamRevision,
    playing,
    trackIdentity,
    track?.durationMs,
    recovery,
    cancelPendingLoad,
    handlePlayRejection,
    setPlayback,
    setLyricLine,
  ]);

  useEffect(() => {
    if (audioRef.current) audioRef.current.volume = volume;
  }, [volume]);

  useEffect(() => {
    const onSeek = (event: Event) => {
      const detail = (
        event as CustomEvent<{ source?: string; trackId: string; seconds: number }>
      ).detail;
      if (!detail || !Number.isFinite(detail.seconds)) return;
      if (!track || !trackIdentity) return;
      const key = trackKeyOf(track);
      if (detail.trackId !== key.trackId) return;
      // An event without a source comes from a legacy caller and addresses the
      // current track by its id. An explicit different source is a different
      // recording with the same id and must never move this element.
      if (detail.source !== undefined && detail.source !== key.source) return;
      const audio = audioRef.current;
      if (!audio) return;
      const limit = media?.preview ? 30 : total > 0 ? total : audio.duration;
      if (!Number.isFinite(limit) || limit <= 0) return;
      const next = clamp(detail.seconds, 0, limit);
      audio.currentTime = next;
      positionValue.current = next;
      recovery.notePosition(next);
      setPlayback(next, audio.duration);
    };
    window.addEventListener("hub://seek", onSeek);
    return () => window.removeEventListener("hub://seek", onSeek);
  }, [track, trackIdentity, media?.preview, total, setPlayback, recovery]);

  const changeVolume = (next: number) => {
    const value = clamp(next, 0, 1);
    if (value > 0) setPreviousVolume(value);
    volumeValue.current = value;
    setVolume(value);
  };

  const toggleMute = () => changeVolume(volume > 0 ? 0 : previousVolume || 0.8);

  /**
   * Album and artist pages belong to the music module, not to the service
   * that happened to start playback (`ewo.collection` owns its own queue).
   */
  const musicModule = modules.find(
    (module) => module.id === "yandex.music" && module.enabled,
  )?.id;

  const openInModule = (action: string) => {
    if (!musicModule) return;
    navigate({ name: "module", id: musicModule, action, token: Date.now() });
  };

  /**
   * Opens every recording of an artist in the collection.
   *
   * The Yandex catalogue knows its artists by id, so the module renders the
   * artist page itself. The external catalogue has no ids: the shell asks the
   * core for the recordings of that name and opens the collection with them.
   */
  const openArtistInCatalog = (artist: string) => {
    if (!musicModule) return;
    requestCollectionSearch(artist, "artist");
    openInModule("tab:library");
  };

  const describeRecovery = (status: RecoveryStatus): string => {
    switch (status.phase) {
      case "resolving":
        return status.reason === "decode"
          ? t("player.recoveryDecode")
          : t("player.recoveryResolving");
      case "buffering":
        return t("player.recoveryBuffering");
      case "stalled":
        return t("player.recoveryStalled");
      case "retrying": {
        const seconds = Math.max(1, Math.round((status.retryInMs ?? 1000) / 1000));
        return t("player.recoveryRetrying", { seconds });
      }
      case "waiting-network":
        return t("player.recoveryWaiting");
      case "failed":
        if (status.reason === "auth") return t("player.recoveryAuth");
        if (status.reason === "blocked") return t("player.recoveryBlocked");
        return t("player.recoveryFailed");
      default:
        return "";
    }
  };

  const recoveryVisible =
    recoveryStatus.phase === "resolving" ||
    recoveryStatus.phase === "buffering" ||
    recoveryStatus.phase === "stalled" ||
    recoveryStatus.phase === "retrying" ||
    recoveryStatus.phase === "waiting-network" ||
    recoveryStatus.phase === "failed";
  const recoveryLine = describeRecovery(recoveryStatus);

  const retryNow = useCallback(() => {
    cancelPendingLoad();
    if (!playing) void controlMedia("play");
    recovery.manualPlay();
  }, [cancelPendingLoad, controlMedia, playing, recovery]);

  const haltRecovery = useCallback(() => {
    cancelPendingLoad();
    recovery.manualPause();
  }, [cancelPendingLoad, recovery]);

  /**
   * The only user Play/Pause implementation. The player button, the global
   * Space shortcut and the command palette all reach this function through
   * `togglePlayback`, so `failed` is always retried instead of toggled.
   */
  const toggleTransport = useCallback(() => {
    const mode = transportMode(recoveryStatus.phase, playing);
    if (mode === "retry") {
      retryNow();
      return;
    }
    if (mode === "pause") haltRecovery();
    void controlMedia(mode);
  }, [controlMedia, haltRecovery, playing, recoveryStatus.phase, retryNow]);
  const transportPlaying = transportShowsPause(recoveryStatus.phase, playing);

  const changeTrack = useCallback(
    (action: "previous" | "next" | "stop") => {
      // A skip/close must invalidate a pending recovery load immediately, not
      // only after the host state event arrives over IPC.
      haltRecovery();
      void controlMedia(action);
    },
    [controlMedia, haltRecovery],
  );

  useEffect(() => {
    registerPlaybackToggle(toggleTransport);
    return () => registerPlaybackToggle(null);
  }, [registerPlaybackToggle, toggleTransport]);

  useEffect(() => {
    reportTransportPlaying(transportPlaying);
  }, [reportTransportPlaying, transportPlaying]);

  useEffect(
    () => () => {
      reportTransportPlaying(false);
    },
    [reportTransportPlaying],
  );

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
          onTimeUpdate={(event) => {
            const value = event.currentTarget.currentTime;
            positionValue.current = value;
            recovery.notePosition(value);
            setPlayback(value, event.currentTarget.duration);
          }}
          onLoadedMetadata={(event) => {
            if (Number.isFinite(event.currentTarget.duration)) {
              setPlayback(event.currentTarget.currentTime, event.currentTarget.duration);
            }
          }}
          onWaiting={() => {
            if (trackIdentity && url) recovery.notifyStalled(trackIdentity, positionValue.current);
          }}
          onStalled={() => {
            if (trackIdentity && url) recovery.notifyStalled(trackIdentity, positionValue.current);
          }}
          onPlaying={() => {
            if (trackIdentity) recovery.notifyPlaying(trackIdentity);
          }}
          onEnded={() =>
            void controlMedia((media?.queue.length ?? 0) > 1 || media?.station ? "ended" : "stop")
          }
          onError={(event) => {
            if (trackIdentity && playing) {
              recovery.notifyMediaError(
                trackIdentity,
                event.currentTarget.error?.code ?? 0,
                positionValue.current,
              );
            }
          }}
        />

        {track ? (
          <>
            {track.coverUrl ? (
              track.albumId ? (
                <button
                  type="button"
                  className="player-cover player-link player-cover-button"
                  onClick={() => openInModule(`open:album:${track.albumId}`)}
                  title={t("player.openAlbum")}
                  aria-label={t("player.openAlbum")}
                >
                  <img src={track.coverUrl} alt="" draggable={false} />
                </button>
              ) : (
                <img
                  className="player-cover"
                  src={track.coverUrl}
                  alt=""
                  draggable={false}
                />
              )
            ) : (
              <div className="player-cover player-cover-empty">[~]</div>
            )}

            <div className="player-meta">
              <div className="player-title-line">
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
                <SourceMark source={track.source ?? "yandex"} />
              </div>
              {media?.error ? (
                <div className="player-sub player-error" title={media.error}>
                  {track.source === "local" ? t("local.playbackError") : media.error}
                </div>
              ) : recoveryVisible ? (
                <div
                  className={`player-sub player-recovery${
                    recoveryStatus.phase === "failed" ? " player-recovery-failed" : ""
                  }`}
                  title={recoveryLine}
                >
                  <span className="player-recovery-text">{recoveryLine}</span>
                  {recoveryStatus.phase === "failed" ? (
                    <button type="button" className="player-retry player-link" onClick={retryNow}>
                      {t("player.recoveryRetry")}
                    </button>
                  ) : recoveryStatus.phase === "retrying" ? (
                    <span className="player-recovery-attempt">
                      {t("player.recoveryAttempt", {
                        attempt: recoveryStatus.attempt,
                        total: recoveryStatus.maxAttempts,
                      })}
                    </span>
                  ) : null}
                </div>
              ) : (
                <div className="player-sub">
                  <span className="player-artists">
                    {(track.artists.length > 0 ? track.artists : [t("player.unknownArtist")]).map(
                      (artist, index) => {
                        const artistId = track.artistIds?.[index];
                        // The external catalogue has no artist ids, but its
                        // recordings are still searchable by name.
                        const openable = Boolean(artistId) || track.source === "hitmoz";
                        return (
                          <span key={`${artist}-${index}`}>
                            {index > 0 ? <span className="player-sep">, </span> : null}
                            {openable ? (
                              <button
                                type="button"
                                className="player-artist player-link"
                                onClick={() =>
                                  artistId
                                    ? openInModule(`open:artist:${artistId}`)
                                    : openArtistInCatalog(artist)
                                }
                                title={artistId ? t("player.openArtist") : t("player.openArtistCatalog")}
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
                onClick={() => changeTrack("previous")}
                data-tip={t("player.previous")}
                aria-label={t("player.previous")}
              >
                <Icon name="prev" />
              </button>
              <button
                type="button"
                className="player-btn player-btn-main"
                onClick={toggleTransport}
                data-tip={transportPlaying ? t("player.pause") : t("player.play")}
                aria-label={transportPlaying ? t("player.pause") : t("player.play")}
              >
                <Icon name={transportPlaying ? "pause" : "play"} />
              </button>
              <button
                type="button"
                className="player-btn"
                onClick={() => changeTrack("next")}
                data-tip={t("player.next")}
                aria-label={t("player.next")}
              >
                <Icon name="next" />
              </button>
              {canLike ? (
                <button
                  type="button"
                  className={`player-btn player-like${track.liked ? " active" : ""}`}
                  onClick={() => void controlMedia("like")}
                  data-tip={track.liked ? t("player.unlike") : t("player.like")}
                  aria-label={track.liked ? t("player.unlike") : t("player.like")}
                >
                  <Icon name="like" />
                </button>
              ) : null}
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
              onClick={() => changeTrack("stop")}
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
