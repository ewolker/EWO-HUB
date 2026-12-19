import { useEffect } from "react";
import { createRoot } from "react-dom/client";
import { Shell } from "../../src/App";
import { I18nProvider, useI18n } from "../../src/i18n";
import { hub } from "../../src/lib/ipc";
import { BUILTIN_THEMES } from "../../src/lib/themes";
import type { ArtistTrack } from "../../src/lib/types";
import { AppProvider, useHub } from "../../src/state/app-state";
import "../../src/styles/tokens.css";
import "../../src/styles/base.css";
import "../../src/styles/components.css";
import "../../src/styles/eva.css";
import "../../src/styles/module.css";

const result = document.querySelector("output")!;
const audio = () => document.querySelector("audio")!;
const rows = () => [...document.querySelectorAll<HTMLButtonElement>(".ui-track-main")];
const press = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!.click();
const frame = () => new Promise<void>((done) => requestAnimationFrame(() => done()));
const realAlbumTracks = hub.artistAlbumTracks;

async function until(description: string, test: () => boolean, timeout = 10000) {
  result.textContent = description;
  const started = performance.now();
  while (!test()) {
    if (performance.now() - started > timeout) throw new Error(description);
    await frame();
  }
}

function OpenArtist() {
  const { settings, navigate } = useHub();
  const { t } = useI18n();
  useEffect(() => { result.dataset.play = t("player.play"); }, [t]);
  useEffect(() => {
    if (settings) navigate({ name: "artist", artist: "Queue fixture", back: { name: "home" } });
  }, [settings, navigate]);
  return null;
}

async function checkHeader() {
  const root = document.documentElement;
  const initial = root.dataset.theme;
  const main = document.querySelector<HTMLElement>(".app-main")!;
  const header = document.querySelector<HTMLElement>(".music-header")!;
  const height = main.style.maxHeight;
  try {
    main.style.maxHeight = "480px";
    for (const { id } of BUILTIN_THEMES) {
      root.dataset.theme = id;
      main.scrollTop = 0;
      await until(`Clear header · ${id}`, () => getComputedStyle(header).backgroundColor === "rgba(0, 0, 0, 0)");
      main.scrollTop = 100;
      await until(`Sticky header · ${id}`, () => getComputedStyle(header).backdropFilter !== "none" &&
        Math.abs(header.getBoundingClientRect().top - main.getBoundingClientRect().top) < 2);
    }
  } finally {
    main.scrollTop = 0;
    main.style.maxHeight = height;
    if (initial === undefined) delete root.dataset.theme;
    else root.dataset.theme = initial;
  }
}

async function run() {
  localStorage.setItem("ewo.autoMix", "off");
  const tracks = (await hub.localTracks()).sort((a, b) => (a.trackNumber ?? 0) - (b.trackNumber ?? 0));
  if (tracks.length !== 15 || tracks.some((track) => track.artist !== "Queue fixture")) {
    throw new Error("Missing isolated test library");
  }
  await hub.controlMedia("stop");
  if (await hub.setMusicEdition("standard") !== "uncensored") throw new Error("Edition can still be disabled");
  // Only catalogue metadata is supplied by the fixture. The app builds its own queue.
  const artistRows: ArtistTrack[] = tracks.map(({ id, title, durationMs }, index) => {
    const track = { id, title, durationMs, source: "local", artists: ["Queue fixture"], available: true, liked: false };
    return { track, sources: [track], isrcs: [], popular: index !== 0 };
  });
  for (const source of ["hitmoz", "drivemusic"]) {
    artistRows[0].sources.push({ ...artistRows[0].track, source, id: "fixture" });
  }
  hub.artistPage = async () => ({
    name: "Queue fixture", tracks: artistRows, failedSources: [],
    albums: [{ source: "genius", id: "1", title: "Test", artist: "Queue fixture", year: null, coverUrl: null, geniusId: null }],
    moreRecordings: false, yandexId: null, musicbrainzId: null, coverUrl: null,
  });
  hub.artistAlbumTracks = async () => [artistRows[1], artistRows[1], artistRows[0], artistRows[2]];
  hub.trackLyrics = async (trackId) => ({ trackId, source: null, text: null, note: null });
  hub.trackTimedLyrics = async (trackId) => ({
    trackId, source: null, lines: [{ startMs: 18000, endMs: 22000, text: "Test", words: [] }],
  });
  createRoot(document.querySelector("#root")!).render(
    <AppProvider><I18nProvider><OpenArtist /><Shell /></I18nProvider></AppProvider>,
  );
  await until("Artist rows", () => rows().length === 15);
  await checkHeader();
  const menu = ".ui-track:first-child summary";
  press(menu);
  await until("Recording menu", () => Boolean(document.querySelector('[data-recording="hitmoz"]')));
  press('[data-recording="hitmoz"]');
  await until("Close menu", () => !document.querySelector('[data-recording="hitmoz"]'));
  press(menu);
  await until("Saved choice", () => Boolean(document.querySelector('[data-recording="hitmoz"][aria-pressed="true"]')));
  press('[data-recording="auto"]');
  const filter = document.querySelector<HTMLSelectElement>(".panel-head select")!;
  filter.value = "popular";
  filter.dispatchEvent(new Event("change", { bubbles: true }));
  await until("Popular filter", () => rows().length === 14);
  rows()[1].click();
  const playing = (title: string) => document.querySelector(".player-title")?.textContent === title &&
    !audio().paused && audio().currentTime > 0;
  await until("Play from the middle", () => playing("Танцуй (intro)"));
  const start = await hub.mediaState();
  if (start.index !== 1 || start.queue.length !== 14 || start.queue[0].title !== "Alfa-Pvp") {
    throw new Error("Incorrect artist queue");
  }
  const recording = artistRows.find((row) => row.track.id === start.track?.id)?.track;
  if (!recording) throw new Error("Missing current fixture recording");
  for (const edition of ["uncensored"] as const) {
    const beforeLike = await hub.mediaState();
    const alias = { ...recording, source: "hitmoz", id: "like-fixture" };
    await hub.setCollectionLike(alias, true);
    await until(`Like from catalogue reaches the player (${edition})`, () =>
      document.querySelector(".player-like")?.getAttribute("aria-pressed") === "true");
    const afterLike = await hub.mediaState();
    if (afterLike.playbackId !== beforeLike.playbackId || afterLike.streamRevision !== beforeLike.streamRevision || afterLike.url !== beforeLike.url) {
      throw new Error("Like changed the audio stream");
    }
    const collection = await hub.musicCollection();
    if (collection.liked.filter((item) => item.title === recording.title).length !== 1) {
      throw new Error(`Expected exactly one collection like (${edition})`);
    }
    const liked = collection.liked.find((item) => item.title === recording.title);
    if (liked?.savedRecording?.key.trackId !== alias.id || liked.savedRecording.key.source !== alias.source) {
      throw new Error("The new like did not retain the selected source");
    }
    await hub.setCollectionRecording(recording, { source: recording.source, trackId: recording.id });
    const manual = (await hub.musicCollection()).liked.find((item) => item.title === recording.title);
    if (manual?.savedRecording?.key.trackId !== recording.id || manual.savedRecording.key.source !== recording.source) {
      throw new Error("The collection did not retain the manual source");
    }
    await hub.setCollectionRecording(recording, null);
    const automatic = (await hub.musicCollection()).liked.find((item) => item.title === recording.title);
    if (!automatic?.liked || automatic.savedRecording != null) {
      throw new Error("Auto did not clear the source while preserving the like");
    }
    press(".player-like");
    await until(`Unlike from player (${edition})`, () =>
      document.querySelector(".player-like")?.getAttribute("aria-pressed") === "false");
    if ((await hub.musicCollection()).liked.some((item) => item.title === recording.title)) {
      throw new Error(`Like survived unlike (${edition})`);
    }
  }
  if (await hub.setMusicEdition("standard") !== "uncensored") throw new Error("Edition can still be disabled");
  press('[data-transport="previous"]');
  await until("Back", () => playing("Alfa-Pvp"));
  press('[data-transport="next"]');
  await until("Forward", () => playing("Танцуй (intro)"));
  const seek = document.querySelector<HTMLInputElement>(".player-seek input")!;
  seek.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", code: "ArrowRight", shiftKey: true, bubbles: true, cancelable: true }));
  await until("Shift + arrow", () => audio().currentTime >= 30 && audio().currentTime < 33);
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", code: "ArrowLeft", cancelable: true }));
  await until("Back five seconds", () => audio().currentTime >= 25 && audio().currentTime < 29);
  let reloaded = false;
  audio().addEventListener("loadedmetadata", () => { reloaded = true; }, { once: true });
  const before = await hub.mediaState();
  const refreshed = await hub.refreshMediaStream(start.track!.id, "local");
  await until("Link refreshed", () => reloaded && !audio().paused && !audio().seeking &&
    audio().currentTime >= 25 && audio().currentTime < 29 && audio().readyState >= 2);
  if (refreshed.index !== 1 || refreshed.playbackId !== before.playbackId ||
      refreshed.streamRevision <= before.streamRevision) throw new Error("Refresh changed playback");
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(seek, "9");
  seek.dispatchEvent(new Event("input", { bubbles: true }));
  await until("Slider", () => !audio().seeking && audio().currentTime >= 9 && audio().currentTime < 11);
  window.dispatchEvent(new KeyboardEvent("keydown", { code: "KeyQ", cancelable: true }));
  await until("Queue panel", () => document.querySelectorAll(".dock-track").length === 14 &&
    document.querySelectorAll(".dock-track")[1]?.classList.contains("active"));
  press(".dock-head .dock-tab:first-child");
  await until("Timed text", () => Boolean(document.querySelector(".dock-lyric")));
  press(".dock-lyric");
  await until("Lyric seek", () => !audio().seeking && audio().currentTime >= 18 && audio().currentTime < 20);
  press(".dock-head .dock-tool");
  press('[data-transport="next"]');
  await until("Next", () => playing("А у нас на районе"));
  press(".collection-tabs button:nth-child(2)");
  await until("Albums", () => Boolean(document.querySelector(".ui-shelf-item .ui-card")));
  press(".ui-shelf-item .ui-card");
  await until("Album rows", () => rows().length === 4);
  rows()[1].click();
  await until("Second duplicate", () => playing("Alfa-Pvp") && rows()[1].closest(".active") !== null);
  if (document.querySelectorAll(".ui-track.active").length !== 1) throw new Error("Duplicate active rows");
  let failed = false;
  document.addEventListener("error", (e) => { if (e.target === audio()) failed = true; }, true);
  press('[data-transport="next"]');
  await until("Skip corrupt WAV", () => failed && playing("Танцуй (intro)"));
  const album = await hub.mediaState();
  if (album.index !== 3 || album.queue.length !== 4) throw new Error("Album numbering lost");
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
  await until("Back to albums", () => Boolean(document.querySelector(".ui-shelf-item .ui-card")));
  press(".collection-tabs button:first-child");
  await until("Filter retained", () => rows().length === 14);
  const ended: string[] = [];
  document.addEventListener("ended", (e) => {
    if (e.target === audio()) ended.push(document.querySelector(".player-title")?.textContent ?? "");
  }, true);
  rows()[3].click();
  await until("Autoplay 11 WAV files", () => ended.length >= 11, 25000);
  await until("Keep the last row", () => audio().ended && Boolean(document.querySelector(".player-shell:not(.hidden)")) &&
    document.querySelector('[data-transport="play"]')?.getAttribute("aria-label") === result.dataset.play);
  const state = await hub.mediaState();
  if (state.playing || state.index !== 13 || state.queue.length !== 14 || state.track?.title !== "Track 14" ||
      ended.some((title, i) => title !== `Track ${i + 4}`)) {
    throw new Error("Unexpected final state");
  }
  result.textContent = "PASS · 2/14 · back/next · seek · refresh · lyrics · queue · duplicates · broken WAV · Esc · 11 ended · 14/14 stopped";
  const live = document.createElement("button");
  const long = document.createElement("button");
  const replacements = document.createElement("button");
  const ascension = document.createElement("button");
  const removeChecks = () => {
    live.remove();
    long.remove();
    replacements.remove();
    ascension.remove();
  };
  ascension.textContent = "Run ascension test";
  ascension.onclick = () => {
    removeChecks();
    void import("./live").then(({ checkAscension }) => checkAscension(result)).catch((error: unknown) => {
      result.textContent = `FAIL · ${String(error)}`;
    });
  };
  long.textContent = "Run long MIX test";
  long.onclick = () => {
    removeChecks();
    void import("./live").then(({ checkContinuation }) => checkContinuation(result)).catch((error: unknown) => {
      result.textContent = `FAIL · ${String(error)}`;
    });
  };
  live.textContent = "Run online test";
  live.onclick = () => {
    removeChecks();
    void import("./live").then(({ checkLive }) => checkLive(result)).catch((error: unknown) => {
      result.textContent = `FAIL · ${String(error)}`;
    });
  };
  replacements.textContent = "Run recovered catalogue test";
  replacements.onclick = () => {
    removeChecks();
    hub.artistAlbumTracks = realAlbumTracks;
    void import("./live").then(({ checkReplacements }) => checkReplacements(result)).catch((error: unknown) => {
      result.textContent = `FAIL · ${String(error)}`;
    });
  };
  result.after(live, long, replacements, ascension);
}

void run().catch((error: unknown) => { result.textContent = `FAIL · ${String(error)}`; });
