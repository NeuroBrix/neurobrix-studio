import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  buildManifest,
  checkManifest,
  REQUIRED_KEYS,
  UPDATER_ARTIFACTS,
  writeManifest,
} from "./updater-manifest.mjs";

const TAG = "v0.1.6";
const REPO = "NeuroBrix/neurobrix-studio";
const SCRIPT = fileURLToPath(new URL("./updater-manifest.mjs", import.meta.url));

// The asset names a release carries, as GitHub stores them (spaces turned into dots).
const ASSETS = [
  "NeuroBrix.Studio_aarch64.app.tar.gz",
  "NeuroBrix.Studio_x64.app.tar.gz",
  "NeuroBrix.Studio_0.1.6_amd64.AppImage",
  "NeuroBrix.Studio_0.1.6_amd64.deb",
  "NeuroBrix.Studio-0.1.6-1.x86_64.rpm",
  "NeuroBrix.Studio_0.1.6_x64-setup.exe",
  "NeuroBrix.Studio_0.1.6_arm64-setup.exe",
];

function release(t, { skip = [], unsigned = [], extra = [] } = {}) {
  const directory = mkdtempSync(join(tmpdir(), "studio-updater-manifest-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  for (const name of [...ASSETS, ...extra]) {
    if (skip.includes(name)) continue;
    writeFileSync(join(directory, name), `bytes of ${name}`);
    if (!unsigned.includes(name)) writeFileSync(join(directory, `${name}.sig`), `sig-${name}\n`);
  }
  writeFileSync(join(directory, "NeuroBrix.Studio_0.1.6_x64.dmg"), "dmg");
  return directory;
}

function run(directory, tag = TAG) {
  return spawnSync(process.execPath, [SCRIPT, directory, tag, REPO], { encoding: "utf8" });
}

test("a full release names every installer key the updater can ask for", (t) => {
  const directory = release(t);
  assert.deepEqual(writeManifest(directory, TAG, REPO), []);
  const manifest = JSON.parse(readFileSync(join(directory, "latest.json"), "utf8"));
  assert.equal(manifest.version, "0.1.6");
  for (const key of [
    "linux-x86_64-deb",
    "linux-x86_64-rpm",
    "linux-x86_64-appimage",
    "linux-x86_64",
    "darwin-aarch64-app",
    "darwin-x86_64-app",
    "windows-x86_64-nsis",
    "windows-aarch64-nsis",
  ]) {
    assert.ok(manifest.platforms[key], `${key} is written`);
  }
  assert.deepEqual(Object.keys(manifest.platforms).sort(), [...REQUIRED_KEYS].sort());
  assert.match(manifest.platforms["linux-x86_64-deb"].url, /_amd64\.deb$/);
  assert.match(manifest.platforms["linux-x86_64-rpm"].url, /\.x86_64\.rpm$/);
  assert.match(manifest.platforms["linux-x86_64"].url, /_amd64\.AppImage$/);
  assert.equal(
    manifest.platforms["linux-x86_64-deb"].signature,
    "sig-NeuroBrix.Studio_0.1.6_amd64.deb",
  );
  const result = run(directory);
  assert.equal(result.status, 0, result.stderr);
});

for (const name of ["NeuroBrix.Studio_0.1.6_amd64.deb", "NeuroBrix.Studio-0.1.6-1.x86_64.rpm"]) {
  test(`a release whose ${name.slice(-4)} has no .sig is refused`, (t) => {
    const directory = release(t, { unsigned: [name] });
    const result = run(directory);
    assert.equal(result.status, 1);
    assert.match(result.stderr, new RegExp(`${name.replace(/\./g, "\\.")}\\.sig`));
    assert.equal(existsSync(join(directory, "latest.json")), false, "nothing is written");
  });
}

test("a missing artifact is refused, never skipped", (t) => {
  const directory = release(t, { skip: ["NeuroBrix.Studio-0.1.6-1.x86_64.rpm"] });
  const problems = writeManifest(directory, TAG, REPO);
  assert.equal(problems.length, 1);
  assert.match(problems[0], /\.x86_64\.rpm.*linux-x86_64-rpm/);
});

test("two artifacts with the same suffix are refused", (t) => {
  const directory = release(t, { extra: ["Other_0.1.6_amd64.deb"] });
  const problems = writeManifest(directory, TAG, REPO);
  assert.equal(problems.length, 1);
  assert.match(problems[0], /more than one updater artifact ends in _amd64\.deb/);
});

test("a name with a space is served encoded and checked decoded", (t) => {
  const directory = release(t, {
    skip: ["NeuroBrix.Studio_0.1.6_amd64.deb"],
    extra: ["NeuroBrix Studio_0.1.6_amd64.deb"],
  });
  assert.deepEqual(writeManifest(directory, TAG, REPO), []);
  const manifest = JSON.parse(readFileSync(join(directory, "latest.json"), "utf8"));
  assert.ok(
    manifest.platforms["linux-x86_64-deb"].url.endsWith("NeuroBrix%20Studio_0.1.6_amd64.deb"),
  );
});

test("a manifest is checked against the tag, the urls and the .sig files", (t) => {
  const directory = release(t);
  const { manifest, problems } = buildManifest(directory, TAG, REPO);
  assert.deepEqual(problems, []);
  assert.deepEqual(checkManifest(manifest, directory, TAG, REPO), []);

  assert.match(
    checkManifest(manifest, directory, "v0.1.7", REPO)[0],
    /announces version '0\.1\.6'/,
  );

  const tampered = structuredClone(manifest);
  tampered.platforms["linux-x86_64-rpm"].signature = "other";
  assert.match(
    checkManifest(tampered, directory, TAG, REPO).join("\n"),
    /linux-x86_64-rpm signature in latest\.json differs/,
  );

  const plain = structuredClone(manifest);
  plain.platforms["windows-x86_64-nsis"].url = plain.platforms["windows-x86_64-nsis"].url.replace(
    "https://",
    "http://",
  );
  assert.match(checkManifest(plain, directory, TAG, REPO).join("\n"), /windows-x86_64-nsis url/);

  const crossed = structuredClone(manifest);
  crossed.platforms["linux-x86_64-deb"] = crossed.platforms["linux-x86_64"];
  assert.match(
    checkManifest(crossed, directory, TAG, REPO).join("\n"),
    /linux-x86_64-deb url names .*AppImage/,
  );

  const bare = structuredClone(manifest);
  delete bare.platforms["linux-x86_64-deb"];
  assert.match(checkManifest(bare, directory, TAG, REPO).join("\n"), /no signed linux-x86_64-deb/);
});

test("every artifact has at least one key and no key is listed twice", () => {
  assert.equal(new Set(REQUIRED_KEYS).size, REQUIRED_KEYS.length);
  for (const artifact of UPDATER_ARTIFACTS) assert.ok(artifact.keys.length > 0);
});
