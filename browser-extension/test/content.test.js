// SPDX-License-Identifier: GPL-3.0-or-later
// content.js itself, on a stand-in page with one video: a cast the page picked up again follows the TV it plays on,
// and once the show moved to another TV (PROTOCOL.md 4p) its states, controls and episodes are that TV's.
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const core = require("../core.js");

/** An element that takes whatever content.js does to it; `on` keeps its handlers, `kids` what was put in it. */
function element(tag = "div") {
  const classes = new Set();
  const el = {
    tagName: tag.toUpperCase(), style: {}, dataset: {}, kids: [], on: {}, textContent: "", value: "", innerHTML: "",
    disabled: false, isConnected: true, offsetWidth: 80,
    classList: { toggle: (c) => (classes.has(c) ? classes.delete(c) : classes.add(c)), contains: (c) => classes.has(c),
      add: (c) => classes.add(c), remove: (c) => classes.delete(c) },
    add: (o) => el.kids.push(o),
    appendChild: (k) => (el.kids.push(k), k),
    addEventListener: (ev, f) => (el.on[ev] = f),
    removeEventListener: () => {},
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 1280, bottom: 720, width: 1280, height: 720 }),
    querySelector: () => element("span"),
    querySelectorAll: () => [],
  };
  return el;
}

/** content.js on a page whose one video the background says is cast to `receiver` (a page picked up again). */
async function page(receiver) {
  const sent = [];
  let onMessage = null;
  const video = Object.assign(element("video"), { paused: false, ended: false, readyState: 4, muted: false, volume: 1,
    currentSrc: "https://cdn.example/film.m3u8", pause() { this.paused = true; }, play() { return Promise.resolve(); } });
  const parts = new Map(); // the shadow's controls, one per selector
  const shadow = Object.assign(element("shadow"), {
    querySelector: (sel) => parts.get(sel) || (parts.set(sel, element(sel.includes("select") || /rate|audio|sub|quality/.test(sel)
      ? "select" : "button")), parts.get(sel)),
  });
  const host = Object.assign(element("luch-layer"), { attachShadow: () => shadow });
  const document = {
    createElement: (t) => (t === "luch-layer" ? host : element(t)),
    body: element("body"),
    title: "Film",
    addEventListener: () => {},
    querySelectorAll: (sel) => (sel === "*" ? [video] : []),
  };
  const chrome = {
    runtime: {
      sendMessage(msg, reply) {
        sent.push(JSON.parse(JSON.stringify(msg)));
        const answer = msg.op === "active" ? { ok: true, receiver, seq: 1, state: { state: "playing", pos: 10, dur: 100 } }
          : { ok: true };
        setImmediate(() => reply(answer));
      },
      onMessage: { addListener: (f) => (onMessage = f) },
    },
    storage: { local: { get: async () => ({}), set: async () => {} } },
  };
  const window = { postMessage() {} };
  window.top = window;
  const ctx = vm.createContext({
    chrome, LuchCore: core, document, window, navigator: { language: "en" }, location: { href: "https://site.example/film",
      hostname: "site.example" }, Option: function Option(text, value) { this.text = text; this.value = value; },
    setTimeout: (f, ms) => { const t = setTimeout(f, Math.min(ms, 50)); if (t.unref) t.unref(); return t; },
    clearTimeout, setInterval: () => 0, Promise, URL, JSON, Date, Math, Number, String, Map, Set, WeakMap, console,
    innerWidth: 1280, innerHeight: 720, addEventListener: () => {},
  });
  vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "content.js"), "utf8"), ctx);
  await new Promise((r) => setTimeout(r, 20));
  const tell = (m) => onMessage(m, {}, () => {});
  const press = (sel) => parts.get(sel).onclick();
  const asked = (op) => sent.filter((m) => m.op === op);
  return { sent, tell, press, asked, parts, video };
}

test("after the move, the page follows the new TV: its states, its controls, its episodes", async () => {
  const p = await page("tv1");
  assert.equal(p.asked("active").length, 1);
  // Before: the old TV's states reach the panel, the controls go to it.
  p.tell({ luch: "state", receiver: "tv1", state: { state: "paused", pos: 20, dur: 100 }, at: Date.now(), seq: 1 });
  p.press(".play");
  assert.equal(p.asked("cmd").at(-1).receiver, "tv1");

  p.tell({ luch: "moved", from: "tv1", to: "tv2", name: "Bedroom TV" });
  assert.equal(p.parts.get(".title").textContent, "Playing on Bedroom TV");
  // A state of the new TV is the panel's; one the old TV still sends is not.
  p.tell({ luch: "state", receiver: "tv2", state: { state: "playing", pos: 30, dur: 100 }, at: Date.now(), seq: 1 });
  assert.equal(p.parts.get(".play").textContent, "⏸");
  p.tell({ luch: "state", receiver: "tv1", state: { state: "stopped" }, at: Date.now() });
  assert.equal(p.parts.get(".play").textContent, "⏸", "the old TV's stop is not the page's");
  // The controls, a new quality and the stop go to the new TV.
  p.press(".play");
  p.press(".back");
  assert.deepEqual(p.asked("cmd").slice(-2).map((m) => [m.receiver, m.cmd.do]), [["tv2", "pause"], ["tv2", "skip"]]);
  p.parts.get(".quality").value = "https://cdn.example/720.m3u8";
  p.parts.get(".quality").onchange();
  assert.equal(p.asked("recast").at(-1).receiver, "tv2");
  // The new TV asks for another episode: the page switches for it.
  p.tell({ luch: "switching", receiver: "tv2", ms: 5000 });
  p.press(".stop");
  assert.equal(p.asked("stop").at(-1).receiver, "tv2");
});

test("a move of another TV's show changes nothing on this page", async () => {
  const p = await page("tv1");
  p.tell({ luch: "moved", from: "tv9", to: "tv2", name: "Bedroom TV" });
  p.press(".play");
  assert.equal(p.asked("cmd").at(-1).receiver, "tv1");
  assert.notEqual(p.parts.get(".title").textContent, "Playing on Bedroom TV");
});
