// SPDX-License-Identifier: GPL-3.0-or-later
// background.js itself, in a stand-in for the browser: the TV asks for the next episode, the page switches it one of
// three ways (the same <video>, a new iframe, a new page), and the first video the tab then plays goes to the same TV
// from its start. Nothing else in the tab takes the TV over, and the wait ends.
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const core = require("../core.js");
const episodes = require("../episodes.js");

const TAB = 5;
const KODIK = "https://kodik.example/seria/1005/h5/720p?only_episode=true&episode=5";
const SITE_NAV = { by: "yummyanime", show: "Фрирен", episode: 5, prev: { episode: 4 }, next: { episode: 6 } };

/** background.js with a browser and a native host of its own; `page(msg, frameId)` answers what it sends a frame. */
function browser(page) {
  const on = {};
  const ev = (name) => ({ addListener: (f) => (on[name] = f) });
  const host = [];
  let fromHost = null;
  const port = {
    postMessage(m) {
      host.push(JSON.parse(JSON.stringify(m))); // as the browser passes it: JSON
      setImmediate(() => fromHost({ id: m.id, ok: m.op === "receivers" ? [{ id: "tv", name: "TV", model: "", media: true }]
        : m.op === "cast" ? "media" : true }));
    },
    onMessage: { addListener: (f) => (fromHost = f) },
    onDisconnect: { addListener() {} },
  };
  const toFrames = [];
  const clock = { t: 1_800_000_000_000 };
  const later = (f, ms) => {
    const t = setTimeout(f, ms);
    if (t.unref) t.unref();
    return t;
  };
  const chrome = {
    runtime: { connectNative: () => port, onMessage: ev("message"), id: "luch" },
    webRequest: { onHeadersReceived: ev("headers") },
    webNavigation: { onCommitted: ev("committed"), getAllFrames: async () => [{ frameId: 0 }, { frameId: 4 }] },
    tabs: {
      onRemoved: ev("removed"),
      get: async () => ({ url: "https://ru.yummyani.me/catalog/item/frieren", title: "Фрирен — YummyAnime" }),
      sendMessage: (tabId, msg, o) => {
        toFrames.push({ tabId, msg, frameId: o && o.frameId });
        return Promise.resolve(page(msg, o && o.frameId));
      },
    },
    storage: { local: { get: async () => ({}), set: async () => {} } },
    cookies: { getAll: async () => [] },
  };
  const ctx = vm.createContext({
    chrome, LuchCore: core, LuchEpisodes: episodes, console, URL, Promise, AbortController,
    setTimeout: later, clearTimeout, setInterval: () => 0,
    Date: { now: () => clock.t }, navigator: { language: "en" },
    fetch: async () => {
      throw new Error("offline");
    },
  });
  vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "background.js"), "utf8"), ctx);
  const ask = (msg, sender) => new Promise((res) => on.message(msg, Object.assign({ tab: { id: TAB } }, sender), (r) => res(JSON.parse(JSON.stringify(r)))));
  const casts = () => host.filter((m) => m.op === "cast");
  const settle = () => new Promise((r) => setTimeout(r, 20));
  return { ask, host, casts, toFrames, clock, settle, event: (m) => fromHost(m) };
}

/** A frame's "send this video": its own link, `at` s in. */
const castMsg = (url, at, extra) => Object.assign({ op: "cast", video: { currentSrc: url, src: url, sources: [] },
  page: { title: "kodik player", pageUrl: KODIK, currentTime: at, paused: false, playbackRate: 1, subs: [] } }, extra);

/** The top frame (the site) knows the episodes; the Kodik frame (4) plays them. */
function site(goAnswer = { ok: true, kind: "frame" }) {
  return (msg, frameId) => {
    if (msg.luch === "navProbe") return frameId === 0 ? { adapter: "yummyanime", rank: 1, nav: SITE_NAV } : null;
    if (msg.luch === "go") return goAnswer;
    return undefined;
  };
}

async function casting(b) {
  const r = await b.ask(castMsg("https://cdn.example/ep5/master.m3u8", 100), { frameId: 4, url: KODIK });
  assert.equal(r.ok, true, r.error);
  return r;
}

test("the cast carries the site's episodes, and the TV's title says which", async () => {
  const b = browser(site());
  await casting(b);
  const cast = b.casts()[0];
  assert.deepEqual(cast.options.nav, episodes.clean(SITE_NAV));
  assert.equal(cast.options.title, "Фрирен · E5");
  assert.equal(cast.options.start, 100);
});

test("next, the same <video> (kind A): its new source goes to the TV from 0:00", async () => {
  const b = browser(site({ ok: true, kind: "src" }));
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  const go = b.toFrames.find((f) => f.msg.luch === "go");
  assert.deepEqual([go.frameId, go.msg.to, go.msg.adapter], [0, "next", "yummyanime"]);
  assert.ok(b.toFrames.some((f) => f.msg.luch === "switching" && f.frameId === 4), "the playing frame watches its video");
  const r = await b.ask({ op: "recast", receiver: "tv", url: "https://cdn.example/ep6/master.m3u8", start: 130 }, { frameId: 4, url: KODIK });
  assert.equal(r.ok, true, r.error);
  const last = b.casts().pop();
  assert.deepEqual(last.items, ["https://cdn.example/ep6/master.m3u8"]);
  assert.equal(last.options.start, 0);
  assert.equal(last.options.nav, undefined, "the old episode's neighbours are not sent with the new one");
  // Another change of source later is a quality or a seek again: from where it is.
  await b.ask({ op: "recast", receiver: "tv", url: "https://cdn.example/ep6/720.m3u8", start: 50 }, { frameId: 4, url: KODIK });
  assert.equal(b.casts().pop().options.start, 50);
});

test("next, a new iframe (kind B): the player's new frame casts to the same TV from 0:00", async () => {
  const b = browser(site());
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  const url6 = "https://kodik.example/seria/1006/h6/720p?only_episode=true&episode=6";
  // An ad's frame on another host coming up meanwhile is not it.
  assert.equal((await b.ask({ op: "active" }, { frameId: 12, url: "https://ads.example/slot" })).takeover, undefined);
  const a = await b.ask({ op: "active" }, { frameId: 4, url: url6 });
  assert.equal(a.takeover, true);
  assert.equal(a.receiver, "tv");
  const r = await b.ask(castMsg("https://cdn.example/ep6/master.m3u8", 12, { receiver: "tv", fresh: true }), { frameId: 4, url: url6 });
  assert.equal(r.ok, true, r.error);
  const last = b.casts().pop();
  assert.deepEqual(last.items, ["https://cdn.example/ep6/master.m3u8"]);
  assert.equal(last.options.start, 0);
  // Done: the next frame to come up is on its own again.
  assert.equal((await b.ask({ op: "active" }, { frameId: 4, url: "https://kodik.example/seria/1007/h7/720p" })).takeover, undefined);
});

test("next, a new page (kind C): the tab's new page casts to the same TV from 0:00", async () => {
  const b = browser(site({ ok: true, kind: "page" }));
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  const a = await b.ask({ op: "active" }, { frameId: 0, url: "https://jut.su/naruuto/season-2/episode-6.html" });
  assert.equal(a.takeover, true);
  await b.ask(castMsg("https://r1.example/naruto/2/6.720.mp4", 3, { receiver: "tv" }), { frameId: 0, url: "https://jut.su/naruuto/season-2/episode-6.html" });
  assert.equal(b.casts().pop().options.start, 0);
});

test("without the TV asking, a new frame or page starts afresh, as before", async () => {
  const b = browser(site());
  await casting(b);
  assert.deepEqual(await b.ask({ op: "active" }, { frameId: 0, url: "https://jut.su/other.html" }), { ok: true });
  // The frame that cast, reloaded, picks its panel up again.
  assert.equal((await b.ask({ op: "active" }, { frameId: 7, url: KODIK })).receiver, "tv");
});

test("the wait for the other episode ends: after 30 s nothing takes the TV over, and the TV hears it failed", async () => {
  const b = browser(site());
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  b.clock.t += 31_000;
  assert.equal((await b.ask({ op: "active" }, { frameId: 0, url: "https://ru.yummyani.me/x" })).takeover, undefined);
});

test("a page that cannot switch, or nothing to switch to: nav failed goes to the TV at once", async () => {
  const b = browser(site({ ok: false, error: "no episode list on the page" }));
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  assert.deepEqual(b.host.filter((m) => m.op === "nav").pop(), { id: b.host.filter((m) => m.op === "nav").pop().id, op: "nav",
    receiver: "tv", failed: "no episode list on the page" });
  b.event({ event: "go", receiver: "nobody", to: "prev" });
  await b.settle();
  assert.equal(b.host.filter((m) => m.op === "nav").pop().receiver, "nobody");
});
