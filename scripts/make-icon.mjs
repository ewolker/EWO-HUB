import { deflateSync } from "node:zlib";
import { writeFileSync, mkdirSync } from "node:fs";

const SIZE = 1024;
const px = Buffer.alloc(SIZE * SIZE * 4);

const set = (x, y, r, g, b, a = 255) => {
  if (x < 0 || y < 0 || x >= SIZE || y >= SIZE) return;
  const o = (y * SIZE + x) * 4;
  px[o] = r; px[o + 1] = g; px[o + 2] = b; px[o + 3] = a;
};

const BG = [6, 8, 11];
const FRAME = [28, 36, 48];
const ACCENT = [53, 209, 127];
const ACCENT_DIM = [29, 122, 74];

for (let y = 0; y < SIZE; y++) for (let x = 0; x < SIZE; x++) set(x, y, ...BG);

// subtle scanline texture
for (let y = 0; y < SIZE; y += 4) for (let x = 0; x < SIZE; x++) set(x, y, 10, 13, 18);

// frame
const pad = 72, thick = 6;
for (let i = 0; i < SIZE; i++) {
  for (let t = 0; t < thick; t++) {
    set(pad + t, i, ...FRAME); set(SIZE - 1 - pad - t, i, ...FRAME);
    set(i, pad + t, ...FRAME); set(i, SIZE - 1 - pad - t, ...FRAME);
  }
}
// corner brackets in accent colour
for (let t = 0; t < thick; t++) {
  for (let d = 0; d < 120; d++) {
    set(pad + t, pad + d, ...ACCENT);
    set(pad + d, pad + t, ...ACCENT);
    set(SIZE - 1 - pad - t, pad + d, ...ACCENT);
    set(SIZE - 1 - pad - d, pad + t, ...ACCENT);
    set(pad + t, SIZE - 1 - pad - d, ...ACCENT);
    set(pad + d, SIZE - 1 - pad - t, ...ACCENT);
    set(SIZE - 1 - pad - t, SIZE - 1 - pad - d, ...ACCENT);
    set(SIZE - 1 - pad - d, SIZE - 1 - pad - t, ...ACCENT);
  }
}

const GLYPHS = {
  H: ["#...#", "#...#", "#####", "#...#", "#...#", "#...#", "#...#"],
  U: ["#...#", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."],
  B: ["####.", "#...#", "#...#", "####.", "#...#", "#...#", "####."],
};

const scale = 56, gap = 40, text = "HUB";
const glyphWidth = 5 * scale;
const totalWidth = glyphWidth * text.length + gap * (text.length - 1);
const startX = Math.round((SIZE - totalWidth) / 2);
const startY = Math.round((SIZE - 7 * scale) / 2) - 20;

for (let gi = 0; gi < text.length; gi++) {
  const rows = GLYPHS[text[gi]];
  const gx = startX + gi * (glyphWidth + gap);
  for (let r = 0; r < rows.length; r++) {
    for (let c = 0; c < rows[r].length; c++) {
      if (rows[r][c] !== "#") continue;
      for (let dy = 0; dy < scale; dy++) {
        for (let dx = 0; dx < scale; dx++) {
          const edge = r === 0 || c === 0 || r === rows.length - 1 || c === rows[r].length - 1;
          set(gx + c * scale + dx, startY + r * scale + dy, ...(edge ? ACCENT : ACCENT_DIM));
        }
      }
    }
  }
}

// underline
const lineY = startY + 7 * scale + 46;
for (let x = startX; x < startX + totalWidth; x++) {
  for (let t = 0; t < 3; t++) set(x, lineY + t, ...ACCENT);
}

// ---- PNG encoding ----
const CRC_TABLE = (() => {
  const table = new Int32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c;
  }
  return table;
})();
const crc32 = (buf) => {
  let c = 0xffffffff;
  for (const b of buf) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
const chunk = (type, data) => {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const typeBuf = Buffer.from(type, "ascii");
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])));
  return Buffer.concat([len, typeBuf, data, crc]);
};

const raw = Buffer.alloc((SIZE * 4 + 1) * SIZE);
for (let y = 0; y < SIZE; y++) {
  raw[y * (SIZE * 4 + 1)] = 0;
  px.copy(raw, y * (SIZE * 4 + 1) + 1, y * SIZE * 4, (y + 1) * SIZE * 4);
}
const ihdr = Buffer.alloc(13);
ihdr.writeUInt32BE(SIZE, 0);
ihdr.writeUInt32BE(SIZE, 4);
ihdr[8] = 8; ihdr[9] = 6; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;

const png = Buffer.concat([
  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
  chunk("IHDR", ihdr),
  chunk("IDAT", deflateSync(raw, { level: 9 })),
  chunk("IEND", Buffer.alloc(0)),
]);

mkdirSync(new URL("../assets", import.meta.url), { recursive: true });
writeFileSync(new URL("../assets/icon-source.png", import.meta.url), png);
console.log("icon written", png.length, "bytes");
