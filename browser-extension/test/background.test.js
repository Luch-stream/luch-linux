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
const { words, extensionFetch } = require("./words.js");

const TAB = 5;
const KODIK = "https://kodik.example/seria/1005/h5/720p?only_episode=true&episode=5";
const SITE_NAV = { by: "yummyanime", show: "Фрирен", episode: 5, prev: { episode: 4 }, next: { episode: 6 } };

/**
 * background.js with a browser and a native host of its own; `page(msg, frameId)` answers what it sends a frame's
 * content script, `world(frameId, op, args)` what main.js in a frame's page world returns (undefined: not there yet).
 */
function browser(page, { world = () => [], inFlight = () => {}, answer = () => null, tabUrl = "https://ru.yummyani.me/catalog/item/frieren",
  favIconUrl = "https://ru.yummyani.me/favicon.ico", incognito = false, stored = {},
  frames = [{ frameId: 0, url: "https://ru.yummyani.me/catalog/item/frieren" }, { frameId: 4, url: KODIK }] } = {}) {
  const on = {};
  const ev = (name) => ({ addListener: (f) => (on[name] = f) });
  const host = [];
  let fromHost = null;
  let hostGone = null;
  const port = {
    postMessage(m) {
      host.push(JSON.parse(JSON.stringify(m))); // as the browser passes it: JSON
      inFlight(m, fromHost); // what the host says while it has the request, before its answer
      const own = answer(m);
      setImmediate(() => fromHost(own ? Object.assign({ id: m.id }, own) : { id: m.id, ok: m.op === "receivers"
        ? [{ id: "tv", name: "TV", model: "", media: true }]
        : m.op === "cast" ? "media" : true }));
    },
    onMessage: { addListener: (f) => (fromHost = f) },
    onDisconnect: { addListener: (f) => (hostGone = f) },
  };
  const toFrames = [];
  const icons = []; // the toolbar's marks, as set
  const store = { ...stored }; // storage.local
  const injected = []; // {frameId, files} main.js put into a frame's page world
  const inWorld = new Set();
  const intervals = [];
  const clock = { t: 1_800_000_000_000 };
  const timers = [];
  const later = (f, ms) => {
    const t = setTimeout(f, ms);
    if (t.unref) t.unref();
    timers.push({ f, ms });
    return t;
  };
  const chrome = {
    runtime: { connectNative: () => port, onMessage: ev("message"), id: "luch", getURL: (f) => `chrome-extension://luch/${f}` },
    webRequest: { onHeadersReceived: ev("headers") },
    webNavigation: { onCommitted: ev("committed"), onHistoryStateUpdated: ev("history"), getAllFrames: async () => frames },
    tabs: {
      onRemoved: ev("removed"),
      get: async () => ({ url: tabUrl, title: "Фрирен — YummyAnime", favIconUrl, incognito }),
      sendMessage: (tabId, msg, o) => {
        toFrames.push({ tabId, msg, frameId: o && o.frameId });
        return Promise.resolve(page(msg, o && o.frameId));
      },
    },
    scripting: {
      async executeScript(o) {
        const frameId = (o.target.frameIds || [0])[0];
        assert.equal(o.world, "MAIN");
        if (o.files) {
          injected.push({ frameId, files: o.files });
          inWorld.add(frameId);
          return [{ frameId, result: null }];
        }
        if (!inWorld.has(frameId)) return [{ frameId, result: "absent" }];
        return [{ frameId, result: JSON.parse(JSON.stringify(await world(frameId, o.args[0], o.args.slice(1)) ?? null)) }];
      },
    },
    storage: { local: {
      get: async (keys) => {
        const out = {};
        for (const k of [].concat(keys || [])) if (k in store) out[k] = JSON.parse(JSON.stringify(store[k]));
        return out;
      },
      set: async (o) => void Object.assign(store, JSON.parse(JSON.stringify(o))),
    } },
    cookies: { getAll: async () => [] },
    action: { setIcon: async (o) => icons.push(o.path) },
  };
  const ctx = vm.createContext({
    chrome, LuchCore: core, LuchEpisodes: episodes, console, URL, Promise, AbortController,
    setTimeout: later, clearTimeout, setInterval: (f, ms) => intervals.push({ f, ms }),
    Date: { now: () => clock.t }, navigator: { language: "en" },
    fetch: extensionFetch("chrome-extension://luch/"), // its own files (the words); anything else offline
  });
  vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "background.js"), "utf8"), ctx);
  const ask = (msg, sender) => new Promise((res) => on.message(msg, Object.assign({ tab: { id: TAB } }, sender), (r) => res(JSON.parse(JSON.stringify(r)))));
  const casts = () => host.filter((m) => m.op === "cast");
  const settle = () => new Promise((r) => setTimeout(r, 20));
  /** The background's own timers that repeat (the nav every 5 s), run once. */
  const poll = async () => {
    for (const i of intervals) i.f();
    await settle();
  };
  const navs = () => host.filter((m) => m.op === "nav");
  const headers = (url, frameId = 4, type = "application/vnd.apple.mpegurl") =>
    on.headers({ tabId: TAB, url, frameId, responseHeaders: [{ name: "Content-Type", value: type }] });
  /** The episode's wait runs out (its 25 s timer, run now). */
  const giveUp = () => [...timers].reverse().find((t) => t.ms === 25000).f();
  const committed = (frameId, url) => on.committed({ tabId: TAB, frameId, url });
  const history = (frameId, url) => on.history({ tabId: TAB, frameId, url });
  return { history, gone: () => hostGone({ error: { message: "gone" } }), icons, store, ask, host, casts, navs, toFrames, injected, clock, settle, poll, headers, committed, giveUp, event: (m) => fromHost(m) };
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

const YOUTUBE = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
const castYouTube = (b) => b.ask(castMsg("blob:youtube", 42.8, { page: {
  title: "Video", pageUrl: YOUTUBE, currentTime: 42.8, paused: true, subs: ["https://cdn.example/sub.vtt"],
} }), { frameId: 4, url: YOUTUBE });

test("only media tracks YouTube, with state and commands but no headers, browser relay, or fallback", async () => {
  const b = browser(() => null, {
    stored: { relay: "browser", trusted: ["tv"] },
    answer: (m) => m.op === "state" ? { ok: { state: "paused", pos: 42, dur: 100 } } : null,
  });
  const r = await castYouTube(b);
  assert.equal(r.youtube, true);
  assert.equal(r.app, undefined);
  assert.deepEqual(r.state, { state: "paused", pos: 42, dur: 100 });
  assert.deepEqual(b.casts()[0].items, [YOUTUBE]);
  assert.deepEqual(b.casts()[0].options, { start: 42, title: "Video", paused: true });
  const sender = { frameId: 4, url: YOUTUBE };
  assert.equal((await b.ask({ op: "active" }, sender)).youtube, true);
  for (const cmd of [{ do: "play" }, { do: "pause" }, { do: "seek", pos: 52 }]) {
    assert.equal((await b.ask({ op: "cmd", receiver: "tv", cmd }, sender)).ok, true);
    assert.deepEqual(b.host.at(-1).cmd, cmd);
  }
  await b.ask({ op: "recast", receiver: "tv", url: "https://cdn.example/ad.mp4" }, sender);
  b.event({ event: "state", receiver: "tv", state: { state: "error", reason: "bad_link" } });
  await b.poll();
  assert.equal(b.casts().length, 1);
  assert.equal(b.injected.length, 0);
  assert.equal(b.toFrames.at(-1).msg.state.state, "error");
  b.event({ event: "state", receiver: "tv", state: { state: "stopped" } });
  assert.equal((await b.ask({ op: "active" }, sender)).receiver, undefined);
});

test("a second YouTube video in the same document uses the current watch link, not the initial sender URL", async () => {
  const b = browser(() => null);
  const next = "https://www.youtube.com/watch?v=anotherVideo";
  await castYouTube(b);
  b.history(4, next);
  const sender = { frameId: 4, url: YOUTUBE };
  const page = { pageUrl: next + "&list=queue", currentTime: 3, paused: false };
  await b.ask(castMsg("blob:youtube", 3, { page }), sender);
  assert.deepEqual(b.casts()[1].items, [next]);
  assert.equal(b.casts()[1].options.start, 3);
  assert.equal((await b.ask({ op: "active", pageUrl: next }, sender)).url, next);
  assert.equal((await b.ask({ op: "active", pageUrl: YOUTUBE }, sender)).receiver, undefined);
});

test("old progress during a new YouTube request cannot seed its timeline", async () => {
  let second = false;
  const b = browser(() => null, {
    inFlight(m, event) {
      if (second && m.op === "cast") event({ event: "state", receiver: "tv", state: { state: "playing", pos: 67, dur: 300 } });
    },
    answer: (m) => m.op === "state" ? { ok: { state: "playing", pos: 3, dur: 90 } } : null,
  });
  await castYouTube(b);
  second = true;
  const next = "https://www.youtube.com/watch?v=anotherVideo";
  b.history(4, next);
  const r = await b.ask(castMsg("blob:youtube", 3, { page: { pageUrl: next, currentTime: 3 } }), { frameId: 4, url: next });
  assert.equal(r.state.dur, 90);
  assert.equal(r.state.pos, 3);
});

test("a rejected YouTube stop does not detach the controls", async () => {
  const b = browser(() => null, { answer: (m) => m.op === "stop" ? { error: "not paused" } : null });
  await castYouTube(b);
  const sender = { frameId: 4, url: YOUTUBE };
  assert.equal((await b.ask({ op: "stop", receiver: "tv" }, sender)).ok, false);
  assert.equal((await b.ask({ op: "active" }, sender)).youtube, true);
});

test("leaving a managed YouTube video or losing the host releases the page", async () => {
  const b = browser(() => null);
  const sender = { frameId: 4, url: YOUTUBE };
  await castYouTube(b);
  b.history(4, YOUTUBE + "&t=45");
  assert.equal((await b.ask({ op: "active" }, sender)).receiver, "tv");
  b.history(4, "https://www.youtube.com/watch?v=anotherVideo");
  assert.equal((await b.ask({ op: "active" }, sender)).receiver, undefined);
  assert.equal(b.toFrames.at(-1).msg.state.reason, "page_left");
  assert.equal(b.host.some((m) => m.op === "stop"), false);
  await castYouTube(b);
  b.gone();
  assert.equal(b.toFrames.at(-1).msg.state.state, "stopped");
});

test("YouTube app acknowledgements and older host successes remain untracked", async () => {
  for (const ok of ["app", "open_app", true, null]) {
    const b = browser(() => null, { answer: (m) => m.op === "cast" && { ok } });
    const r = await castYouTube(b);
    assert.equal(r.app, "youtube");
    assert.equal((await b.ask({ op: "active" }, { frameId: 4, url: YOUTUBE })).receiver, undefined);
  }
});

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
  const b = browser(site({ ok: true, kind: "page" }), { tabUrl: "https://jut.su/naruuto/season-2/episode-5.html" });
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
  assert.deepEqual(b.navs().pop(), { id: b.navs().pop().id, op: "nav", receiver: "tv", failed: "no episode list on the page" });
});

test("a go for a TV this browser did not cast to is not its to answer (another browser may have)", async () => {
  const b = browser(site());
  await casting(b);
  const before = b.navs().length;
  b.event({ event: "go", receiver: "nobody", to: "prev" });
  await b.settle();
  assert.equal(b.navs().length, before);
});

// ---- what a page says is not trusted --------------------------------------------------------------------------------

test("a frame's rank is ours, by its adapter: an ad's frame saying rank -1 does not take the TV's buttons", async () => {
  const AD = { by: "heuristics", title: "Casino", episode: 1, next: { episode: 2, title: "WIN" } };
  const b = browser((msg, frameId) => {
    if (msg.luch !== "navProbe") return msg.luch === "go" ? { ok: true, kind: "frame" } : undefined;
    if (frameId === 0) return { adapter: "yummyanime", rank: 1, nav: SITE_NAV };
    if (frameId === 4) return { adapter: "heuristics", rank: -1, nav: AD };
    return { adapter: "evil", rank: -9, nav: AD };
  }, { world: (frameId, op) => (op === "read" ? [{ id: "playerjs", rank: -5, nav: AD }] : undefined) });
  await casting(b);
  assert.deepEqual(b.casts()[0].options.nav, episodes.clean(SITE_NAV));
});

test("a page world's player id is its own namespace: it cannot name ours, and its go runs in that page world", async () => {
  const PJ = { by: "playerjs", episode: 5, next: { episode: 6 } };
  const calls = [];
  const b = browser((msg) => (msg.luch === "go" ? (calls.push("content"), { ok: true, kind: "src" }) : null), {
    world: (frameId, op, args) => {
      if (op === "read") return frameId === 4 ? [{ id: "playerjs", nav: PJ }, { id: "yummyanime", nav: SITE_NAV }] : [];
      calls.push(`${op} ${frameId} ${args.join(" ")}`);
      return { ok: true, kind: "src" };
    },
  });
  await casting(b);
  assert.deepEqual(b.casts()[0].options.nav, episodes.clean(Object.assign({ show: "Фрирен — YummyAnime" }, PJ)), "the page's 'yummyanime' is not our site adapter");
  assert.ok(b.injected.some((i) => i.frameId === 4 && i.files.includes("main.js")), "main.js goes in when asked for");
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  assert.deepEqual(calls, ["go 4 playerjs next"]);
});

test("a cast that says it is the asked-for episode is one only while the TV waits for it", async () => {
  const b = browser(site());
  await casting(b);
  const r = await b.ask(castMsg("https://cdn.example/other.m3u8", 40, { receiver: "tv", fresh: true }), { frameId: 4, url: KODIK });
  assert.equal(r.ok, false);
  assert.equal(r.stale, true);
  assert.equal(b.casts().length, 1, "nothing else went to the TV");
});

test("once one frame delivered the episode, another frame's takeover is too late", async () => {
  const b = browser(site());
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  const url6 = "https://kodik.example/seria/1006/h6/720p?only_episode=true&episode=6";
  assert.equal((await b.ask(castMsg("https://cdn.example/ep6/master.m3u8", 0, { receiver: "tv", fresh: true }), { frameId: 4, url: url6 })).ok, true);
  const late = await b.ask(castMsg("https://cdn.example/ep6/master.m3u8", 0, { receiver: "tv", fresh: true }), { frameId: 9, url: url6 });
  assert.equal(late.stale, true);
  assert.equal(b.casts().length, 2);
});

test("after next, the top frame is the episode only on the same site; another site the person opened is not", async () => {
  const b = browser(site({ ok: true, kind: "page" }));
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  assert.equal((await b.ask({ op: "active" }, { frameId: 0, url: "https://news.example/" })).takeover, undefined);
  assert.equal((await b.ask({ op: "active" }, { frameId: 0, url: "https://ru.yummyani.me/catalog/item/frieren?ep=6" })).takeover, true);
});

test("a frame without a host of its own does not let any frame take the TV over", async () => {
  const b = browser(site());
  const r = await b.ask(castMsg("https://cdn.example/ep5/master.m3u8", 100), { frameId: 4, url: "about:blank" });
  assert.equal(r.ok, true, r.error);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  assert.equal((await b.ask({ op: "active" }, { frameId: 12, url: "https://ads.example/slot" })).takeover, undefined);
});

test("a blob player's new source before its new playlist: the TV waits for the new one, not the old episode again", async () => {
  const b = browser(site({ ok: true, kind: "src" }));
  b.headers("https://cdn.example/ep5/master.m3u8");
  const blob = (extra) => Object.assign({ op: "cast", video: { currentSrc: "blob:https://rezka.example/1", src: "", sources: [] },
    page: { title: "x", pageUrl: KODIK, currentTime: 100, paused: false, playbackRate: 1, subs: [] } }, extra);
  assert.equal((await b.ask(blob(), { frameId: 4, url: KODIK })).ok, true);
  b.clock.t += 1000;
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  const early = await b.ask(blob({ receiver: "tv", fresh: true }), { frameId: 4, url: KODIK });
  assert.equal(early.ok, false);
  assert.equal(early.retry, true);
  assert.equal(b.casts().length, 1, "the old episode is not cast again");
  b.headers("https://cdn.example/ep6/master.m3u8");
  const r = await b.ask(blob({ receiver: "tv", fresh: true }), { frameId: 4, url: KODIK });
  assert.equal(r.ok, true, r.error);
  assert.deepEqual(b.casts().pop().items, ["https://cdn.example/ep6/master.m3u8"]);
});

test("after the same <video> took the next episode, its nav goes again even if the page still says the same", async () => {
  const b = browser(site({ ok: true, kind: "src" }));
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  await b.ask({ op: "recast", receiver: "tv", url: "https://cdn.example/ep6/master.m3u8", start: 0 }, { frameId: 4, url: KODIK });
  const before = b.navs().length;
  await b.poll();
  assert.equal(b.navs().length, before + 1, "the TV that got the new episode without nav hears it again");
});

// ---- second review ------------------------------------------------------------------------------------------------

test("a page world's go that failed, or said something else, is a failure the TV hears at once", async () => {
  for (const answer of [{ ok: false, error: "no player" }, { ok: true, kind: "elsewhere" }, null, "src"]) {
    const b = browser(() => null, { world: (frameId, op) => (op === "read"
      ? (frameId === 4 ? [{ id: "playerjs", nav: { episode: 5, next: { episode: 6 } } }] : []) : answer) });
    await casting(b);
    b.event({ event: "go", receiver: "tv", to: "next" });
    await b.settle();
    assert.ok(b.navs().some((m) => m.failed), `answer ${JSON.stringify(answer)}`);
  }
});

test("rank by where a player may be: youtube only on YouTube, jellyfin only in the frame that cast; odd ids none", async () => {
  const NAV = (n) => ({ episode: n, next: { episode: n + 1 } });
  const b = browser(() => null, {
    frames: [{ frameId: 0, url: "https://ru.yummyani.me/x" }, { frameId: 4, url: KODIK }, { frameId: 12, url: "https://ads.example/slot" }],
    world: (frameId, op) => {
      if (op !== "read") return undefined;
      if (frameId === 12) return [{ id: "youtube", nav: NAV(100) }, { id: "jellyfin", nav: NAV(200) }, { id: "constructor", nav: NAV(300) },
        { id: "__proto__", nav: NAV(400) }];
      if (frameId === 4) return [...Array(7).fill({ id: "nope", nav: NAV(1) }), { id: "videojs", nav: NAV(500) }];
      return [{ id: "playerjs", nav: NAV(5) }];
    },
  });
  await casting(b);
  assert.equal(b.casts()[0].options.nav.episode, 5, "frame 12's claims and frame 4's eighth answer count for nothing");
});

test("the nav is read again only where it was found, the top and the frame that cast; all frames after a navigation", async () => {
  const b = browser(site(), { frames: [{ frameId: 0, url: "https://ru.yummyani.me/x" }, { frameId: 4, url: KODIK },
    { frameId: 12, url: "https://ads.example/a" }, { frameId: 13, url: "https://ads.example/b" }] });
  await casting(b);
  const probed = () => new Set(b.toFrames.filter((f) => f.msg.luch === "navProbe").map((f) => f.frameId));
  b.toFrames.length = 0;
  await b.poll();
  assert.deepEqual([...probed()].sort((x, y) => x - y), [0, 4]);
  b.committed(13, "https://ads.example/c");
  b.toFrames.length = 0;
  await b.poll();
  assert.deepEqual([...probed()].sort((x, y) => x - y), [0, 4, 12, 13]);
});

test("the next episode from another CDN in the same <video>: sent once the page says the episode changed", async () => {
  let nav = SITE_NAV;
  const b = browser((msg, frameId) => {
    if (msg.luch === "navProbe") return frameId === 0 ? { adapter: "yummyanime", nav } : null;
    if (msg.luch === "go") return { ok: true, kind: "src" };
    return undefined;
  });
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  nav = { by: "yummyanime", episode: 6, prev: { episode: 5 }, next: { episode: 7 } };
  await b.ask({ op: "recast", receiver: "tv", url: "https://other-cdn.example/ep6/master.m3u8", start: 0 }, { frameId: 4, url: KODIK });
  await b.settle();
  const last = b.casts().pop();
  assert.deepEqual(last.items, ["https://other-cdn.example/ep6/master.m3u8"]);
  assert.equal(last.options.start, 0);
});

test("something from another site that is not the episode (an ad): held, and sent only if nothing else came by the end", async () => {
  const b = browser(site({ ok: true, kind: "src" }));
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  await b.ask({ op: "recast", receiver: "tv", url: "https://ads.example/ad.m3u8", start: 0 }, { frameId: 4, url: KODIK });
  await b.settle();
  assert.equal(b.casts().length, 1, "the page still says episode 5: the TV keeps what it plays");
  await b.ask({ op: "recast", receiver: "tv", url: "https://cdn.example/ep6/master.m3u8", start: 0 }, { frameId: 4, url: KODIK });
  assert.deepEqual(b.casts().pop().items, ["https://cdn.example/ep6/master.m3u8"]);
});

test("a held source from another site goes to the TV at the deadline rather than nav_failed", async () => {
  const b = browser(site({ ok: true, kind: "src" }));
  await casting(b);
  b.event({ event: "go", receiver: "tv", to: "next" });
  await b.settle();
  await b.ask({ op: "recast", receiver: "tv", url: "https://far-cdn.example/ep6/master.m3u8", start: 0 }, { frameId: 4, url: KODIK });
  b.giveUp();
  await b.settle();
  assert.deepEqual(b.casts().pop().items, ["https://far-cdn.example/ep6/master.m3u8"]);
  assert.ok(!b.navs().some((m) => m.failed));
});

test("prev after next in a blob player: a playlist seen before counts as new when it loads again", async () => {
  const b = browser(site({ ok: true, kind: "src" }));
  b.headers("https://cdn.example/ep5/master.m3u8");
  const blob = (extra) => Object.assign({ op: "cast", video: { currentSrc: "blob:https://x.example/1", src: "", sources: [] },
    page: { title: "x", pageUrl: KODIK, currentTime: 100, paused: false, playbackRate: 1, subs: [] } }, extra);
  await b.ask(blob(), { frameId: 4, url: KODIK });
  b.clock.t += 1000;
  b.headers("https://cdn.example/ep6/master.m3u8");
  b.clock.t += 1000;
  b.event({ event: "go", receiver: "tv", to: "prev" });
  await b.settle();
  b.clock.t += 1000;
  b.headers("https://cdn.example/ep5/master.m3u8"); // seen before, loaded again
  const r = await b.ask(blob({ receiver: "tv", fresh: true }), { frameId: 4, url: KODIK });
  assert.equal(r.ok, true, r.error);
  assert.deepEqual(b.casts().pop().items, ["https://cdn.example/ep5/master.m3u8"]);
});

test("a state is told with the seq of the cast it belongs to: the previous episode's, late, never with the re-cast's", async () => {
  let late = [];
  const b = browser(site(), { inFlight: (m, say) => m.op === "cast" && late.splice(0).forEach((state) =>
    say({ event: "state", receiver: "tv", state })) });
  const first = await casting(b);
  const told = () => b.toFrames.filter((f) => f.msg.luch === "state").map((f) => f.msg);
  b.event({ event: "state", receiver: "tv", state: { state: "playing", pos: 1400 } });
  await b.settle();
  assert.equal(told().at(-1).seq, first.seq, "the cast's own state");
  // The episode re-cast: while the background prepares it and while the host has it, the last episode's end comes.
  const again = b.ask(castMsg("https://cdn.example/ep6/master.m3u8", 0), { frameId: 4, url: KODIK });
  b.event({ event: "state", receiver: "tv", state: { state: "ended", pos: 1420 } });
  // While the host has it: the last episode's late pause and end, then the new one's own first states (the TV sends
  // them right after media_ready, which may reach the browser before the host's answer).
  late = [{ state: "paused", pos: 1420 }, { state: "ended", pos: 1420 }, { state: "loading" }, { state: "paused", pos: 0 }];
  const second = await again;
  assert.equal(second.ok, true, second.error);
  assert.equal(typeof second.seq, "number");
  assert.notEqual(second.seq, first.seq);
  assert.equal(told().length, 6, "the late ones were told");
  for (const m of told().slice(1, 4)) assert.notEqual(m.seq, second.seq, `${m.state.state} ${m.state.pos}`);
  for (const m of told().slice(4)) assert.equal(m.seq, second.seq, `${m.state.state} ${m.state.pos}`);
  b.event({ event: "state", receiver: "tv", state: { state: "loading" } });
  await b.settle();
  assert.equal(told().at(-1).seq, second.seq, "the new episode's state, after the host's answer");
});

test("the toolbar's mark says a cast is on, paused, then over; white once a page says the toolbar is dark", async () => {
  const b = browser(site());
  await casting(b);
  assert.equal(b.icons.at(-1)[16], "icons/tray-showing-template-16.png");
  b.event({ event: "state", receiver: "tv", state: { state: "paused", pos: 3 } });
  await b.settle();
  assert.equal(b.icons.at(-1)[16], "icons/tray-paused-template-16.png");
  await b.ask({ op: "scheme", dark: true }, { frameId: 0 });
  assert.equal(b.icons.at(-1)[32], "icons/tray-paused-white-32.png");
  await b.ask({ op: "stop", receiver: "tv" }, { frameId: 4, url: KODIK });
  assert.equal(b.icons.at(-1)[16], "icons/tray-idle-white-16.png");
});

test("a new worker shows the mark at rest; the host going away takes the cast's mark with it", async () => {
  const b = browser(site());
  await b.settle();
  assert.equal(b.icons[0][16], "icons/tray-idle-template-16.png");
  await casting(b);
  assert.equal(b.icons.at(-1)[16], "icons/tray-showing-template-16.png");
  b.gone();
  assert.equal(b.icons.at(-1)[16], "icons/tray-idle-template-16.png");
});

test("the tab's title and icon go as the media's page; the title is the episode's", async () => {
  const b = browser(site());
  await casting(b);
  const o = b.casts()[0].options;
  assert.deepEqual(o.page, { title: "Фрирен — YummyAnime", icon: "https://ru.yummyani.me/favicon.ico" });
  assert.equal(o.title, "Фрирен · E5");
});

test("a browser's own icon is no page icon; without episodes the title is the tab's", async () => {
  const b = browser(() => undefined, { favIconUrl: "chrome://favicon/x" });
  await casting(b);
  const o = b.casts()[0].options;
  assert.deepEqual(o.page, { title: "Фрирен — YummyAnime" });
  assert.equal(o.title, "Фрирен — YummyAnime");
});

test("the page's MediaSession title is the media's", async () => {
  const b = browser(() => undefined);
  const m = castMsg("https://cdn.example/ep5/master.m3u8", 100);
  m.page.mediaTitle = "Episode 5: The Hero's Party";
  assert.equal((await b.ask(m, { frameId: 4, url: KODIK })).ok, true);
  assert.equal(b.casts()[0].options.title, "Episode 5: The Hero's Party");
});

test("the speed chosen on a site is the next cast's there", async () => {
  const b = browser(() => undefined);
  await casting(b);
  assert.equal(b.casts()[0].options.rate, undefined);
  assert.equal((await b.ask({ op: "cmd", receiver: "tv", cmd: { do: "rate", rate: 1.5 } })).ok, true);
  assert.deepEqual(b.store.rates, { "ru.yummyani.me": 1.5 });
  await casting(b);
  assert.equal(b.casts()[1].options.rate, 1.5);
  // one chosen on the TV's remote too
  b.event({ event: "state", receiver: "tv", state: { state: "playing", pos: 101, rate: 2, by: "receiver" } });
  await b.settle();
  assert.deepEqual(b.store.rates, { "ru.yummyani.me": 2 });
  // the page's own speed wins and is kept
  const m = castMsg("https://cdn.example/ep5/master.m3u8", 100);
  m.page.playbackRate = 1.25;
  await b.ask(m, { frameId: 4, url: KODIK });
  assert.equal(b.casts()[2].options.rate, 1.25);
  assert.deepEqual(b.store.rates, { "ru.yummyani.me": 1.25 });
});

test("a private window's site speed is not written down; a state before the cast went is not the site's", async () => {
  const b = browser(() => undefined, { incognito: true });
  await casting(b);
  await b.ask({ op: "cmd", receiver: "tv", cmd: { do: "rate", rate: 1.5 } });
  b.event({ event: "state", receiver: "tv", state: { state: "playing", pos: 101, rate: 2, by: "receiver" } });
  await b.settle();
  assert.equal(b.store.rates, undefined);

  // the last media's late state, come while the new cast is still being asked: its 2x is not this site's
  const late = browser(() => undefined, { inFlight: (m, tell) => m.op === "cast" && tell({ event: "state", receiver: "tv",
    state: { state: "loading", pos: 0, rate: 2, by: "receiver" } }) });
  await casting(late);
  await late.settle();
  assert.equal(late.store.rates, undefined);
});

test("a page's MediaSession title is cleaned by the text rule; a page's 8x goes as 4x and is kept so", async () => {
  const b = browser(() => undefined);
  const m = castMsg("https://cdn.example/ep5/master.m3u8", 100);
  m.page.mediaTitle = " Episode\u2028 5 ";
  m.page.playbackRate = 8;
  assert.equal((await b.ask(m, { frameId: 4, url: KODIK })).ok, true);
  assert.equal(b.casts()[0].options.title, "Episode 5");
  assert.equal(b.casts()[0].options.rate, 4);
  assert.deepEqual(b.store.rates, { "ru.yummyani.me": 4 });
});

test("the show moves to another TV: the page follows the new one, the old one's stop is not the page's", async () => {
  const b = browser(site());
  await casting(b);
  const told = () => b.toFrames.filter((f) => f.msg.luch === "state").map((f) => [f.msg.receiver, f.msg.state.state]);
  const moved = b.ask({ op: "move", receiver: "tv", to: "tv2" });
  // While the move runs: the new TV starts, then the old one is stopped.
  b.event({ event: "state", receiver: "tv2", state: { state: "playing", pos: 101 } });
  b.event({ event: "state", receiver: "tv", state: { state: "stopped", reason: "sender" } });
  const r = await moved;
  assert.equal(r.ok, true, r.error);
  const asked = b.host.find((m) => m.op === "move");
  assert.deepEqual([asked.receiver, asked.to], ["tv", "tv2"]);
  await b.settle();
  // Until it is told the cast moved, the page knows it by the old TV: the new one's state comes under that id.
  assert.deepEqual(told(), [["tv", "playing"]], "the old TV's stop never reached the page");
  const said = b.toFrames.find((f) => f.msg.luch === "moved");
  assert.deepEqual([said.msg.from, said.msg.to, said.frameId], ["tv", "tv2", 4]);
  b.event({ event: "state", receiver: "tv2", state: { state: "paused", pos: 120 } });
  b.event({ event: "state", receiver: "tv", state: { state: "playing", pos: 5 } });
  await b.settle();
  assert.deepEqual(told().at(-1), ["tv2", "paused"]);
  assert.equal(told().length, 2, "the old TV is not followed any more");
});

test("a move made elsewhere (GNOME, luchctl) takes this browser's cast to the new TV; its episodes go there", async () => {
  const b = browser(site());
  await casting(b);
  b.event({ event: "moved", from: "tv", to: "tv2" });
  await b.settle();
  assert.deepEqual(b.toFrames.filter((f) => f.msg.luch === "moved").map((f) => [f.msg.from, f.msg.to]), [["tv", "tv2"]]);
  b.event({ event: "state", receiver: "tv2", state: { state: "playing", pos: 130 } });
  await b.settle();
  const last = b.toFrames.filter((f) => f.msg.luch === "state").at(-1).msg;
  assert.deepEqual([last.receiver, last.state.pos], ["tv2", 130]);
  // The new TV asks for the next episode: the page that cast it switches it.
  b.event({ event: "go", receiver: "tv2", to: "next" });
  await b.settle();
  assert.ok(b.toFrames.some((f) => f.msg.luch === "go"), "the episode follows the show");
});

test("a move that did not happen gives another tab's cast on the new TV back, and leaves this one where it was", async () => {
  const b = browser(site(), { answer: (m) => (m.op === "move" ? { error: "Could not move to Bedroom TV: busy. Still on TV." } : null) });
  await casting(b);
  // Another cast of this browser plays on tv2 (another tab's): its states reach it.
  await b.ask(castMsg("https://cdn.example/other.m3u8", 0, { receiver: "tv2" }), { frameId: 4, url: KODIK, tab: { id: 9 } });
  const r = await b.ask({ op: "move", receiver: "tv", to: "tv2" });
  assert.equal(r.ok, false);
  assert.match(r.error, /Still on TV/);
  b.event({ event: "state", receiver: "tv2", state: { state: "playing", pos: 7 } });
  b.event({ event: "state", receiver: "tv", state: { state: "playing", pos: 140 } });
  await b.settle();
  const states = b.toFrames.filter((f) => f.msg.luch === "state").map((f) => [f.tabId, f.msg.receiver, f.msg.state.pos]);
  assert.deepEqual(states.slice(-2), [[9, "tv2", 7], [5, "tv", 140]]);
});

test("a move made elsewhere: the old TV's stop for it does not end the page's cast, the moved event takes it on", async () => {
  const b = browser(site());
  await casting(b);
  // luchd stops the old TV before it says the move is over: that stop says "moved".
  b.event({ event: "state", receiver: "tv", state: { state: "stopped", reason: "moved" } });
  await b.settle();
  assert.ok(!b.toFrames.some((f) => f.msg.luch === "state" && f.msg.state.state === "stopped"), "the page keeps its cast");
  b.event({ event: "moved", from: "tv", to: "tv2" });
  b.event({ event: "state", receiver: "tv2", state: { state: "playing", pos: 140 } });
  await b.settle();
  assert.deepEqual(b.toFrames.filter((f) => f.msg.luch === "moved").map((f) => [f.msg.from, f.msg.to]), [["tv", "tv2"]]);
  const last = b.toFrames.filter((f) => f.msg.luch === "state").at(-1).msg;
  assert.deepEqual([last.receiver, last.state.pos], ["tv2", 140]);
});

test("a move onto a TV this same page cast to before and saw end leaves the moved page alone", async () => {
  const b = browser(site());
  await b.ask(castMsg("https://cdn.example/ep4/master.m3u8", 0, { receiver: "tv2" }), { frameId: 4, url: KODIK });
  b.event({ event: "state", receiver: "tv2", state: { state: "ended", pos: 1400 } });
  await casting(b);
  const r = await b.ask({ op: "move", receiver: "tv", to: "tv2" });
  assert.equal(r.ok, true, r.error);
  await b.settle();
  const stops = b.toFrames.filter((f) => f.msg.luch === "state" && f.msg.state.state === "stopped");
  assert.deepEqual(stops, [], "nothing tells the page its cast stopped");
});

test("the ink told as the worker wakes wins over the one kept from before, and is kept", async () => {
  for (const [kept, told] of [[true, false], [false, true]]) {
    const b = browser(site(), { stored: { darkToolbar: kept } });
    await b.ask({ op: "scheme", dark: told });
    await b.settle();
    const ink = told ? "white" : "template";
    assert.equal(b.icons.at(-1)[16], `icons/tray-idle-${ink}-16.png`, `kept ${kept}, told ${told}`);
    assert.equal(b.store.darkToolbar, told);
  }
});

test("a worker woken without being told shows the ink kept from before", async () => {
  const b = browser(site(), { stored: { darkToolbar: true } });
  await b.settle();
  assert.equal(b.icons.at(-1)[16], "icons/tray-idle-white-16.png");
});

test("the words come from _locales in the page's language: a page asks for them, a cast's error is in them", async () => {
  const b = browser(() => null);
  assert.deepEqual((await b.ask({ op: "words", lang: "uk-UA" })).words, words("uk"));
  assert.deepEqual((await b.ask({ op: "words", lang: "de-DE" })).words, words("en"), "no folder: English");
  const page = { title: "Film", pageUrl: KODIK, currentTime: 0, paused: false, playbackRate: 1, subs: [], lang: "ru-RU" };
  const r = await b.ask(castMsg("blob:https://kodik.example/x", 0, { page }), { frameId: 4, url: KODIK });
  assert.equal(r.ok, false);
  assert.equal(r.error, words("ru").no_source_not_started);
});
