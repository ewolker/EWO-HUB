// Only the dedicated Tauri test profile receives fixtures. Never touch the desktop profile.
import { mkdirSync, writeFileSync, existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { createHash } from "node:crypto";

const config = JSON.parse(readFileSync(new URL("./tauri.conf.json", import.meta.url), "utf8"));
if (process.platform !== "win32" || config.identifier !== "com.projecthub.queuecheck") {
  throw new Error("Requires the isolated Windows queue test profile");
}
const folder = join(process.env.APPDATA, config.identifier, "music");
const library = join(folder, "library.json");
const marker = join(folder, "queue-check.fixture");
if (existsSync(library) && !existsSync(marker)) throw new Error("Unexpected existing library");
mkdirSync(folder, { recursive: true });
writeFileSync(marker, "queue-check");

function wave(ms) {
  const bytes = ms * 16;
  const data = Buffer.alloc(44 + bytes);
  data.write("RIFF");
  data.writeUInt32LE(bytes + 36, 4);
  data.write("WAVEfmt ", 8);
  data.writeUInt32LE(16, 16);
  data.writeUInt16LE(1, 20);
  data.writeUInt16LE(1, 22);
  data.writeUInt32LE(8000, 24);
  data.writeUInt32LE(16000, 28);
  data.writeUInt16LE(2, 32);
  data.writeUInt16LE(16, 34);
  data.write("data", 36);
  data.writeUInt32LE(bytes, 40);
  return data;
}

const tracks = Array.from({ length: 15 }, (_, i) => {
  const path = join(folder, `queue-${i}.wav`);
  const durationMs = i < 4 ? 64000 : 550;
  // The first row is deliberately corrupt, outside the popular filter.
  writeFileSync(path, i === 0 ? Buffer.alloc(512) : wave(durationMs));
  return {
    id: createHash("sha256").update(path).digest("hex"), path, durationMs,
    title: ["Ржавый", "Alfa-Pvp", "Танцуй (intro)", "А у нас на районе"][i] ?? `Track ${i}`,
    artist: "Queue fixture", available: true, trackNumber: i + 1,
  };
});
writeFileSync(library, JSON.stringify({ version: 1, tracks }));
