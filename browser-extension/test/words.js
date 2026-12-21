// SPDX-License-Identifier: GPL-3.0-or-later
// The extension's words for the tests, read from _locales as the browser would (core.js words()).
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const c = require("../core.js");

const DIR = path.join(__dirname, "..", "_locales");

/** A messages.json of the extension, by its path in the extension ("_locales/ru/messages.json"), as JSON. */
function readFile(file) {
  return JSON.parse(fs.readFileSync(path.join(__dirname, "..", file), "utf8"));
}

/** The words in `lang` as the extension has them: English where a language has no folder or no such word. */
function words(lang) {
  const l = c.langOf(lang);
  const own = l !== "en" && fs.existsSync(path.join(DIR, l)) ? readFile(`_locales/${l}/messages.json`) : {};
  return c.wordsFrom(readFile("_locales/en/messages.json"), own);
}

/** A fetch() for a test's extension: its own chrome-extension:// files from disk, anything else offline. */
function extensionFetch(base) {
  return async (url) => {
    if (!String(url).startsWith(base)) throw new Error("offline");
    const file = String(url).slice(base.length);
    if (!fs.existsSync(path.join(__dirname, "..", file))) return { ok: false, status: 404, json: async () => ({}) };
    return { ok: true, status: 200, json: async () => readFile(file) };
  };
}

module.exports = { words, readFile, extensionFetch, DIR };
