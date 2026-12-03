/**
 * Packs a module directory into an `.ehub` container.
 *
 * Usage: node scripts/package-module.mjs [module] [--out <path>]
 *
 * `.ehub` is a ZIP archive with stored (uncompressed) entries. The core reads
 * it with its own small reader, so no compression is used and the package size
 * stays in the same order as the WebAssembly binary.
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..");

function main() {
  const args = process.argv.slice(2);
  const outIndex = args.indexOf("--out");
  const outArg = outIndex >= 0 ? args[outIndex + 1] : null;
  const name = args.find(
    (value, index) => !value.startsWith("--") && !(outIndex >= 0 && index === outIndex + 1),
  );

  if (!name) {
    console.error("usage: node scripts/package-module.mjs <module> [--out <file>]");
    process.exit(1);
  }

  const crate = join(root, "plugins", name);
  const manifestPath = join(crate, "manifest.json");
  if (!existsSync(manifestPath)) {
    console.error(`module '${name}' has no manifest.json`);
    process.exit(1);
  }

  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  const files = [];

  const add = (relative) => {
    const absolute = join(crate, relative);
    if (!existsSync(absolute)) {
      console.error(`module '${name}' is missing ${relative}`);
      process.exit(1);
    }
    files.push({ name: relative.replace(/\\/g, "/"), data: readFileSync(absolute) });
  };

  add("manifest.json");
  add(String(manifest.entry));
  if (manifest.icon) add(String(manifest.icon));
  if (existsSync(join(crate, "README.md"))) add("README.md");

  const output = outArg
    ? resolve(root, outArg)
    : join(root, "artifacts", "modules", `${manifest.id}-${manifest.version}.ehub`);
  mkdirSync(dirname(output), { recursive: true });

  const archive = buildZip(files);
  writeFileSync(output, archive);
  console.log(`${manifest.id} ${manifest.version} -> ${output} (${archive.length} bytes)`);
}

/* ------------------------------------------------------------------ */

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let index = 0; index < 256; index += 1) {
    let value = index;
    for (let bit = 0; bit < 8; bit += 1) {
      value = value & 1 ? 0xedb88320 ^ (value >>> 1) : value >>> 1;
    }
    table[index] = value >>> 0;
  }
  return table;
})();

function crc32(buffer) {
  let crc = 0xffffffff;
  for (const byte of buffer) {
    crc = CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function buildZip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;

  for (const entry of entries) {
    const nameBytes = Buffer.from(entry.name, "utf8");
    const crc = crc32(entry.data);

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4); // version needed
    local.writeUInt16LE(0x0800, 6); // UTF-8 names
    local.writeUInt16LE(0, 8); // stored
    local.writeUInt16LE(0, 10); // time
    local.writeUInt16LE(0, 12); // date
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(entry.data.length, 18);
    local.writeUInt32LE(entry.data.length, 22);
    local.writeUInt16LE(nameBytes.length, 26);
    local.writeUInt16LE(0, 28);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4); // version made by
    central.writeUInt16LE(20, 6); // version needed
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(0, 10);
    central.writeUInt16LE(0, 12);
    central.writeUInt16LE(0, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(entry.data.length, 20);
    central.writeUInt32LE(entry.data.length, 24);
    central.writeUInt16LE(nameBytes.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(0, 38);
    central.writeUInt32LE(offset, 42);

    localParts.push(local, nameBytes, entry.data);
    centralParts.push(central, nameBytes);
    offset += local.length + nameBytes.length + entry.data.length;
  }

  const centralSize = centralParts.reduce((total, part) => total + part.length, 0);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(0, 4);
  end.writeUInt16LE(0, 6);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(centralSize, 12);
  end.writeUInt32LE(offset, 16);
  end.writeUInt16LE(0, 20);

  return Buffer.concat([...localParts, ...centralParts, end]);
}

main();
