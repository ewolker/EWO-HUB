/**
 * Reviews a module repository and prepares a catalog entry for it.
 *
 * Usage: node scripts/review-module.mjs <owner/repo | url> [--json]
 *
 * Reads the repository metadata, the manifest in the repository root, the
 * latest release and the `.ehub` asset of that release, then prints a summary
 * table and a ready to paste `entries[]` element. When the module is already
 * listed in `catalog/index.json`, the difference in version and permissions
 * against the current entry is printed as well.
 *
 * Only Node 20 built-ins are used: global `fetch` and `node:crypto`. The
 * script never writes into the catalog, it only prints what a maintainer has
 * to paste there.
 */
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..");
const INDEX_PATH = join(root, "catalog", "index.json");
const API = "https://api.github.com";
const RAW = "https://raw.githubusercontent.com";
const USER_AGENT = "ewo-hub-catalog-review";

class ReviewError extends Error {}

function fail(message) {
  throw new ReviewError(message);
}

function parseArgs(argv) {
  const args = argv.slice(2);
  const jsonOnly = args.includes("--json");
  const target = args.find((value) => !value.startsWith("--"));
  if (!target) {
    fail("usage: node scripts/review-module.mjs <owner/repo | url> [--json]");
  }
  return { target, jsonOnly };
}

/** Accepts `owner/repo`, a GitHub URL or an SSH remote and returns `owner/repo`. */
function normalizeRepo(target) {
  const cleaned = target.trim().replace(/\.git$/, "").replace(/\/+$/, "");
  const ssh = cleaned.match(/^git@([^:]+):(.+)$/);
  if (ssh) {
    return ssh[2];
  }
  const url = cleaned.match(/^https?:\/\/([^/]+)\/([^/]+)(?:\/.*)?$/);
  if (url) {
    return `${url[1]}/${url[2]}`;
  }
  const plain = cleaned.match(/^([^/\s]+)\/([^/\s]+)$/);
  if (plain) {
    return `${plain[1]}/${plain[2]}`;
  }
  fail(`cannot read a repository from '${target}'`);
  return "";
}

async function fetchUrl(url, accept = "application/vnd.github+json") {
  let response;
  try {
    response = await fetch(url, {
      headers: { Accept: accept, "User-Agent": USER_AGENT },
      redirect: "follow",
    });
  } catch (err) {
    fail(`network error while requesting ${url}: ${err.message}`);
  }
  if (response.status === 403 || response.status === 429) {
    const remaining = response.headers.get("x-ratelimit-remaining");
    if (remaining === "0") {
      const reset = Number(response.headers.get("x-ratelimit-reset") || "0");
      const minutes = reset ? Math.max(1, Math.round((reset * 1000 - Date.now()) / 60000)) : 0;
      fail(`GitHub API rate limit exhausted${minutes ? `, retry in about ${minutes} min` : ""}`);
    }
    fail(`GitHub refused the request with HTTP ${response.status}`);
  }
  return response;
}

async function loadRepository(fullName) {
  const url = `${API}/repos/${fullName}`;
  const response = await fetchUrl(url);
  if (response.status === 404) {
    fail(`repository '${fullName}' not found`);
  }
  if (!response.ok) {
    fail(`cannot read repository '${fullName}': GitHub answered HTTP ${response.status}`);
  }
  return response.json();
}

async function loadManifest(fullName, branch) {
  const url = `${RAW}/${fullName}/${branch}/manifest.json`;
  const response = await fetchUrl(url, "application/vnd.github.raw+json");
  if (response.status === 404) {
    fail(`manifest.json is not in the repository root (branch '${branch}'): ${url}`);
  }
  if (!response.ok) {
    fail(`cannot read manifest.json: GitHub answered HTTP ${response.status}`);
  }
  const text = await response.text();
  try {
    return JSON.parse(text);
  } catch (err) {
    fail(`manifest.json is not valid JSON: ${err.message}`);
  }
  return null;
}

async function loadRelease(fullName) {
  const url = `${API}/repos/${fullName}/releases/latest`;
  const response = await fetchUrl(url);
  if (response.status === 404) {
    fail(`repository '${fullName}' has no published release`);
  }
  if (!response.ok) {
    fail(`cannot read the latest release: GitHub answered HTTP ${response.status}`);
  }
  return response.json();
}

/** Picks the package of the release: the exact name first, any `.ehub` otherwise. */
function pickAsset(release, moduleId, version) {
  const assets = Array.isArray(release.assets) ? release.assets : [];
  const packages = assets.filter((asset) => String(asset.name).endsWith(".ehub"));
  if (packages.length === 0) {
    const names = assets.map((asset) => asset.name).join(", ") || "none";
    fail(`release '${release.tag_name}' has no .ehub asset (assets: ${names})`);
  }
  const exact = packages.find((asset) => asset.name === `${moduleId}-${version}.ehub`);
  return exact ?? packages[0];
}

/** Downloads the asset into a temporary file and returns its path and bytes. */
async function downloadAsset(asset) {
  const response = await fetchUrl(asset.url, "application/octet-stream");
  if (!response.ok) {
    fail(`cannot download asset '${asset.name}': GitHub answered HTTP ${response.status}`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  const dir = mkdtempSync(join(tmpdir(), "ewo-hub-review-"));
  const file = join(dir, "package.ehub");
  writeFileSync(file, bytes);
  return { dir, file, bytes };
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

function readIndex() {
  if (!existsSync(INDEX_PATH)) {
    return null;
  }
  try {
    return JSON.parse(readFileSync(INDEX_PATH, "utf8"));
  } catch (err) {
    console.error(`warning: cannot read ${INDEX_PATH}: ${err.message}`);
    return null;
  }
}

/** Difference between the entry in the catalog and the reviewed one. */
function diffAgainstIndex(index, entry) {
  if (!index || !Array.isArray(index.entries)) {
    return ["catalog/index.json has no entries yet"];
  }
  const current = index.entries.find((item) => item && item.id === entry.id);
  if (!current) {
    return [`${entry.id} is not in the catalog yet`];
  }
  const lines = [];
  if (current.version !== entry.version) {
    lines.push(`version: ${current.version} -> ${entry.version}`);
  }
  const before = new Set(Array.isArray(current.permissions) ? current.permissions : []);
  const after = new Set(entry.permissions);
  for (const permission of after) {
    if (!before.has(permission)) {
      lines.push(`permissions: + ${permission}`);
    }
  }
  for (const permission of before) {
    if (!after.has(permission)) {
      lines.push(`permissions: - ${permission}`);
    }
  }
  if (lines.length === 0) {
    lines.push("no changes in version and permissions");
  }
  return lines;
}

function formatTable(entry, repository, release, asset, digest) {
  const rows = [
    ["id", entry.id],
    ["name", entry.name],
    ["version", entry.version],
    ["api", entry.api],
    ["permissions", entry.permissions.length > 0 ? entry.permissions.join(", ") : "-"],
    ["stars", String(repository.stargazers_count ?? 0)],
    ["updated", repository.updated_at ?? "-"],
    ["branch", repository.default_branch ?? "-"],
    ["release", release.tag_name],
    ["asset", `${asset.name} (${asset.size} bytes)`],
    ["sha256", digest],
  ];
  const width = Math.max(...rows.map(([key]) => key.length));
  return rows.map(([key, value]) => `${key.padEnd(width)}  ${value}`).join("\n");
}

async function main() {
  const { target, jsonOnly } = parseArgs(process.argv);
  const requested = normalizeRepo(target);

  const repository = await loadRepository(requested);
  const fullName = repository.full_name ?? requested;
  const branch = repository.default_branch;
  if (!branch) {
    fail(`repository '${fullName}' has no default branch`);
  }

  const manifest = await loadManifest(fullName, branch);
  const id = String(manifest.id ?? "");
  const version = String(manifest.version ?? "");
  const api = String(manifest.apiVersion ?? "");
  if (!id || !version || !api) {
    fail("manifest.json must contain id, version and apiVersion");
  }

  const release = await loadRelease(fullName);
  const asset = pickAsset(release, id, version);
  const { dir, bytes } = await downloadAsset(asset);
  rmSync(dir, { recursive: true, force: true });
  const digest = sha256(bytes);

  const entry = {
    id,
    name: String(manifest.name ?? id),
    repo: fullName,
    version,
    api,
    asset_url: String(asset.browser_download_url ?? ""),
    sha256: digest,
    permissions: Array.isArray(manifest.permissions) ? manifest.permissions.map(String) : [],
    notes: `sha256 посчитан из ассета ${asset.name} релиза ${release.tag_name}. Состояние записи проверяет сопровождающий.`,
  };

  const table = formatTable(entry, repository, release, asset, digest);
  const diff = diffAgainstIndex(readIndex(), entry);
  const json = JSON.stringify(entry, null, 2);

  if (jsonOnly) {
    console.error(table);
    console.error("");
    console.error("diff against catalog/index.json:");
    for (const line of diff) {
      console.error(`  ${line}`);
    }
    console.error("");
    console.log(json);
    return;
  }

  console.log(table);
  console.log("");
  console.log("diff against catalog/index.json:");
  for (const line of diff) {
    console.log(`  ${line}`);
  }
  console.log("");
  console.log(json);
}

main().catch((err) => {
  console.error(`error: ${err instanceof ReviewError ? err.message : (err && err.message) || err}`);
  process.exitCode = 1;
});
