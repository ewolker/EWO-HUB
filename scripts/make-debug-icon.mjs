// Generates assets/icon-debug.ico: a terminal prompt mark for the debug
// shortcut. Ample frame + amber corners distinguish it from the normal app
// icon, the green prompt keeps the project accent.
import { deflateSync } from "node:zlib";
import { mkdirSync, writeFileSync } from "node:fs";

const BG = [6, 8, 11];
const FRAME = [39, 50, 68];
const AMBER = [245, 185, 66];
const ACCENT = [53, 209, 127];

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

const render = (size) => {
  const px = Buffer.alloc(size * size * 4);
  const set = (x, y, r, g, b) => {
    if (x < 0 || y < 0 || x >= size || y >= size) return;
    const o = (y * size + x) * 4;
    px[o] = r;
    px[o + 1] = g;
    px[o + 2] = b;
    px[o + 3] = 255;
  };
  const u = size / 100;

  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) set(x, y, ...BG);
  }
  if (size >= 64) {
    for (let y = 0; y < size; y += Math.max(2, Math.round(u * 2))) {
      for (let x = 0; x < size; x++) set(x, y, 10, 13, 18);
    }
  }

  const pad = Math.round(u * 8);
  const thick = Math.max(2, Math.round(u * 2.4));
  for (let t = 0; t < thick; t++) {
    for (let i = pad; i < size - pad; i++) {
      set(pad + t, i, ...FRAME);
      set(size - 1 - pad - t, i, ...FRAME);
      set(i, pad + t, ...FRAME);
      set(i, size - 1 - pad - t, ...FRAME);
    }
  }

  const arm = Math.round(u * 14);
  for (let t = 0; t < thick; t++) {
    for (let d = 0; d < arm; d++) {
      set(pad + t, pad + d, ...AMBER);
      set(pad + d, pad + t, ...AMBER);
      set(size - 1 - pad - t, pad + d, ...AMBER);
      set(size - 1 - pad - d, pad + t, ...AMBER);
      set(pad + t, size - 1 - pad - d, ...AMBER);
      set(pad + d, size - 1 - pad - t, ...AMBER);
      set(size - 1 - pad - t, size - 1 - pad - d, ...AMBER);
      set(size - 1 - pad - d, size - 1 - pad - t, ...AMBER);
    }
  }

  const stroke = Math.max(2, Math.round(u * 12));
  const stamp = (cx, cy) => {
    const r = stroke / 2;
    const x0 = Math.floor(cx - r);
    const x1 = Math.ceil(cx + r);
    const y0 = Math.floor(cy - r);
    const y1 = Math.ceil(cy + r);
    for (let y = y0; y <= y1; y++) {
      for (let x = x0; x <= x1; x++) {
        const dx = x + 0.5 - cx;
        const dy = y + 0.5 - cy;
        if (dx * dx + dy * dy <= r * r) set(x, y, ...ACCENT);
      }
    }
  };
  const line = (x0, y0, x1, y1) => {
    const steps = Math.max(1, Math.ceil(Math.hypot(x1 - x0, y1 - y0) * 2));
    for (let i = 0; i <= steps; i++) {
      const t = i / steps;
      stamp(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
    }
  };

  line(24 * u, 30 * u, 52 * u, 50 * u);
  line(52 * u, 50 * u, 24 * u, 70 * u);
  line(60 * u, 70 * u, 80 * u, 70 * u);

  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let y = 0; y < size; y++) {
    raw[y * (size * 4 + 1)] = 0;
    px.copy(raw, y * (size * 4 + 1) + 1, y * size * 4, (y + 1) * size * 4);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
};

const sizes = [16, 24, 32, 48, 64, 128, 256];
const images = sizes.map((size) => ({ size, png: render(size) }));

const header = Buffer.alloc(6 + images.length * 16);
header.writeUInt16LE(0, 0);
header.writeUInt16LE(1, 2);
header.writeUInt16LE(images.length, 4);

let offset = header.length;
images.forEach((image, index) => {
  const entry = 6 + index * 16;
  header[entry] = image.size >= 256 ? 0 : image.size;
  header[entry + 1] = image.size >= 256 ? 0 : image.size;
  header[entry + 2] = 0;
  header[entry + 3] = 0;
  header.writeUInt16LE(1, entry + 4);
  header.writeUInt16LE(32, entry + 6);
  header.writeUInt32LE(image.png.length, entry + 8);
  header.writeUInt32LE(offset, entry + 12);
  offset += image.png.length;
});

const ico = Buffer.concat([header, ...images.map((image) => image.png)]);
mkdirSync(new URL("../assets", import.meta.url), { recursive: true });
writeFileSync(new URL("../assets/icon-debug.ico", import.meta.url), ico);
writeFileSync(new URL("../assets/icon-debug.png", import.meta.url), render(256));
console.log(`debug icon written: ${ico.length} bytes`);
