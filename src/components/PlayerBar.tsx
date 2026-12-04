import { useEffect, useRef, useState } from "react";

import { useI18n } from "../i18n";
import { hub, onCoreEvent } from "../lib/ipc";
import type { MediaState, TrackLyrics, TrackTimedLyrics } from "../lib/types";
import { useHub } from "../state/app-state";

const VOLUME_KEY = "ewo.player.volume";
const SEEK_STEP = 5;
const SEEK_STEP_LARGE = 30;
const VOLUME_STEP = 0.05;

function formatTime(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "0:00";
  const total = Math.floor(seconds);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function storedVolume(): number {
  const raw = window.localStorage.getItem(VOLUME_KEY);
  if (raw === null) return 0.8;
  const value = Number(raw);
  return Number.isFinite(value) && value >= 0 && value <= 1 ? value : 0.8;
}

function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

/**
 * Persistent audio player of the hub.
 *
 * The element lives outside the module pages, so opening another module never
 * stops the music. The Rust core owns the session; this component only mirrors
 * it and forwards transport commands.
 *
 * Keyboard: arrows seek, Shift+arrows seek far, Space toggles playback. The
 * volume slider follows the mouse wheel while the pointer is over it.
 */
export function PlayerBar() {
  const { t } = useI18n();
  const { navigate } = useHub();
  const [state, setState] = useState<MediaState | null>(null);
  const [position, setPosition] = useState(0);
  const [duration, setDuration] = useState(0);
  const [volume, setVolume] = useState(storedVolume);
  const [lyrics, setLyrics] = useState<TrackLyrics | null>(null);
  const [timed, setTimed] = useState<TrackTimedLyrics | null>(null);
  const [lyricsOpen, setLyricsOpen] = useState(false);
  const [lyricsLoading, setLyricsLoading] = useState(false);
  const [timedLoading, setTimedLoading] = useState(false);
  const [lyricsMode, setLyricsMode] = useState<"text" | "karaoke">("text");
  const modeChosen = useRef(false);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const volumeBox = useRef<HTMLDivElement | null>(null);
  const volumeValue = useRef(volume);
  const lyricsBox = useRef<HTMLDivElement | null>(null);
  const userScrollUntil = useRef(0);
  const scrollAnchor = useRef("");
  const lastActiveIndex = useRef(-1);

  useEffect(() => {
    volumeValue.current = volume;
  }, [volume]);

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
  const hasTrack = Boolean(track);
  const artistLine = track?.artists.join(", ") ?? "";
  const total = duration > 0 ? duration : (track?.durationMs ?? 0) / 1000;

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

  // A new track starts with a clean lyrics panel. The text is fetched lazily
  // only when the panel is open, so a normal playback session makes no extra
  // requests.
  useEffect(() => {
    setLyrics(null);
    setTimed(null);
    setLyricsLoading(false);
    setTimedLoading(false);
    setLyricsMode("text");
    modeChosen.current = false;
    setPosition(0);
    userScrollUntil.current = 0;
    scrollAnchor.current = "";
    lastActiveIndex.current = -1;
    if (lyricsBox.current) lyricsBox.current.scrollTop = 0;
  }, [track?.id]);

  useEffect(() => {
    if (!lyricsOpen || !track) return;
    if (lyrics?.trackId === track.id) return;
    const current = track;
    let cancelled = false;
    setLyricsLoading(true);
    void hub
      .trackLyrics(
        current.id,
        current.title,
        current.artists.join(", "),
        current.album ?? null,
        current.durationMs ?? null,
      )
      .then((result) => {
        if (!cancelled) setLyrics(result);
      })
      .catch((err) => {
        if (!cancelled) {
          setLyrics({
            trackId: current.id,
            source: null,
            text: null,
            note: String(err),
          });
        }
      })
      .finally(() => {
        if (!cancelled) setLyricsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [lyricsOpen, track?.id, track?.title, artistLine, lyrics]);

  // Karaoke is a separate, lazy request. Plain text stays available even when
  // no provider has real timestamps for this track.
  useEffect(() => {
    if (!lyricsOpen || !track) return;
    if (timed?.trackId === track.id) return;
    const current = track;
    let cancelled = false;
    setTimedLoading(true);
    void hub
      .trackTimedLyrics(
        current.id,
        current.title,
        current.artists.join(", "),
        current.album ?? null,
        current.durationMs ?? null,
      )
      .then((result) => {
        if (cancelled) return;
        setTimed(result);
        if (result.lines.length === 0) {
          setLyricsMode("text");
        } else if (!modeChosen.current) {
          setLyricsMode("karaoke");
        }
      })
      .catch(() => {
        if (!cancelled) {
          setTimed({ trackId: current.id, source: null, lines: [] });
          setLyricsMode("text");
        }
      })
      .finally(() => {
        if (!cancelled) setTimedLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [lyricsOpen, track?.id, track?.title, artistLine, timed]);

  const control = (action: string) => {
    void hub
      .controlMedia(action)
      .then(setState)
      .catch(() => {
        // A failed transport command leaves the last good state in place.
      });
  };

  // A wheel or touch gesture means the reader took over. Give them a few
  // seconds before the karaoke follows the playhead again.
  const markManualScroll = () => {
    userScrollUntil.current = Date.now() + 6000;
  };

  const changeVolume = (next: number) => {
    const value = clamp(next, 0, 1);
    volumeValue.current = value;
    setVolume(value);
    window.localStorage.setItem(VOLUME_KEY, String(value));
  };

  const seekBy = (delta: number) => {
    const audio = audioRef.current;
    if (!audio) return;
    const limit = total > 0 ? total : audio.duration;
    if (!Number.isFinite(limit) || limit <= 0) return;
    const next = clamp(audio.currentTime + delta, 0, limit);
    audio.currentTime = next;
    setPosition(next);
  };

  // Keyboard transport. Text fields keep their own arrow keys, and a focused
  // button keeps Space for activation.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (isTypingTarget(event.target)) return;
      if (event.ctrlKey || event.altKey || event.metaKey) return;
      if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
        if (!track) return;
        event.preventDefault();
        const step = event.shiftKey ? SEEK_STEP_LARGE : SEEK_STEP;
        seekBy(event.key === "ArrowLeft" ? -step : step);
      } else if (event.key === " ") {
        const target = event.target;
        if (
          target instanceof HTMLElement &&
          target.closest("button, a, input, select, textarea, [role='button']")
        ) {
          return;
        }
        if (!track) return;
        event.preventDefault();
        control("toggle");
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  // The wheel belongs to the volume slider, not to the page behind it.
  useEffect(() => {
    const box = volumeBox.current;
    if (!box) return;
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const step = event.deltaY < 0 ? VOLUME_STEP : -VOLUME_STEP;
      changeVolume(volumeValue.current + step);
    };
    box.addEventListener("wheel", onWheel, { passive: false });
    return () => box.removeEventListener("wheel", onWheel);
    // The slider only exists while a track is loaded, so the listener has to be
    // attached again when the player appears.
  }, [hasTrack]);

  const openInModule = (action: string) => {
    if (!state?.owner) return;
    navigate({ name: "module", id: state.owner, action, token: Date.now() });
  };

  const openAlbum = () => {
    if (track?.albumId) openInModule(`open:album:${track.albumId}`);
  };

  const openArtist = (index: number) => {
    const id = track?.artistIds?.[index];
    if (id) openInModule(`open:artist:${id}`);
  };

  const lyricsCurrent =
    lyrics && track && lyrics.trackId === track.id ? lyrics.text ?? "" : "";
  const lyricsLines = lyricsCurrent.split("\n");
  const timedLines = timed && track && timed.trackId === track.id ? timed.lines : [];
  const inKaraoke = lyricsMode === "karaoke" && timedLines.length > 0;
  const positionMs = position * 1000;

  // Timings come from the source; the playhead is the real audio position.
  let activeIndex = -1;
  if (inKaraoke) {
    activeIndex = timedLines.findIndex((line, index) => {
      const next = timedLines[index + 1]?.startMs ?? line.endMs;
      return positionMs >= line.startMs && positionMs < Math.max(next, line.endMs);
    });
    if (activeIndex < 0) {
      activeIndex = positionMs < (timedLines[0]?.startMs ?? 0) ? 0 : timedLines.length - 1;
    }
  }

  useEffect(() => {
    if (!inKaraoke || activeIndex < 0 || timedLines.length === 0) return;
    if (Date.now() < userScrollUntil.current) return;
    const box = lyricsBox.current;
    if (!box) return;
    const active = box.querySelector<HTMLElement>(".player-lyrics-line.active");
    if (!active) return;
    // offsetTop is measured from the nearest positioned ancestor, not from
    // this scroll box. Viewport rects give the real offset inside the box.
    const top =
      active.getBoundingClientRect().top -
      box.getBoundingClientRect().top +
      box.scrollTop -
      box.clientHeight / 2 +
      active.clientHeight / 2;
    const clamped = Math.max(0, Math.min(top, box.scrollHeight - box.clientHeight));
    const anchor = `${track?.id ?? ""}:karaoke:${activeIndex}`;
    const initial = scrollAnchor.current !== anchor;
    const jumped = Math.abs(activeIndex - lastActiveIndex.current) > 1;
    scrollAnchor.current = anchor;
    lastActiveIndex.current = activeIndex;
    box.scrollTo({
      top: clamped,
      behavior: initial || jumped ? "auto" : "smooth",
    });
  }, [inKaraoke, activeIndex, timedLines, track?.id]);

  const activeSource = inKaraoke
    ? timed?.source
    : lyrics && track && lyrics.trackId === track.id
      ? lyrics.source
      : null;
  const sourceLabel =
    activeSource === "genius"
      ? t("player.lyricsGenius")
      : activeSource === "yandex"
        ? t("player.lyricsYandex")
        : activeSource === "lyricsovh"
          ? t("player.lyricsOvh")
          : activeSource === "betterlyrics"
            ? t("player.lyricsBetter")
            : activeSource === "lrclib"
              ? t("player.lyricsLrclib")
              : activeSource === "unison"
                ? t("player.lyricsUnison")
                : null;

  const unisonCredit =
    inKaraoke &&
    timed?.source === "unison" &&
    timed.creditUrl &&
    timed.submitterUrl &&
    timed.submitterLabel
      ? {
          creditUrl: timed.creditUrl,
          submitterUrl: timed.submitterUrl,
          name: timed.submitterLabel,
        }
      : null;

  return (
    <div className={`player-shell ${track ? "" : "hidden"}`}>
      {lyricsOpen && track ? (
        <section className="player-lyrics" aria-label={t("player.lyricsTitle")}>
          <div className="player-lyrics-head">
            <span className="player-lyrics-title">
              [TXT] {t("player.lyricsTitle")} · {track.title}
            </span>
            {sourceLabel ? (
              <span className="player-lyrics-source">
                {t("player.lyricsSource", { source: sourceLabel })}
              </span>
            ) : null}
            <span className="grow" />
            <button
              type="button"
              className={`player-btn ${inKaraoke ? "player-btn-main" : ""}`}
              disabled={timedLines.length === 0}
              onClick={() => {
                modeChosen.current = true;
                setLyricsMode((mode) => (mode === "karaoke" ? "text" : "karaoke"));
              }}
              title={
                timedLines.length > 0 ? t("player.karaokeOn") : t("player.karaokeUnavailable")
              }
            >
              karaoke
            </button>
            <button
              type="button"
              className="player-btn"
              onClick={() => setLyricsOpen(false)}
              title={t("player.close")}
            >
              x
            </button>
          </div>
          <div
            className="player-lyrics-body"
            ref={lyricsBox}
            onWheel={markManualScroll}
            onTouchMove={markManualScroll}
          >
            {lyricsLoading || timedLoading ? (
              <p className="player-lyrics-note">{t("player.lyricsLoading")}</p>
            ) : inKaraoke ? (
              timedLines.map((line, index) => (
                <p
                  key={`${line.startMs}-${index}`}
                  className={`player-lyrics-line ${index === activeIndex ? "active" : ""}`}
                >
                  {line.words.length > 0
                    ? line.words.map((word, wordIndex) => (
                        <span
                          key={`${word.startMs}-${wordIndex}`}
                          className={`player-lyrics-word ${
                            index === activeIndex &&
                            positionMs >= word.startMs &&
                            positionMs < word.endMs
                              ? "active"
                              : ""
                          }`}
                        >
                          {word.text}
                        </span>
                      ))
                    : line.text || "\u00a0"}
                </p>
              ))
            ) : lyricsCurrent ? (
              lyricsLines.map((line, index) => (
                <p key={`${index}-${line.slice(0, 12)}`} className="player-lyrics-line">
                  {line || "\u00a0"}
                </p>
              ))
            ) : (
              <>
                <p className="player-lyrics-note">{t("player.noLyrics")}</p>
                {lyrics && track && lyrics.trackId === track.id && lyrics.note ? (
                  <p className="player-lyrics-note">{lyrics.note}</p>
                ) : null}
              </>
            )}
          </div>
          <div className="player-lyrics-foot">
            {inKaraoke ? t("player.karaokeOn") : t("player.lyricsNote")}
            {unisonCredit ? (
              <>
                {" · "}
                <button
                  type="button"
                  className="player-lyrics-credit"
                  onClick={() => void hub.openExternal(unisonCredit.creditUrl).catch(() => undefined)}
                >
                  {t("player.lyricsFromUnison")}
                </button>
                {" · "}
                <button
                  type="button"
                  className="player-lyrics-credit"
                  onClick={() =>
                    void hub.openExternal(unisonCredit.submitterUrl).catch(() => undefined)
                  }
                >
                  {t("player.lyricsSubmittedBy", { name: unisonCredit.name })}
                </button>
              </>
            ) : null}
          </div>
        </section>
      ) : null}

      <div className="playerbar">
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
              {track.albumId ? (
                <button
                  type="button"
                  className="player-title player-link"
                  onClick={openAlbum}
                  title={t("player.openAlbum")}
                >
                  {track.title}
                </button>
              ) : (
                <div className="player-title" title={track.title}>
                  {track.title}
                </div>
              )}
              {state?.error ? (
                <div className="player-sub player-error" title={state.error}>
                  {state.error}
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
                                onClick={() => openArtist(index)}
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
                  {state && state.queue.length > 1 ? (
                    <span className="player-queue">
                      {" "}
                      ·{" "}
                      {t("player.trackNumber", {
                        index: state.index + 1,
                        total: state.queue.length,
                      })}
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
              <button
                type="button"
                className="player-btn"
                onClick={() => control("next")}
                title={t("player.next")}
              >
                &gt;|
              </button>
              <button
                type="button"
                className={`player-btn player-like ${track.liked ? "active" : ""}`}
                onClick={() => control("like")}
                title={track.liked ? t("player.unlike") : t("player.like")}
              >
                &lt;3
              </button>
              <button
                type="button"
                className={`player-btn ${lyricsOpen ? "player-btn-main" : ""}`}
                onClick={() => setLyricsOpen((value) => !value)}
                title={t("player.lyrics")}
              >
                txt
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
                title={t("player.seekHint")}
              />
              <span className="player-time">{formatTime(total)}</span>
            </div>

            <div className="player-volume" ref={volumeBox}>
              <span
                className="player-volume-label"
                title={t("player.volumeValue", { value: Math.round(volume * 100) })}
                aria-hidden="true"
              >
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

            <button
              type="button"
              className="player-btn"
              onClick={() => control("stop")}
              title={t("player.close")}
            >
              x
            </button>
          </>
        ) : null}
      </div>
    </div>
  );
}
