import { useEffect, useRef, useState } from "react";

import { Icon } from "./Icon";
import { useI18n } from "../i18n";
import { hub } from "../lib/ipc";
import { activeWordRange } from "../lib/karaoke";
import { rememberLyrics } from "../lib/catalog-index";
import { normalizeTrackSource, trackKeyOf } from "../lib/track-key";
import type { StringKey } from "../i18n/strings";
import type { TimedLine, TrackLyrics, TrackTimedLyrics } from "../lib/types";
import { useHub } from "../state/app-state";

const SOURCE_KEYS: Record<string, StringKey> = {
  yandex: "player.lyricsYandex",
  lyricsovh: "player.lyricsOvh",
  genius: "player.lyricsGenius",
  betterlyrics: "player.lyricsBetter",
  lrclib: "player.lyricsLrclib",
  unison: "player.lyricsUnison",
};

function activeIndexFor(lines: TimedLine[], positionMs: number): number {
  if (lines.length === 0) return -1;
  const found = lines.findIndex((line, index) => {
    const next = lines[index + 1]?.startMs ?? line.endMs;
    return positionMs >= line.startMs && positionMs < Math.max(next, line.endMs);
  });
  if (found >= 0) return found;
  return positionMs < (lines[0]?.startMs ?? 0) ? 0 : lines.length - 1;
}

export function LyricsPanel() {
  const { t } = useI18n();
  const {
    media,
    modules,
    playbackPosition,
    seek,
    ui,
    moduleLyrics,
    navigate,
    setLyricLine,
  } = useHub();
  const track = media?.track ?? null;
  const [plain, setPlain] = useState<TrackLyrics | null>(null);
  const [timed, setTimed] = useState<TrackTimedLyrics | null>(null);
  const [loading, setLoading] = useState(false);
  const [mode, setMode] = useState<"text" | "karaoke">("text");
  const [fontSize, setFontSize] = useState(12);
  const [manual, setManual] = useState(false);
  const [resumeToken, setResumeToken] = useState(0);
  const boxRef = useRef<HTMLDivElement | null>(null);
  const manualUntil = useRef(0);
  const anchorRef = useRef("");
  const lastIndex = useRef(-1);

  useEffect(() => {
    setPlain(null);
    setTimed(null);
    setMode("text");
    setLyricLine(null);
    manualUntil.current = 0;
    anchorRef.current = "";
    lastIndex.current = -1;
    if (boxRef.current) boxRef.current.scrollTop = 0;
    if (!track) return;
    const current = track;
    let cancelled = false;
    setLoading(true);
    // The source travels with the request. The Yandex endpoint is keyed by the
    // id of the account, so a local file has no such id and is answered by the
    // name based providers only.
    const args = [
      current.id,
      current.title,
      current.artists.join(", "),
      current.album ?? null,
      current.durationMs ?? null,
      normalizeTrackSource(current.source),
    ] as const;
    void Promise.allSettled([hub.trackLyrics(...args), hub.trackTimedLyrics(...args)])
      .then(([plainResult, timedResult]) => {
        if (cancelled) return;
        const searchable = (plainResult.status === "fulfilled" && plainResult.value.text) ||
          (timedResult.status === "fulfilled" && timedResult.value.lines.map(line => line.text).join(" "));
        if (searchable) rememberLyrics(current, searchable);
        if (plainResult.status === "fulfilled") setPlain(plainResult.value);
        if (timedResult.status === "fulfilled") {
          setTimed(timedResult.value);
          setMode(timedResult.value.lines.length > 0 ? "karaoke" : "text");
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [
    track?.id,
    track?.source,
    track?.title,
    track?.album,
    track?.durationMs,
    setLyricLine,
  ]);

  const plainText = plain && track && plain.trackId === track.id ? plain.text ?? "" : "";
  const moduleLines =
    moduleLyrics && track && moduleLyrics.trackId === track.id && moduleLyrics.sync
      ? moduleLyrics.lines.map((line) => ({
          text: line.text,
          startMs: line.startMs,
          endMs: line.endMs ?? line.startMs + 4000,
          words: line.words ?? [],
        }))
      : [];
  const lines =
    moduleLines.length > 0
      ? moduleLines
      : timed && track && timed.trackId === track.id
        ? timed.lines
        : [];
  const inKaraoke = mode === "karaoke" && lines.length > 0;
  // The jump chip makes sense only while karaoke really runs: the setting and
  // the dock toggle agree, the text is time-synced and auto-scroll is paused.
  const karaokeActive = inKaraoke && ui.karaokeAutoScroll;
  const positionMs = playbackPosition * 1000;
  const activeIndex = inKaraoke ? activeIndexFor(lines, positionMs) : -1;
  const activeLine = activeIndex >= 0 ? lines[activeIndex] : null;
  const highlight = activeLine ? activeWordRange(activeLine, positionMs) : null;

  useEffect(() => {
    setLyricLine(inKaraoke && activeLine ? activeLine.text : null);
  }, [inKaraoke, activeLine?.text, setLyricLine]);

  useEffect(() => {
    if (!manual) return;
    const timer = window.setTimeout(() => setManual(false), 4000);
    return () => window.clearTimeout(timer);
  }, [manual, resumeToken]);

  // Leaving karaoke drops the manual-scroll pause, so the chip cannot come
  // back from a stale flag once karaoke is switched on again.
  useEffect(() => {
    if (karaokeActive) return;
    manualUntil.current = 0;
    setManual(false);
  }, [karaokeActive]);

  useEffect(() => {
    if (!inKaraoke || activeIndex < 0 || !ui.karaokeAutoScroll) return;
    if (Date.now() < manualUntil.current) return;
    const box = boxRef.current;
    if (!box) return;
    const element = box.querySelector<HTMLElement>(".dock-lyric.active");
    if (!element) return;
    const top =
      element.getBoundingClientRect().top -
      box.getBoundingClientRect().top +
      box.scrollTop -
      box.clientHeight / 3;
    const clamped = Math.max(0, Math.min(top, box.scrollHeight - box.clientHeight));
    const anchor = `${track?.id ?? ""}:${activeIndex}`;
    const initial = anchorRef.current !== anchor;
    const jumped = Math.abs(activeIndex - lastIndex.current) > 1;
    anchorRef.current = anchor;
    lastIndex.current = activeIndex;
    box.scrollTo({
      top: clamped,
      behavior:
        settingsReduced() || initial || jumped || resumeToken > 0 ? "auto" : "smooth",
    });
    if (resumeToken > 0) setResumeToken(0);
  }, [inKaraoke, activeIndex, lines, track?.id, resumeToken, ui.karaokeAutoScroll]);

  function settingsReduced(): boolean {
    return document.documentElement.dataset.motion === "reduced";
  }

  const takeOver = () => {
    if (!karaokeActive) return;
    manualUntil.current = Date.now() + 4000;
    setManual(true);
  };

  const resume = () => {
    manualUntil.current = 0;
    setManual(false);
    setResumeToken((value) => value + 1);
  };

  const sourceKey = inKaraoke ? timed?.source : plain?.source;
  const sourceLabel = sourceKey ? t(SOURCE_KEYS[sourceKey] ?? "dock.text") : null;

  // The search belongs to the music module. The owner of a queue is not a
  // module and cannot show a result list.
  const musicModule = modules.find(
    (module) => module.id === "yandex.music" && module.enabled,
  )?.id;

  const searchTrack = () => {
    if (!track || !musicModule) return;
    const query = [track.title, ...track.artists]
      .filter((part) => part.trim().length > 0)
      .join(" ");
    if (!query) return;
    navigate({
      name: "module",
      id: musicModule,
      action: `search:${query}`,
      token: Date.now(),
    });
  };

  return (
    <div className="dock-pane">
      <div className="dock-subhead">
        <span className="dock-source">{sourceLabel ?? t("dock.plain")}</span>
        <span className={`dock-badge${inKaraoke ? " sync" : ""}`}>
          {inKaraoke ? t("dock.sync") : t("dock.plain")}
        </span>
        {media?.preview ? (
          <span className="dock-badge" title={t("dock.previewLimit")}>
            30s
          </span>
        ) : null}
        <span className="grow" />
        <button
          type="button"
          className={`dock-tool${mode === "karaoke" ? " active" : ""}`}
          disabled={lines.length === 0}
          data-tip={lines.length > 0 ? t("dock.karaoke") : t("player.karaokeUnavailable")}
          aria-label={lines.length > 0 ? t("dock.karaoke") : t("player.karaokeUnavailable")}
          onClick={() => setMode((value) => (value === "karaoke" ? "text" : "karaoke"))}
        >
          <Icon name="karaoke" />
        </button>
        <button
          type="button"
          className="dock-tool"
          data-tip={t("dock.fontSmaller")}
          aria-label={t("dock.fontSmaller")}
          onClick={() => setFontSize((value) => Math.max(10, value - 1))}
        >
          A-
        </button>
        <button
          type="button"
          className="dock-tool"
          data-tip={t("dock.fontLarger")}
          aria-label={t("dock.fontLarger")}
          onClick={() => setFontSize((value) => Math.min(18, value + 1))}
        >
          A+
        </button>
      </div>

      {manual && karaokeActive ? (
        <button type="button" className="dock-chip" onClick={resume}>
          {t("dock.toCurrent")}
        </button>
      ) : null}

      <div
        className="dock-lyrics"
        ref={boxRef}
        style={{ fontSize: `${fontSize}px` }}
        onWheel={takeOver}
        onTouchMove={takeOver}
      >
        {loading ? (
          <p className="dock-note">{t("player.lyricsLoading")}</p>
        ) : inKaraoke ? (
          lines.map((line, index) => (
            <button
              type="button"
              key={`${line.startMs}-${index}`}
              className={`dock-lyric${index === activeIndex ? " active" : ""}${index < activeIndex ? " past" : ""}`}
              onClick={() => track && seek(trackKeyOf(track), line.startMs / 1000)}
              title={t("player.seek")}
            >
              <span className="dock-lyric-marker" />
              <span>
                {index === activeIndex && highlight ? (
                  <>
                    {line.text.slice(0, highlight.start)}
                    <span className="dock-word active">{line.text.slice(highlight.start, highlight.end)}</span>
                    {line.text.slice(highlight.end)}
                  </>
                ) : line.text || "\u00a0"}
              </span>
            </button>
          ))
        ) : plainText ? (
          plainText.split("\n").map((line, index) => (
            <p key={`${index}-${line.slice(0, 12)}`} className="dock-lyric plain">
              {line || "\u00a0"}
            </p>
          ))
        ) : (
          <div className="dock-empty">
            <p className="dock-note">{t("player.noLyrics")}</p>
            {musicModule ? (
              <button type="button" className="btn btn-sm" onClick={searchTrack}>
                {t("dock.search")}
              </button>
            ) : null}
          </div>
        )}
      </div>

      {timed?.source === "unison" && inKaraoke && timed.creditUrl && timed.submitterUrl && timed.submitterLabel ? (
        <div className="dock-credit">
          <button type="button" onClick={() => void hub.openExternal(timed.creditUrl ?? "").catch(() => undefined)}>
            {t("player.lyricsFromUnison")}
          </button>
          {" · "}
          <button
            type="button"
            onClick={() => void hub.openExternal(timed.submitterUrl ?? "").catch(() => undefined)}
          >
            {t("player.lyricsSubmittedBy", { name: timed.submitterLabel ?? "" })}
          </button>
        </div>
      ) : null}
    </div>
  );
}
