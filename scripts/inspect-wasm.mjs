
import { readFileSync } from "node:fs";

const buf = readFileSync(process.argv[2]);
let offset = 8;
const leb = () => {
  let result = 0, shift = 0, byte;
  do {
    byte = buf[offset++];
    result |= (byte & 0x7f) << shift;
    shift += 7;
  } while (byte & 0x80);
  return result >>> 0;
};
const name = () => {
  const len = leb();
  const value = buf.slice(offset, offset + len).toString("utf8");
  offset += len;
  return value;
};

const imports = [];
const exports = [];
while (offset < buf.length) {
  const id = buf[offset++];
  const size = leb();
  const end = offset + size;
  if (id === 2) {
    const count = leb();
    for (let i = 0; i < count; i++) {
      const mod = name();
      const field = name();
      const kind = buf[offset++];
      if (kind === 0) leb();
      else if (kind === 1) { offset++; const flags = leb(); offset += flags; }
      else if (kind === 2) { const flags = leb(); leb(); if (flags & 1) leb(); }
      else if (kind === 3) { offset++; offset++; }
      imports.push(mod + "." + field);
    }
  } else if (id === 7) {
    const count = leb();
    for (let i = 0; i < count; i++) {
      const nm = name();
      buf[offset++];
      leb();
      exports.push(nm);
    }
  }
  offset = end;
}
console.log("imports:", imports.join(", ") || "(none)");
console.log("exports:", exports.join(", ") || "(none)");
console.log("size:", buf.length, "bytes");
