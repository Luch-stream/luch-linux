// SPDX-License-Identifier: GPL-3.0-or-later
// The words in _locales/<lang>/messages.json (Chrome's and Firefox's format): every language has the same words
// with the same placeholders, each a text chrome.i18n would read the same, and every word the code asks for is in
// English (a language without it shows the English one).
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const c = require("../core.js");
const { words, readFile, DIR } = require("./words.js");

const LANGS = fs.readdirSync(DIR).filter((l) => fs.statSync(path.join(DIR, l)).isDirectory()).sort();
const file = (l) => readFile(`_locales/${l}/messages.json`);
const en = file("en");
const src = (f) => fs.readFileSync(path.join(__dirname, "..", f), "utf8");

/** A message's placeholders: its $1…$9 and $name$ (a "$$" is a plain "$"). */
function placeholders(m) {
  const text = m.message.replace(/\$\$/g, "");
  return [...text.matchAll(/\$([1-9]|[A-Za-z0-9_@]+\$)/g)].map((x) => x[1]).sort();
}

test("the languages: English, Russian, Ukrainian, each a folder with its messages.json", () => {
  assert.deepEqual(LANGS, ["en", "ru", "uk"]);
  for (const l of LANGS) assert.equal(c.langOf(l), l, `${l} is a language the extension picks`);
});

test("every language has the same words as English, with the same placeholders", () => {
  for (const l of LANGS) {
    const m = file(l);
    assert.deepEqual(Object.keys(m).sort(), Object.keys(en).sort(), `${l}: the same keys as en`);
    for (const k of Object.keys(en)) {
      assert.equal(typeof m[k].message, "string", `${l} ${k}`);
      assert.ok(m[k].message.trim(), `${l} ${k} is not empty`);
      assert.deepEqual(placeholders(m[k]), placeholders(en[k]), `${l} ${k}: the same placeholders`);
      assert.deepEqual(Object.keys(m[k].placeholders || {}).sort(), Object.keys(en[k].placeholders || {}).sort(), `${l} ${k}`);
    }
  }
});

test("the keys and texts are ones chrome.i18n reads the same way", () => {
  const seen = new Set();
  for (const k of Object.keys(en)) {
    // Chrome: ASCII letters, digits and _, matched without case; @@ is its own.
    assert.match(k, /^[A-Za-z0-9_]+$/, k);
    assert.ok(!seen.has(k.toLowerCase()), `${k}: another key differs only in case`);
    seen.add(k.toLowerCase());
  }
  // No placeholders are used yet: a "$" is written "$$", so chrome.i18n's text is core.js words()' text.
  for (const l of LANGS) for (const [k, m] of Object.entries(file(l))) assert.deepEqual(placeholders(m), [], `${l} ${k}`);
});

test("every word the code asks for is in English", () => {
  const w = words("en");
  const need = new Set();
  // popup.js: T.x is popup_x; content.js: T.x is page_x; anywhere: W.x / w.x is x.
  for (const [f, prefix] of [["popup.js", "popup_"], ["content.js", "page_"]]) {
    for (const m of src(f).matchAll(/\bT\.([a-z_]+)\b/g)) if (m[1] !== "reasons") need.add(prefix + m[1]);
  }
  for (const k of ["auto", "browser", "always", "never"]) need.add("popup_" + k);
  for (const f of ["core.js", "background.js", "popup.js", "content.js"]) {
    for (const m of src(f).matchAll(/\b[wW]\.([a-z]+_[a-z_]+)\b/g)) need.add(m[1]); // every key has a "_"
    for (const m of src(f).matchAll(/\)\)\.([a-z]+_[a-z_]+)\);/g)) need.add(m[1]); // (await wordsFor(...)).dash_old_tv
  }
  // core.js builds these keys: hostText, noSourceText, screenNote.
  for (const p of ["missing", "old", "stopped"]) for (const k of ["title", "text", "more"]) need.add(`host_${p}_${k}`);
  for (const why of ["not_started", "pieces", "hidden"]) need.add("no_source_" + why);
  for (const k of ["waiting", "nobody", "silent", "dropped"]) need.add("screen_" + k);
  assert.ok(need.size > 50, `found ${need.size}`);
  for (const k of need) assert.equal(typeof w[k], "string", `${k} is used but not in _locales/en/messages.json`);
  // And every English word is one of them, or the manifest's.
  for (const k of Object.keys(en)) assert.ok(need.has(k) || ["appName", "appDesc"].includes(k), `${k} is used nowhere`);
});

test("the code has no word tables left: its words are the files'", () => {
  for (const f of ["popup.js", "content.js", "background.js", "core.js"]) {
    assert.doesNotMatch(src(f), /[А-Яа-яЁёІіЇїЄєҐґ]/, `${f} has Russian or Ukrainian words`);
  }
});

test("a word a language lacks is English; a $$ is one $", () => {
  const w = c.wordsFrom({ a: { message: "A" }, b: { message: "B $$5" } }, { a: { message: "А" } });
  assert.deepEqual(w, { a: "А", b: "B $5" });
});

test("the words are read from the files as the browser has them: the language's, else English", async () => {
  const read = async (f) => readFile(f);
  assert.deepEqual(await c.words("ru-RU", read), words("ru"));
  assert.deepEqual(await c.words("de", async (f) => {
    if (!f.includes("/en/")) throw new Error("no such file");
    return readFile(f);
  }), words("en"));
});
