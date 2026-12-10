#!/usr/bin/env node
// SPDX-License-Identifier: GPL-3.0-or-later
// Builds the extension's packages into dist/ (or --out DIR), for a release and for the stores:
//
//   luch-browser-extension-chrome-vX.zip        Chrome, Edge, Brave… unzipped and loaded unpacked: the `key` keeps the
//                                               id every Luch app's host allows (CHROME_UNPACKED below)
//   luch-browser-extension-chrome-store-vX.zip  the same for the Chrome Web Store, which refuses a `key` it did not
//                                               make: left out unless it is the store's own (--store-id)
//   luch-browser-extension-firefox-vX.zip       Firefox, unsigned: for addons.mozilla.org (which signs it) or as a
//                                               temporary add-on
//
//   node browser-extension/package.js [--tag vX.Y.Z] [--store-id <Chrome Web Store item id>] [--out DIR]
//
// With --tag it fails unless both manifests carry the tag's version. Needs `zip`.
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");
const { execFileSync } = require("node:child_process");

const DIR = __dirname;
/** What goes into every package besides the manifest. */
const FILES = ["core.js", "episodes.js", "session.js", "main.js", "background.js", "content.js", "popup.html", "popup.js", "icon-48.png", "icon-128.png", "icons", "_locales"];
/** The id a copy loaded unpacked gets from manifest.json's `key`. */
const CHROME_UNPACKED = "enoggfebgncdlpimolmheljkneecempd";

/** Chromium's id for a public key (manifest `key`, base64 DER): its SHA-256's first 16 bytes, each nibble a–p. */
function idFromKey(key) {
  const hex = crypto.createHash("sha256").update(Buffer.from(key, "base64")).digest("hex").slice(0, 32);
  return [...hex].map((c) => String.fromCharCode(97 + parseInt(c, 16))).join("");
}

/** A version Chrome takes: one to four numbers, dot-separated, each 0–65535 without leading zeros. */
function chromeVersion(v) {
  return /^(0|[1-9]\d{0,4})(\.(0|[1-9]\d{0,4})){0,3}$/.test(v) && v.split(".").every((n) => Number(n) <= 65535);
}

/** What is wrong with the manifests' versions for this tag (`v0.5.0`), or null. */
function versionProblem(chrome, firefox, tag) {
  if (chrome.version !== firefox.version) {
    return `manifest.json has ${chrome.version}, manifest.firefox.json ${firefox.version}`;
  }
  if (!chromeVersion(chrome.version)) return `${chrome.version} is not a version Chrome takes (1.2.3.4 at most)`;
  if (tag && tag.replace(/^v/, "") !== chrome.version) {
    return `the tag ${tag} does not match the manifests' version ${chrome.version}: set it in both manifests`;
  }
  return null;
}

/** The store's manifest: the `key` stays only when it is the store item's own. */
function storeManifest(chrome, storeId) {
  const m = Object.assign({}, chrome);
  if (!storeId || !m.key || idFromKey(m.key) !== storeId) delete m.key;
  return m;
}

function copy(from, to) {
  fs.cpSync(from, to, { recursive: true });
}

function pack(out, name, manifest) {
  const dir = path.join(out, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  for (const f of FILES) copy(path.join(DIR, f), path.join(dir, f));
  fs.writeFileSync(path.join(dir, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
  return dir;
}

function zip(dir, file) {
  fs.rmSync(file, { force: true });
  // -X: no extra file attributes, so the same sources give the same zip.
  execFileSync("zip", ["-q", "-X", "-r", file, "."], { cwd: dir, stdio: "inherit" });
  return file;
}

function main(argv) {
  const arg = (k) => {
    const i = argv.indexOf(k);
    return i >= 0 ? argv[i + 1] : undefined;
  };
  const tag = arg("--tag");
  const storeId = arg("--store-id") || "";
  const out = path.resolve(arg("--out") || path.join(DIR, "dist"));
  const chrome = JSON.parse(fs.readFileSync(path.join(DIR, "manifest.json"), "utf8"));
  const firefox = JSON.parse(fs.readFileSync(path.join(DIR, "manifest.firefox.json"), "utf8"));
  const problem = versionProblem(chrome, firefox, tag);
  if (problem) {
    console.error(`package.js: ${problem}`);
    process.exit(1);
  }
  if (storeId && !/^[a-p]{32}$/.test(storeId)) {
    console.error(`package.js: ${storeId} is not a Chrome extension id`);
    process.exit(1);
  }
  fs.mkdirSync(out, { recursive: true });
  const v = chrome.version;
  const store = storeManifest(chrome, storeId);
  const files = {
    chrome: zip(pack(out, "chrome", chrome), path.join(out, `luch-browser-extension-chrome-v${v}.zip`)),
    chromeStore: zip(pack(out, "chrome-store", store), path.join(out, `luch-browser-extension-chrome-store-v${v}.zip`)),
    firefox: zip(pack(out, "firefox", firefox), path.join(out, `luch-browser-extension-firefox-v${v}.zip`)),
  };
  console.log(JSON.stringify({ version: v, unpackedId: idFromKey(chrome.key), storeKeptKey: "key" in store, files }, null, 2));
}

if (require.main === module) main(process.argv.slice(2));
module.exports = { FILES, CHROME_UNPACKED, idFromKey, chromeVersion, versionProblem, storeManifest };
