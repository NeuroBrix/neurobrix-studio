// Writes and checks latest.json, the manifest the in-app updater reads, from the assets
// of a draft release. tauri-plugin-updater looks up `{os}-{arch}-{installer}` first, then
// `{os}-{arch}`, where the installer is the bundle Studio was installed from (app, appimage,
// deb, rpm, nsis). Every key a published bundle can ask for is written and checked here, so
// a .deb or .rpm install never falls back to the AppImage and fails while installing.
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

/** One updater artifact per entry, and every manifest key that must point at it. */
export const UPDATER_ARTIFACTS = [
  { suffix: "_aarch64.app.tar.gz", keys: ["darwin-aarch64", "darwin-aarch64-app"] },
  { suffix: "_x64.app.tar.gz", keys: ["darwin-x86_64", "darwin-x86_64-app"] },
  { suffix: "_amd64.AppImage", keys: ["linux-x86_64", "linux-x86_64-appimage"] },
  { suffix: "_amd64.deb", keys: ["linux-x86_64-deb"] },
  { suffix: ".x86_64.rpm", keys: ["linux-x86_64-rpm"] },
  { suffix: "_x64-setup.exe", keys: ["windows-x86_64", "windows-x86_64-nsis"] },
  { suffix: "_arm64-setup.exe", keys: ["windows-aarch64", "windows-aarch64-nsis"] },
];

export const REQUIRED_KEYS = UPDATER_ARTIFACTS.flatMap((artifact) => artifact.keys);

function nonEmptyFile(path) {
  return existsSync(path) && statSync(path).isFile() && statSync(path).size > 0;
}

function signatureOf(path) {
  return readFileSync(path, "utf8").replace(/\s+/g, "");
}

function assetUrl(repo, tag, name) {
  return `https://github.com/${repo}/releases/download/${tag}/${encodeURIComponent(name)}`;
}

/**
 * Builds the manifest from the assets in `directory`. Returns `{ manifest, problems }`: a
 * missing, duplicated or unsigned artifact is a problem, never a skipped platform.
 */
export function buildManifest(directory, tag, repo, pubDate = new Date()) {
  const problems = [];
  const names = readdirSync(directory).filter((name) => !name.endsWith(".sig"));
  const platforms = {};
  for (const { suffix, keys } of UPDATER_ARTIFACTS) {
    const matches = names.filter((name) => name.endsWith(suffix));
    if (matches.length > 1) {
      problems.push(`more than one updater artifact ends in ${suffix}: ${matches.join(", ")}`);
      continue;
    }
    if (matches.length === 0) {
      problems.push(`no updater artifact ends in ${suffix} (needed for ${keys.join(", ")})`);
      continue;
    }
    const name = matches[0];
    if (!nonEmptyFile(join(directory, name))) {
      problems.push(`the updater artifact ${name} is empty`);
      continue;
    }
    const sigPath = join(directory, `${name}.sig`);
    if (!nonEmptyFile(sigPath)) {
      problems.push(`the updater artifact ${name} has no ${name}.sig`);
      continue;
    }
    const entry = { signature: signatureOf(sigPath), url: assetUrl(repo, tag, name) };
    for (const key of keys) platforms[key] = { ...entry };
  }
  const manifest = {
    version: tag.replace(/^v/, ""),
    notes: `NeuroBrix Studio ${tag}`,
    pub_date: pubDate.toISOString().replace(/\.\d{3}Z$/, "Z"),
    platforms,
  };
  return { manifest, problems };
}

/**
 * Checks a manifest against the assets in `directory`, as the updater will read it: the
 * version of the tag, and every required key signed, served over https, and naming an
 * attached artifact whose .sig holds the same signature.
 */
export function checkManifest(manifest, directory, tag, repo) {
  const problems = [];
  const expected = tag.replace(/^v/, "");
  const version = typeof manifest?.version === "string" ? manifest.version.replace(/^v/, "") : "";
  if (version !== expected) {
    problems.push(`latest.json announces version '${manifest?.version ?? ""}', the tag is ${tag}`);
  }
  const prefix = `https://github.com/${repo}/releases/download/${tag}/`;
  for (const key of REQUIRED_KEYS) {
    const entry = manifest?.platforms?.[key];
    if (!entry?.signature || !entry.url) {
      problems.push(`latest.json has no signed ${key} entry (signature and url are both required)`);
      continue;
    }
    if (!entry.url.startsWith(prefix)) {
      problems.push(`the ${key} url is not an https asset of ${tag}: ${entry.url}`);
      continue;
    }
    const name = decodeURIComponent(entry.url.slice(prefix.length).split("?")[0]);
    const artifact = UPDATER_ARTIFACTS.find((candidate) => candidate.keys.includes(key));
    if (!name.endsWith(artifact.suffix)) {
      problems.push(`the ${key} url names ${name}, which is not a ${artifact.suffix} artifact`);
      continue;
    }
    if (!nonEmptyFile(join(directory, name))) {
      problems.push(`the ${key} updater artifact ${name} is not attached to the release`);
      continue;
    }
    const sigPath = join(directory, `${name}.sig`);
    if (!nonEmptyFile(sigPath)) {
      problems.push(`the ${key} signature file ${name}.sig is not attached to the release`);
      continue;
    }
    if (signatureOf(sigPath) !== String(entry.signature).replace(/\s+/g, "")) {
      problems.push(`the ${key} signature in latest.json differs from ${name}.sig`);
    }
  }
  return problems;
}

/** Writes `directory/latest.json` and returns the problems; nothing is written on a problem. */
export function writeManifest(directory, tag, repo, pubDate = new Date()) {
  const { manifest, problems } = buildManifest(directory, tag, repo, pubDate);
  if (problems.length > 0) return problems;
  const checked = checkManifest(manifest, directory, tag, repo);
  if (checked.length > 0) return checked;
  writeFileSync(join(directory, "latest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
  return [];
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [directory, tag, repo] = process.argv.slice(2);
  if (!directory || !tag || !repo) {
    console.error("usage: updater-manifest.mjs <release-assets dir> <tag> <owner/repo>");
    process.exit(2);
  }
  const problems = writeManifest(directory, tag, repo);
  for (const problem of problems) console.error(`::error::${problem}`);
  if (problems.length > 0) process.exit(1);
  for (const key of REQUIRED_KEYS) console.log(`${key}: signed`);
}
