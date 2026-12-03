/**
 * Builds one module into WebAssembly.
 *
 * Usage: node scripts/build-plugin.mjs [module] [--debug]
 *
 * The module is a plain Rust crate compiled for wasm32-unknown-unknown. The
 * binary is copied to the entry path declared in its manifest.json, so the
 * host finds it where the manifest says it should be.
 */
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, copyFileSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..");
const args = process.argv.slice(2);
const name = args.find((value) => !value.startsWith("--")) ?? "demo";
const crate = join(root, "plugins", name);
const toolchainBin = join(root, ".toolchain", "rust", "bin");

const debug = args.includes("--debug");
const target = "wasm32-unknown-unknown";

if (!existsSync(join(crate, "Cargo.toml"))) {
  console.error(`module '${name}' has no Cargo.toml at ${crate}`);
  process.exit(1);
}

const manifest = JSON.parse(readFileSync(join(crate, "manifest.json"), "utf8"));
const entry = String(manifest.entry ?? "");
if (!entry.endsWith(".wasm")) {
  console.error(`module '${name}' declares an invalid entry '${entry}'`);
  process.exit(1);
}

// Cargo replaces dashes with underscores in artefact names.
const cargoToml = readFileSync(join(crate, "Cargo.toml"), "utf8");
const libMatch = cargoToml.match(/\[lib\][\s\S]*?name\s*=\s*"([^"]+)"/);
const artefact = (libMatch ? libMatch[1] : name).replace(/-/g, "_");

function cargoBinary() {
  if (process.env.CARGO) return process.env.CARGO;
  const local = join(toolchainBin, "cargo.exe");
  if (existsSync(local)) return local;
  return "cargo";
}

const result = spawnSync(
  cargoBinary(),
  [
    "build",
    "--manifest-path",
    join(crate, "Cargo.toml"),
    "--target",
    target,
    ...(debug ? [] : ["--release"]),
  ],
  { stdio: "inherit", env: { ...process.env, CARGO_TERM_COLOR: "always" } },
);

if (result.status !== 0) {
  console.error(`failed to build the '${name}' module`);
  process.exit(result.status ?? 1);
}

const profile = debug ? "debug" : "release";
const built = join(crate, "target", target, profile, `${artefact}.wasm`);
const destination = join(crate, entry);
mkdirSync(dirname(destination), { recursive: true });
copyFileSync(built, destination);

console.log(`${name} module ->`, destination);
