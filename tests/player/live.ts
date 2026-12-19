import { hub } from "../../src/lib/ipc";
import type { ArtistTrack, MediaTrack } from "../../src/lib/types";

const cases = [
  ["Кишлак", "Танцуй (intro)"],
  ["собакой сдохъ", "Стрекоза"],
  ["полья", "Aphrodite"],
  ["Автостопом по фазе сна", "Давит весна"],
  ["жизнь блаженным", "Встань за меня"],
  ["лезвие сеул", "Сальто"],
  ["CUPSIZE", "Будка"],
];

const normalize = (value: string) => value.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "");
const audio = () => document.querySelector("audio");

function repeated(track: MediaTrack, index: number, tracks: MediaTrack[]) {
  const artists = track.artists.map(normalize);
  return tracks.slice(0, index).some((other) => {
    if (track.source === other.source && track.id === other.id) return true;
    if (normalize(track.version ?? "") !== normalize(other.version ?? "")) return false;
    if (track.isrc && other.isrc) return normalize(track.isrc) === normalize(other.isrc);
    if (normalize(track.title) !== normalize(other.title)) return false;
    const names = other.artists.map(normalize);
    const subset = artists.every((artist) => names.includes(artist));
    const superset = names.every((artist) => artists.includes(artist));
    const delta = track.durationMs && other.durationMs ? Math.abs(track.durationMs - other.durationMs) : null;
    if (subset && superset) return delta === null || delta <= 3000;
    return track.source !== other.source && (subset || superset) && delta !== null && delta <= 1000;
  });
}

function slider(position: number) {
  const seek = document.querySelector<HTMLInputElement>(".player-seek input")!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(seek, String(position));
  seek.dispatchEvent(new Event("input", { bubbles: true }));
}

/** Community indices and audio through the real host in the isolated guest profile. */
export async function checkReplacements(output: HTMLOutputElement) {
  const initial = await hub.musicEdition();
  const mute = (event: Event) => {
    if (event.target instanceof HTMLAudioElement) event.target.muted = true;
  };
  const wait = async (condition: () => boolean, ms = 12_000) => {
    const start = performance.now();
    while (!condition()) {
      if (performance.now() - start > ms) return false;
      await new Promise<void>((done) => window.setTimeout(done, 60));
    }
    return true;
  };
  const load = async (id: string, title: string, artist: string) => {
    const start = performance.now();
    while (performance.now() - start < 12_000) {
      const rows = await hub.artistAlbumTracks({ source: "fkcensor", title, artist, id,
        year: null, coverUrl: null, geniusId: null }).catch(() => []);
      if (rows.length) return rows;
      await new Promise<void>((done) => window.setTimeout(done, 250));
    }
    throw new Error(`Catalogue timeout · ${title}`);
  };
  document.addEventListener("loadstart", mute, true);
  try {
    output.textContent = "Loading restored album lists";
    const [opio, cup] = await Promise.all([
      load("2000000013", "Опианариум", "Автостопом по фазе сна"),
      load("24720439", "Еби меня, малышка", "CUPSIZE"),
    ]);
    if (opio.length !== 31 || cup.length !== 12 || opio[6].track.title !== "Сонный паралич") {
      throw new Error(`Unexpected community track lists · ${opio.length}/${cup.length}`);
    }
    const times: string[] = [];
    for (const original of [false, true]) {
      await selectMode(original);
      output.textContent = `Playing restored album · ${original ? "original" : "standard"}`;
      const started = performance.now();
      const state = await hub.playArtistRows(opio, 6);
      const provider = state.playbackSource ?? state.track?.source;
      if (state.error || state.index !== 6 || state.queue.length !== 31 || state.preview ||
        state.track?.source !== "fkcensor" || (original ? provider !== "fkcensor" : provider === "yandex") ||
        Boolean(state.playbackEditionUnverified) !== original) {
        throw new Error(state.error ?? `Unexpected state · ${JSON.stringify({ original, provider, source: state.track?.source,
          index: state.index, total: state.queue.length, unverified: state.playbackEditionUnverified, preview: state.preview })}`);
      }
      if (!await wait(() => Boolean(audio()?.muted && !audio()?.paused && (audio()?.currentTime ?? 0) > 0.05))) {
        throw new Error("Community stream did not start in WebView2");
      }
      times.push(`${Math.round(performance.now() - started)}ms`);
      slider(90);
      if (!await wait(() => !audio()?.seeking && (audio()?.currentTime ?? 0) >= 90)) {
        throw new Error("Community stream could not seek forward");
      }
      slider(15);
      if (!await wait(() => !audio()?.seeking && (audio()?.currentTime ?? 0) >= 15 && (audio()?.currentTime ?? 0) < 18)) {
        throw new Error("Community stream could not seek backward");
      }
      slider(Math.floor(audio()!.duration - 1));
      if (!await wait(() => document.querySelector(".player-title")?.textContent === opio[7].track.title &&
        (audio()?.currentTime ?? 0) > 0.1 && (audio()?.currentTime ?? 0) < 5)) {
        throw new Error("Community stream did not advance automatically");
      }
      await hub.controlMedia("stop");
    }
    await selectMode(false);
    const liberty = { source: "liberty", id: "120305632", title: "Клей", artists: ["CUPSIZE"],
      liked: false, available: true };
    const state = await hub.playCollectionTracks([liberty], 0);
    if (state.error || state.preview || (state.playbackSource ?? state.track?.source) !== "liberty" ||
      !await wait(() => Boolean(audio()?.muted && !audio()?.paused && (audio()?.currentTime ?? 0) > 0.1))) {
      throw new Error(state.error ?? "Liberty did not play in WebView2");
    }
    output.textContent = `PASS · 31/12 tracks · 2 editions · seek 90/15 · 2 transitions · Liberty · start ${times.join(" / ")}`;
  } finally {
    await hub.controlMedia("stop");
    await selectMode(initial === "uncensored");
    document.removeEventListener("loadstart", mute, true);
  }
}

async function selectMode(original: boolean) {
  const button = document.querySelector<HTMLButtonElement>(".music-header button[aria-pressed]")!;
  if (button.getAttribute("aria-pressed") !== String(original)) button.click();
  const start = performance.now();
  while (button.disabled || button.getAttribute("aria-pressed") !== String(original)) {
    if (performance.now() - start > 5000) throw new Error("Mode button timeout");
    await new Promise<void>((done) => window.setTimeout(done, 50));
  }
  if (await hub.musicEdition() !== (original ? "uncensored" : "standard")) throw new Error("Wrong edition");
}

async function waitForPlayback(title: string, seconds: number, durationMs?: number | null) {
  const start = performance.now();
  while (performance.now() - start < 16000) {
    const element = audio();
    if (element && element.muted && !element.paused && !element.seeking &&
        element.currentTime > seconds && (durationMs && durationMs > 0
          ? Math.abs(element.duration - durationMs / 1000) <= 5 : element.duration > 30) &&
        document.querySelector(".player-title")?.textContent === title) return true;
    await new Promise<void>((done) => window.setTimeout(done, 100));
  }
  return false;
}

/** Explicit opt-in only. Use the same search, stream resolver and audio element as the desktop UI. */
export async function checkAscension(output: HTMLOutputElement) {
  const initial = await hub.musicEdition();
  const track = { source: "yandex", id: "147397194", title: "ascension", artists: ["ADTurnUp"],
    durationMs: 132750, available: true, liked: false };
  const results: string[] = [];
  const mute = (event: Event) => {
    if (event.target instanceof HTMLAudioElement) event.target.muted = true;
  };
  document.addEventListener("loadstart", mute, true);
  try {
    for (const edition of ["standard", "uncensored"] as const) {
      await selectMode(edition === "uncensored");
      for (const entry of ["collection", "MIX"]) {
        const label = `${edition}/${entry}`;
        output.textContent = `ascension · ${label}`;
        try {
          await hub.controlMedia("stop");
          let state;
          if (entry === "collection") {
            state = await hub.playCollectionTracks([track], 0);
          } else {
            const rows = await hub.searchExternalCatalog("полья Aphrodite", 30);
            const seed = rows.find((row) => normalize(row.track.title) === "aphrodite");
            if (!seed) throw new Error("MIX seed unavailable");
            const mix = await hub.startTrackWave(seed.track);
            if (mix.error || mix.station !== "ewo:mix") throw new Error(mix.error ?? "MIX unavailable");
            const queued = await hub.enqueueCollectionTracks([track]);
            const index = queued.queue.findIndex((item) => item.source === track.source && item.id === track.id);
            if (index < 0) throw new Error("ascension is missing from the queue");
            state = await hub.controlMedia(`jump:${index}`);
            if (state.station !== "ewo:mix") throw new Error("MIX session ended");
          }
          if (state.error || state.preview || state.track?.id !== track.id || !state.playing) {
            throw new Error(state.error ?? (state.preview ? "preview only" : "full stream unavailable"));
          }
          if (!(await waitForPlayback(track.title, 0.5, track.durationMs))) throw new Error("WebView2 did not play the full recording");
          results.push(`PASS ${label} ${state.playbackSource ?? state.track.source}`);
        } catch (error) {
          results.push(`FAIL ${label} ${String(error)}`);
        }
      }
    }
  } finally {
    await hub.controlMedia("stop");
    await hub.setMusicEdition(initial);
    document.removeEventListener("loadstart", mute, true);
    output.textContent = results.join(" · ");
  }
}

export async function checkContinuation(output: HTMLOutputElement) {
  const mute = (event: Event) => {
    if (event.target instanceof HTMLAudioElement) event.target.muted = true;
  };
  document.addEventListener("loadstart", mute, true);
  try {
    await selectMode(false);
    output.textContent = "Building EWO MIX";
    const [artist, title] = cases[2];
    const rows = await hub.searchExternalCatalog(`${artist} ${title}`, 30);
    const seed = rows.find(({ track }) => normalize(track.title) === normalize(title) &&
      track.artists.some((name) => normalize(name) === normalize(artist)));
    if (!seed) throw new Error("Missing seed");
    let state = await hub.startTrackWave(seed.track);
    if (state.error || state.station !== "ewo:mix") throw new Error(state.error ?? "Missing wave");
    const initial = state.queue.length;
    const seen: MediaTrack[] = [];
    for (let i = 0; i <= 10; i++) {
      if (state.queue.some((track) => (track.source ?? "yandex") === "yandex")) {
        throw new Error("Guest queue includes Yandex audio");
      }
      output.textContent = `EWO MIX · ${i}/10 · queue ${state.queue.length}`;
      if (!state.track || state.preview || !(await waitForPlayback(state.track.title, 0.4, state.track.durationMs))) {
        throw new Error(`Track ${i + 1} could not play`);
      }
      seen.push(state.track);
      if (repeated(state.track, i, seen)) throw new Error(`Repeated recording · ${state.track.title}`);
      if (i === 10) break;
      const element = audio()!;
      let ended = false;
      element.addEventListener("ended", () => { ended = true; }, { once: true });
      slider(Math.floor(element.duration - 1));
      const started = performance.now();
      while (element === audio() && performance.now() - started < 35000) {
        await new Promise<void>((done) => window.setTimeout(done, 100));
      }
      const next = await hub.mediaState();
      if (!ended || next.index <= state.index || next.station !== "ewo:mix") {
        throw new Error(`Transition ${i + 1} · ${next.error ?? "no progress"}`);
      }
      state = next;
    }
    if (state.queue.length <= initial) throw new Error("Queue did not grow");
    output.textContent = `PASS · EWO MIX · 10 transitions · 11 unique · queue ${initial} → ${state.queue.length}`;
  } finally {
    await hub.controlMedia("stop");
    document.removeEventListener("loadstart", mute, true);
  }
}

export async function checkLive(output: HTMLOutputElement) {
  const initial = await hub.musicEdition();
  const failures: string[] = [];
  const passed: string[] = [];
  const waves: number[] = [];
  const rows: ArtistTrack[] = [];
  const mute = (event: Event) => {
    if (event.target instanceof HTMLAudioElement) event.target.muted = true;
  };
  document.addEventListener("loadstart", mute, true);
  try {
    for (const [artist, title] of cases) {
      output.textContent = `Search · ${artist}`;
      const results = await hub.searchExternalCatalog(`${artist} ${title}`, 30).catch(() => []);
      const row = results.find(({ track }) =>
        normalize(track.title) === normalize(title) &&
        track.artists.some((name) => normalize(name) === normalize(artist)));
      if (row) rows.push(row);
      else failures.push(`search ${artist}`);
    }
    for (const edition of ["standard", "uncensored"] as const) {
      await selectMode(edition === "uncensored");
      for (const [index, row] of rows.entries()) {
        const title = row.track.title;
        const label = `${edition} ${title}`;
        output.textContent = `${passed.length}/14 · ${label} · ${failures.join(", ")}`;
        const state = await hub.playArtistRows(rows, index);
        if (state.index !== index || !state.playing || state.preview || state.error ||
            !(await waitForPlayback(title, 0.5))) {
          failures.push(label);
          continue;
        }
        if (normalize(title) === normalize(cases[0][1])) {
          for (const position of [90, 15]) {
            slider(position);
            if (!(await waitForPlayback(title, position + 0.3)) || (audio()?.currentTime ?? Infinity) > position + 4) {
              failures.push(`${label} seek ${position}`);
            }
          }
          if (rows[index + 1]) {
            const element = audio()!;
            let ended = false;
            element.addEventListener("ended", () => { ended = true; }, { once: true });
            slider(Math.floor(element.duration - 1));
            if (!(await waitForPlayback(rows[index + 1].track.title, 0.5)) || !ended ||
                (await hub.mediaState()).index !== index + 1) failures.push(`${label} autoplay`);
          }
        }
        passed.push(state.playbackSource ?? state.track?.source ?? "?");
      }
      const seed = rows.find((row) => normalize(row.track.title) === normalize(cases[0][1]));
      if (seed) {
        output.textContent = `EWO MIX · ${edition} · ${passed.length}/14`;
        await hub.controlMedia("stop");
        const mix = await hub.startTrackWave(seed.track);
        if (mix.error || mix.station !== "ewo:mix" || !mix.track || mix.preview ||
            mix.queue.some(repeated) || !(await waitForPlayback(mix.track.title, 0.5, mix.track.durationMs))) {
          failures.push(`mix ${edition} ${mix.error ?? "playback"}`);
        } else waves.push(mix.queue.length);
      }
    }
    output.textContent = `${failures.length ? "FAIL" : "PASS"} · ${passed.length}/14 · ${[...new Set(passed)].join(", ")} · MIX ${waves.join("/")} · ${failures.join(", ")}`;
  } finally {
    await hub.controlMedia("stop");
    await selectMode(initial === "uncensored");
    document.removeEventListener("loadstart", mute, true);
  }
}
