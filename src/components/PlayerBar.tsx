import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent,
} from "react";

import { Icon } from "./Icon";
import { MusicCover } from "./MusicCover";
import { sourceKey, SourceMark, TrackMenu, TrackMenuItems } from "./TrackRow";
import { canStartTrackWave, useTrackWave } from "../lib/use-track-wave";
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

function listenedSeconds(audio: HTMLAudioElement | null): number {
  if (!audio) return 0;
  let seconds = 0;
  const ranges = audio.played;
  for (let i = 0; i < ranges.length; ++i) seconds += ranges.end(i) - ranges.start(i);
  return seconds;
}

function formatTime(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "0:00";
  const total = Math.floor(seconds);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

/** The label of the way back when the artist is opened from a module tab. */
function sectionLabel(section?: string): "search" | "collection" | "wave" | undefined {
  switch (section) {
    case "tab:search": return "search";
    case "tab:library": return "collection";
    case "tab:wave": return "wave";
    default: return undefined;
  }
}

/** Persistent shell player. The stream stays in the core, never in a module. */
export function PlayerBar() {
  const { t } = useI18n();
  const wave = useTrackWave();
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
    route,
    controlMedia,
    refreshMediaStream,
    registerPlaybackToggle,
    reportTransportPlaying,
    setPlayback,
    setDockOpen,
    setDockTab,
  } = useHub();
  const [previousVolume, setPreviousVolume] = useState(volume || 0.8);
  const [hoverSeek, setHoverSeek] = useState<number | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const playerRef = useRef<HTMLDivElement | null>(null);
  const seekRef = useRef<HTMLInputElement | null>(null);
  const volumeValue = useRef(volume);

  const track = media?.track ?? null;
  const [autoMix, setAutoMix] = useState(() => {
    try { return localStorage.getItem("ewo.autoMix") !== "off"; }
    catch { return true; }
  });
  useEffect(() => {
    void controlMedia(autoMix ? "autoMix:on" : "autoMix:off");
    try { localStorage.setItem("ewo.autoMix", autoMix ? "on" : "off"); }
    catch { /* The preference still applies to this session. */ }
  }, [autoMix, controlMedia]);
  const mediaError = media?.error === "artist_audio_unavailable" ? t("artist.noAudio")
    : media?.error === "saved_recording_unavailable" ? t("player.savedRecordingUnavailable")
    : media?.error === "original_version_unavailable" ? t("player.originalUnavailable")
    : media?.error === "track_wave_empty" ? t("player.trackWaveEmpty")
    : media?.error === "mix_empty" ? t("player.mixEmpty") : media?.error;
  // Yandex likes are account state, local likes are stored by the shell; the
  // player can toggle either through the same control.
  const canLike = track !== null;
  const trackIdentity = track ? `${media?.playbackId}:${encodeTrackKey(trackKeyOf(track))}` : null;
  const playing = media?.playing ?? false;
  const url = media?.url ?? null;
  const total = playbackDuration > 0 ? playbackDuration : (track?.durationMs ?? 0) / 1000;
  const seekDuration = media?.preview ? Math.min(total || 30, 30) : total;
  const seekMax = seekDuration || 1;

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
  const pendingSeek = useRef<number | null>(null);
  const previousRanges = useRef(0);
  const attachAudio = useCallback((audio: HTMLAudioElement | null) => {
    if (audioRef.current && audioRef.current !== audio) audioRef.current.pause();
    audioRef.current = audio;
    if (audio) audio.volume = volumeValue.current;
  }, []);
  const pendingLoad = useRef<PendingStreamLoad | null>(null);
  const ownsElement = useRef(false);
  const phaseValue = useRef<RecoveryPhase>("idle");
  const [recoveryStatus, setRecoveryStatus] = useState<RecoveryStatus>(initialStatus);

  const paintProgress = useCallback((seconds: number) => {
    const seek = seekRef.current;
    const player = playerRef.current;
    if (!seek || !player || !Number.isFinite(seconds)) return;
    const limit = Number(seek.max);
    const position = clamp(seconds, 0, limit);
    if (seek.valueAsNumber !== position) seek.valueAsNumber = position;
    player.style.setProperty("--player-progress", String(position / limit));
  }, []);

  const canReadProgress = useCallback((audio: HTMLAudioElement) => (
    audio === audioRef.current && !audio.seeking && audio.readyState > 0 &&
    pendingSeek.current === null && !ownsElement.current && !recoveryOwnsLink(phaseValue.current)
  ), []);

  // Keep the time/lyrics updates on timeupdate. Only the seek control and its
  // fill need to follow the media clock every frame.
  useEffect(() => {
    const audio = audioRef.current;
    if (!audio || !url || !playing) return;
    let frame: number | null = null;
    const start = () => {
      if (frame === null) frame = requestAnimationFrame(update);
    };
    const update = () => {
      frame = null;
      if (audio.paused || audio.ended || audio.readyState < HTMLMediaElement.HAVE_FUTURE_DATA ||
          !canReadProgress(audio)) return;
      paintProgress(audio.currentTime);
      start();
    };
    const stop = () => {
      if (frame !== null) cancelAnimationFrame(frame);
      frame = null;
    };
    audio.addEventListener("playing", start);
    audio.addEventListener("seeked", start);
    const stopEvents = ["pause", "waiting", "seeking", "ended", "emptied", "error"];
    for (const event of stopEvents) audio.addEventListener(event, stop);
    start();
    return () => {
      stop();
      audio.removeEventListener("playing", start);
      audio.removeEventListener("seeked", start);
      for (const event of stopEvents) audio.removeEventListener(event, stop);
    };
  }, [canReadProgress, paintProgress, playing, trackIdentity, url]);

  useLayoutEffect(() => {
    if (loadedIdentity.current !== trackIdentity) {
      paintProgress(0);
      return;
    }
    const audio = audioRef.current;
    paintProgress(audio && canReadProgress(audio) ? audio.currentTime : playbackPosition);
  }, [canReadProgress, paintProgress, playbackPosition, seekMax, trackIdentity]);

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
      previousRanges.current += listenedSeconds(audio);
      pendingSeek.current = position;
      positionValue.current = position;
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
        position: () => positionValue.current,
        timeoutMs: LOAD_TIMEOUT_MS,
        timers: STREAM_TIMERS,
        onPosition: (start, duration) => {
          pendingSeek.current = null;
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
      const key = decodeTrackKey(identity.slice(identity.indexOf(":") + 1));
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
        unavailable: (identity) => {
          const playbackId = Number(identity.slice(0, identity.indexOf(":")));
          if (Number.isSafeInteger(playbackId)) void controlMedia("unavailable", undefined, playbackId);
        },
        report: (status) => {
          phaseValue.current = status.phase;
          setRecoveryStatus(status);
        },
      }),
    [controlMedia, resolveStream, loadStream],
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
      pendingSeek.current = null;
      positionValue.current = 0;
      previousRanges.current = 0;
      setPlayback(0, 0);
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
      pendingSeek.current = null;
      setHoverSeek(null);
      previousRanges.current = 0;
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
    previousRanges.current += listenedSeconds(audio);
    pendingSeek.current = positionValue.current;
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

  const seekTo = useCallback((seconds: number) => {
    const audio = audioRef.current;
    if (!audio || !Number.isFinite(seconds)) return;
    const duration = Number.isFinite(audio.duration) ? audio.duration : total;
    const limit = media?.preview ? Math.min(duration || 30, 30) : duration;
    if (limit <= 0) return;
    const next = clamp(seconds, 0, limit);
    paintProgress(next);
    positionValue.current = next;
    recovery.notePosition(next);
    if (audio.readyState === 0 || audio.error) pendingSeek.current = next;
    else {
      pendingSeek.current = null;
      audio.currentTime = next;
    }
    setPlayback(next, duration);
  }, [media?.preview, paintProgress, recovery, setPlayback, total]);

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
      seekTo(detail.seconds);
    };
    window.addEventListener("hub://seek", onSeek);
    return () => window.removeEventListener("hub://seek", onSeek);
  }, [track, trackIdentity, seekTo]);

  const changeVolume = (next: number) => {
    const value = clamp(next, 0, 1);
    if (value > 0) setPreviousVolume(value);
    volumeValue.current = value;
    setVolume(value);
  };

  const toggleMute = () => changeVolume(volume > 0 ? 0 : previousVolume || 0.8);

  /**
   * Album pages belong to the music module, not to the service
   * that happened to start playback (`ewo.collection` owns its own queue).
   */
  const musicModule = modules.find(
    (module) => module.id === "yandex.music" && module.enabled,
  )?.id;

  const openInModule = (action: string) => {
    if (!musicModule) return;
    navigate({ name: "module", id: musicModule, action, token: Date.now() });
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
    (action: "previous" | "next" | "stop" | "dislike" | "undoDislike") => {
      // A skip/close must invalidate a pending recovery load immediately, not
      // only after the host state event arrives over IPC.
      const heard = Math.floor(previousRanges.current + listenedSeconds(audioRef.current));
      if (action === "stop") haltRecovery();
      void controlMedia(action, heard);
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

  const volumeStyle = { "--player-volume-level": clamp(volume, 0, 1) } as CSSProperties;
  const muted = volume === 0;

  const playbackSource = media?.playbackSource ?? track?.source ?? "yandex";
  const communityEdition = Boolean(url) && (playbackSource === "fkcensor" || playbackSource === "liberty");
  const audioSourceKey = sourceKey(playbackSource);
  const audioSourceName = audioSourceKey ? t(audioSourceKey) : playbackSource;
  const editionLabel = communityEdition ? t("player.uncensoredRecording") : t("player.originalUnverified");
  const editionTip = communityEdition
    ? `${editionLabel} · ${audioSourceName}`
    : `${audioSourceName} · ${t("player.originalUnverifiedHint")}`;
  const timeLabel = `${formatTime(playbackPosition)} / ${formatTime(seekDuration)}`;
  const queueLabel = media?.queue.length
    ? `${t("dock.queue")} · ${t("player.trackNumber", { index: media.index + 1, total: media.queue.length })}`
    : t("dock.queue");

  const onSeekMove = (event: MouseEvent<HTMLInputElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    const thumb = parseFloat(getComputedStyle(event.currentTarget).getPropertyValue("--progress-thumb")) || 0;
    if (box.width <= thumb) return;
    setHoverSeek(clamp((event.clientX - box.left - thumb / 2) / (box.width - thumb), 0, 1) * seekDuration);
  };

  const artistLink = (artist: string, index: number) => (
    artist.trim() ? <button type="button" className="player-artist player-link" title={artist} onClick={() => navigate({
      name: "artist", artist,
      yandexId: (track?.source ?? "yandex") === "yandex" ? track?.artistIds?.[index] : undefined,
      back: route.name === "artist" ? route.back : route,
      backLabel: route.name === "artist"
        ? route.backLabel
        : route.name === "module" && route.id === "yandex.music" ? sectionLabel(route.section) : undefined,
    })}>{artist}</button> : <span>{artist}</span>
  );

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

      <div className="playerbar" ref={playerRef}>
        <audio
          key={trackIdentity}
          ref={attachAudio}
          preload="metadata"
          onTimeUpdate={(event) => {
            const audio = event.currentTarget;
            if (audio !== audioRef.current || audio.seeking || audio.readyState === 0 ||
                pendingSeek.current !== null || ownsElement.current || recoveryOwnsLink(phaseValue.current)) return;
            const value = audio.currentTime;
            positionValue.current = value;
            recovery.notePosition(value);
            setPlayback(value, event.currentTarget.duration);
          }}
          onLoadedMetadata={(event) => {
            const audio = event.currentTarget;
            if (audio !== audioRef.current || ownsElement.current) return;
            if (pendingSeek.current !== null) seekTo(pendingSeek.current);
            else setPlayback(audio.currentTime, audio.duration);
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
          onEnded={(event) => {
            if (event.currentTarget !== audioRef.current || !event.currentTarget.ended || !playing) return;
            const heard = Math.floor(previousRanges.current + listenedSeconds(event.currentTarget));
            void controlMedia("ended", heard, media?.playbackId);
          }}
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
            <div className="player-seek">
              <input
                className="player-range"
                ref={seekRef}
                type="range"
                min={0}
                max={seekMax}
                step="any"
                defaultValue={0}
                onMouseMove={onSeekMove}
                onMouseLeave={() => setHoverSeek(null)}
                onInput={(event) => seekTo(event.currentTarget.valueAsNumber)}
                onKeyDown={(event) => {
                  if (event.altKey || event.metaKey || event.ctrlKey) return;
                  if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                  event.preventDefault();
                  seekTo(positionValue.current + (event.key === "ArrowLeft" ? -1 : 1) * (event.shiftKey ? 30 : 5));
                }}
                aria-label={t("player.seek")}
                aria-valuetext={timeLabel}
              />
              {hoverSeek !== null ? (
                <span className="player-seek-tooltip" aria-hidden="true" style={{ "--seek-preview": hoverSeek / seekMax } as CSSProperties}>
                  {formatTime(hoverSeek)}
                </span>
              ) : null}
            </div>
            <div className="player-track">
              {track.coverUrl && track.albumId ? (
                <button
                  type="button"
                  className="player-cover player-link player-cover-button"
                  onClick={() => openInModule(`open:album:${track.albumId}`)}
                  title={t("player.openAlbum")}
                  aria-label={t("player.openAlbum")}
                >
                  <MusicCover kind="player" url={track.coverUrl} title={track.title} />
                </button>
              ) : <MusicCover kind="player" url={track.coverUrl} title={track.title} />}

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
                  ) : <div className="player-title" title={track.title}>{track.title}</div>}
                  {communityEdition || media?.playbackEditionUnverified ? (
                    <span className={`player-flag player-edition${communityEdition ? " player-edition-original" : ""}`}
                      tabIndex={0} role="img" data-tip={editionTip} aria-label={editionTip}>
                      {communityEdition ? <>
                        <span className="player-edition-label" aria-hidden="true">{editionLabel}</span>
                        <span className="player-edition-symbol" aria-hidden="true">✓</span>
                      </> : <span aria-hidden="true">?</span>}
                    </span>
                  ) : <SourceMark source={playbackSource} />}
                  {media?.preview ? <span className="player-flag player-flag-preview" title={t("dock.previewLimit")}>
                    {t("player.preview")}
                  </span> : null}
                  <TrackMenu label={t("collection.actions")} above>
                    <TrackMenuItems
                      track={track}
                      wave={canStartTrackWave(track) ? () => void wave.start(track) : undefined}
                      dislike={media?.station === "ewo:mix" ? () => changeTrack("dislike") : undefined}
                      disabled={wave.building}
                    />
                    {media?.station === "ewo:mix" && media.lastDislike ? <button type="button" className="track-menu-item" onClick={() => changeTrack("undoDislike")}>{t("player.undoDislike")}: {media.lastDislike.title}</button> : null}
                    <button type="button" className="track-menu-item" aria-pressed={autoMix} onClick={() => setAutoMix(value => !value)}>{t("player.autoMix")} {autoMix ? "✓" : ""}</button>
                  </TrackMenu>
                </div>
                {mediaError ? (
                  <div className="player-sub player-error" title={mediaError}>
                    {track.source === "local" ? t("local.playbackError") : mediaError}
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
                    <span className="player-artists" title={track.artists.join(", ")}>
                      {track.artists.length ? track.artists.map((artist, index) => (
                        <span className="player-credit" key={`${artist}-${index}`}>
                          {index > 0 && <span className="player-sep">, </span>}{artistLink(artist, index)}
                        </span>
                      )) : t("player.unknownArtist")}
                      {track.artists.length > 1 && <>
                        <button type="button" className="player-link artist-count" popoverTarget="player-credits"
                          aria-label={track.artists.join(", ")}>+{track.artists.length - 1}</button>
                        <span key={trackIdentity} id="player-credits" className="artist-list" popover="auto"
                          onClick={(event) => event.currentTarget.hidePopover()}>
                          {track.artists.map((artist, index) => <span key={`${artist}-${index}`}>{artistLink(artist, index)}</span>)}
                        </span>
                      </>}
                    </span>
                  </div>
                )}
                {wave.building ? <span role="status" className="player-wave-status">{t("player.trackWaveBuilding")}</span> : null}
              </div>
            </div>

            <div className="player-controls">
              <button type="button" className="player-btn" onClick={() => void controlMedia("shuffle")}
                disabled={Boolean(media?.station)} aria-pressed={media?.shuffle ?? false}
                data-tip={t("player.shuffle")} aria-label={t("player.shuffle")}>
                <Icon name="shuffle" />
              </button>
              <button
                type="button"
                className="player-btn"
                data-transport="previous"
                onClick={() => changeTrack("previous")}
                data-tip={t("player.previous")}
                aria-label={t("player.previous")}
              >
                <Icon name="prev" />
              </button>
              <button
                type="button"
                className="btn btn-accent player-transport"
                data-transport="play"
                onClick={toggleTransport}
                data-tip={transportPlaying ? t("player.pause") : t("player.play")}
                aria-label={transportPlaying ? t("player.pause") : t("player.play")}
              >
                <Icon name={transportPlaying ? "pause" : "play"} />
              </button>
              <button
                type="button"
                className="player-btn"
                data-transport="next"
                onClick={() => changeTrack("next")}
                data-tip={t("player.next")}
                aria-label={t("player.next")}
              >
                <Icon name="next" />
              </button>
              <button type="button" className="player-btn" onClick={() => void controlMedia("repeat")}
                disabled={media?.station === "ewo:mix"} aria-pressed={media?.repeat === "one" || media?.repeat === "all"}
                data-tip={repeatLabel} aria-label={repeatLabel}>
                <Icon name="repeat" />
                {media?.repeat === "one" ? <span className="player-repeat-count" aria-hidden="true">1</span> : null}
              </button>
              {canLike ? (
                <button
                  type="button"
                  className={`player-btn player-like${track.liked ? " active" : ""}`}
                  onClick={() => void controlMedia("like")}
                  aria-pressed={track.liked}
                  data-tip={track.liked ? t("player.unlike") : t("player.like")}
                  aria-label={track.liked ? t("player.unlike") : t("player.like")}
                >
                  <Icon name="like" />
                </button>
              ) : null}
            </div>

            <div className="player-tools">
              <span className="player-time" title={t("player.seekHint")}>{timeLabel}</span>
              {media?.station ? <Icon name="wave" className="player-station" label={media.station === "ewo:mix" ? "EWO MIX" : t("player.wave")} /> : null}
              <button type="button" className="player-btn" aria-pressed={ui.dockOpen && ui.dockTab === "text"}
                onClick={() => setDockTab("text")} data-tip={t("dock.text")} aria-label={t("dock.text")}>
                <Icon name="lyrics" />
              </button>
              <button
                type="button"
                className="player-btn"
                aria-pressed={ui.dockOpen && ui.dockTab === "queue"}
                onClick={() => setDockTab("queue")}
                data-tip={queueLabel}
                aria-label={queueLabel}
              >
                <Icon name="queue" />
              </button>
              <div className="player-volume" onWheel={(event) => {
                if (event.deltaY) changeVolume(volumeValue.current + (event.deltaY < 0 ? VOLUME_STEP : -VOLUME_STEP));
              }}>
                <button type="button" className="player-btn" onClick={toggleMute} aria-pressed={muted}
                  aria-label={muted ? t("player.unmute") : t("player.mute")}>
                  <Icon name="volume" />
                </button>
                <div className="player-volume-panel">
                  <span className="player-volume-value" aria-hidden="true">{Math.round(volume * 100)}%</span>
                  <div className="player-volume-slider" style={volumeStyle}>
                    <input className="player-range player-range-volume" type="range" min={0} max={1}
                      step={0.01} value={volume} onChange={(event) => changeVolume(event.currentTarget.valueAsNumber)}
                      aria-label={t("player.volume")} aria-orientation="vertical" aria-valuetext={`${Math.round(volume * 100)}%`} />
                  </div>
                </div>
              </div>
              <button type="button" className="player-btn player-close" onClick={() => changeTrack("stop")}
                data-tip={t("player.close")} aria-label={t("player.close")}>
                <Icon name="close" />
              </button>
            </div>
          </>
        ) : null}
      </div>
    </div>
  );
}
