// SPDX-License-Identifier: GPL-3.0-or-later
// The extension's middle: watches which media links each tab loads, talks to luchd through the native host
// (`luchctl`, see luchctl/src/native.rs) and passes the TV's playback state to the tab that cast. For a cast "through
// the browser" it also fetches what the TV asks for, for the host to pass on (README, "The host's messages").
"use strict";
if (typeof importScripts === "function" && typeof LuchCore === "undefined") importScripts("core.js", "episodes.js");
const B = typeof browser !== "undefined" ? browser : chrome;
const HOST = "dev.luch.host";

// ---- the words: _locales/<lang>/messages.json in the language the extension picks (core.js words()) ----------

/** Each language's words, as asked: the background's own, and a page's (its navigator.language) for its errors. */
const wordsByLang = new Map();
function wordsFor(lang) {
  const l = LuchCore.langOf(lang);
  if (!wordsByLang.has(l)) {
    const read = (file) => fetch(B.runtime.getURL(file)).then((r) => {
      if (!r.ok) throw new Error(`${file}: ${r.status}`);
      return r.json();
    });
    const w = LuchCore.words(l, read);
    wordsByLang.set(l, w);
    w.catch(() => wordsByLang.get(l) === w && wordsByLang.delete(l)); // asked again next time
  }
  return wordsByLang.get(l);
}
/** The background's own words once read (a host that will not start is told in them), null before. */
let W = null;
const wordsReady = wordsFor(navigator.language).then((w) => (W = w), () => null);

// ---- media links seen per tab (a blob: player's real source) ----------------------------------------------

const seen = new Map(); // tabId -> [{url, kind, type, frameId}], oldest first, at most 40
const subsSeen = new Map(); // tabId -> subtitle links the page loaded (VTT, SRT, ASS)
const pieces = new Map(); // tabId -> how many pieces of streams the page loaded (none of them castable)
function remember(tabId, url, type, frameId) {
  if (tabId < 0) return;
  if (LuchCore.isSubtitle(url, type)) {
    const subs = subsSeen.get(tabId) || [];
    if (!subs.includes(url)) subs.push(url);
    subsSeen.set(tabId, subs.slice(-8));
    return;
  }
  const kind = LuchCore.kindOf(url, type);
  if (!kind) return;
  if (kind === "file" && LuchCore.isSegment(url)) {
    pieces.set(tabId, (pieces.get(tabId) || 0) + 1); // a piece of a stream, not a file to cast
    return;
  }
  // A link loaded again (the previous episode after the next) is as new as one never seen: to the end, its time now.
  const list = (seen.get(tabId) || []).filter((s) => s.url !== url);
  list.push({ url, kind, type: type || "", frameId, at: Date.now() });
  if (list.length > 40) list.shift();
  seen.set(tabId, list);
}
B.webRequest.onHeadersReceived.addListener(
  (d) => {
    const type = ((d.responseHeaders || []).find((h) => h.name.toLowerCase() === "content-type") || {}).value;
    remember(d.tabId, d.url, type, d.frameId);
  },
  { urls: ["<all_urls>"], types: ["media", "xmlhttprequest", "other"] },
  ["responseHeaders"]
);
B.webNavigation &&
  B.webNavigation.onCommitted.addListener((d) => {
    forgetYouTubePage(d);
    toSweep.add(d.tabId); // a frame with another page: all frames are asked about episodes again
    if (d.frameId === 0) {
      seen.delete(d.tabId);
      subsSeen.delete(d.tabId);
      pieces.delete(d.tabId);
    } else if (seen.has(d.tabId)) {
      // An iframe that loads another page (a site's next episode in the same player frame) drops what it loaded.
      seen.set(d.tabId, seen.get(d.tabId).filter((s) => s.frameId !== d.frameId));
    }
  });
B.webNavigation?.onHistoryStateUpdated?.addListener(forgetYouTubePage);
B.tabs.onRemoved.addListener((tabId) => {
  forgetYouTubePage({ tabId, frameId: 0 });
  seen.delete(tabId);
  subsSeen.delete(tabId);
  pieces.delete(tabId);
});

/** Which of a file's sibling qualities exist: a 1-byte request each, 3 s at most for all. */
async function probeVariants(url) {
  const tries = LuchCore.variantLinks(url).map(async (v) => {
    const ctl = new AbortController();
    const t = setTimeout(() => ctl.abort(), 3000);
    try {
      const r = await fetch(v.url, { headers: { Range: "bytes=0-0" }, credentials: "include", signal: ctl.signal });
      const type = r.headers.get("content-type") || "";
      return (r.status === 206 || r.status === 200) && !/text\/html/i.test(type) ? v : null;
    } catch (e) {
      return null;
    } finally {
      clearTimeout(t);
      ctl.abort();
    }
  });
  return (await Promise.all(tries)).filter(Boolean);
}

// ---- the native host -----------------------------------------------------------------------------------

let port = null;
let nextId = 1;
const waiting = new Map();
/**
 * The toolbar's mark follows the casts (LuchCore.trayIcon): Luch's tray mark, with its dot while a cast is on, its
 * bars while all are paused. Dark or light as the pages and the popup say the browser is (a service worker cannot
 * ask); Firefox's background page can.
 */
let darkToolbar = typeof matchMedia === "function" && matchMedia("(prefers-color-scheme: dark)").matches;
/** The dark flag as last told, kept for the next start of the worker (Chrome stops it when idle). */
let toldDark = false; // told since this worker started: the kept ink no longer counts
let keptDark = null; // the ink in storage, once read (null: not read yet)
function setDark(dark) {
  toldDark = true;
  if (typeof matchMedia !== "function" && keptDark !== dark) {
    keptDark = dark;
    Promise.resolve(B.storage.local.set({ darkToolbar: dark })).catch(() => {});
  }
  if (darkToolbar === dark) return;
  darkToolbar = dark;
  showTray();
}
function showTray() {
  if (!B.action || !B.action.setIcon) return;
  const icon = LuchCore.trayIcon([...casts.values()].map((c) => c.state), darkToolbar);
  Promise.resolve(B.action.setIcon({ path: icon.path })).catch(() => {});
}

/** receiver id -> {tabId, via, last state, the cast request (for a relayed retry)}; the toolbar's mark follows it. */
const casts = new (class extends Map {
  set(k, v) {
    super.set(k, v);
    showTray();
    return this;
  }
  delete(k) {
    const had = super.delete(k);
    showTray();
    return had;
  }
  clear() {
    super.clear();
    showTray();
  }
})();

// Until the host acknowledges the new video, receiver events may still belong to the previous one.
const youtubeAsks = new Map();

function endCastInPage(receiver, c, reason) {
  toTab(c.tabId, { luch: "state", receiver, state: { state: "stopped", reason }, seq: c.seq }, c.frameId);
}

function detachCast(receiver, c, reason) {
  casts.delete(receiver);
  endCastInPage(receiver, c, reason);
}

function forgetYouTubePage({ tabId, frameId, url }) {
  const video = LuchCore.youtubeLink(url);
  const left = (c) => c.tabId === tabId && (frameId === 0 || frameId === c.frameId) &&
    !(frameId === c.frameId && video === c.request.url);
  for (const [receiver, c] of casts) if (c.youtube && left(c)) detachCast(receiver, c, "page_left");
  for (const c of youtubeAsks.values()) if (left(c)) c.detached = true;
}

// A new worker knows no cast: the mark at rest, in the ink last told.
if (typeof matchMedia !== "function" && B.storage && B.storage.local) {
  Promise.resolve(B.storage.local.get("darkToolbar"))
    .then((v) => {
      if (toldDark || !v || typeof v.darkToolbar !== "boolean") return;
      keptDark = v.darkToolbar;
      darkToolbar = v.darkToolbar;
    })
    .catch(() => {})
    .then(showTray);
} else showTray();

function connect() {
  if (port) return port;
  port = B.runtime.connectNative(HOST);
  port.onMessage.addListener(onHostMessage);
  port.onDisconnect.addListener((p) => {
    // Chrome says why in runtime.lastError, Firefox in the port's own `error`.
    const err = (p && p.error) || B.runtime.lastError;
    const why = (err && err.message) || "the Luch host went away";
    port = null;
    for (const [, w] of waiting) w.reject(hostHint(why));
    waiting.clear();
    // The host is gone with whatever it passed on: nothing to fetch for it any more.
    for (const [, f] of fetches) f.stop();
    fetches.clear();
    // Without the host no cast's state comes any more: the toolbar's mark goes back to rest.
    for (const [receiver, c] of casts) if (c.youtube) detachCast(receiver, c);
    casts.clear();
  });
  return port;
}

/**
 * The browser's words for a host it could not start, as one plain sentence for the page; `problem` on the error
 * (LuchCore.hostProblem) lets the popup say more: what to install, with a link for this system.
 */
function hostHint(why) {
  const problem = LuchCore.hostProblem(why);
  if (!problem) return new Error(why);
  // Before the words are read (they are, before any message is answered) the popup still says it in its own.
  const e = new Error(W ? LuchCore.hostText(problem, W).line : why);
  e.problem = problem;
  e.why = why;
  return e;
}

/**
 * How long a cast may take: a host waits up to 30 s for a TV that opens its screen first (Windows' media_ready), and
 * a first cast to a TV not paired yet waits for the person to type its PIN (Windows: up to 150 s) or allow it.
 */
const CAST_WAIT_MS = 180000;
/** A move ends within luchd's 30 s from when the new TV took it, which a TV not paired yet takes up to 180 s for
 * (its PIN); the host waits 200 s. */
const MOVE_WAIT_MS = 210000;
/** How long a cast stopped by a move made elsewhere waits for the host's "moved" event before it ends. */
const MOVED_OFF_MS = 15000;

function ask(op, fields, ms = 15000) {
  return new Promise((resolve, reject) => {
    const id = nextId++;
    const t = setTimeout(() => {
      waiting.delete(id);
      reject(new Error("luchd did not answer"));
    }, ms);
    waiting.set(id, {
      resolve: (v) => (clearTimeout(t), resolve(v)),
      reject: (e) => (clearTimeout(t), reject(e)),
    });
    try {
      connect().postMessage(Object.assign({ id, op }, fields));
    } catch (e) {
      waiting.delete(id);
      clearTimeout(t);
      reject(hostHint(String(e.message || e)));
    }
  });
}

function onHostMessage(m) {
  if (m.t) return onFetchMessage(m);
  if (m.event === "state") return onState(m.receiver, m.state);
  if (m.event === "levels") return onLevels(m.tvs);
  if (m.event === "go") return void onGo(m.receiver, m.to);
  if (m.event === "moved") return void moved(m.from, m.to);
  const w = waiting.get(m.id);
  if (!w) return;
  waiting.delete(m.id);
  // The Mac's host itself says "Luch.app is not running"; other errors (a receiver gone) are the host's to tell.
  if ("error" in m) w.reject(/not running/i.test(m.error) ? hostHint(m.error) : new Error(m.error));
  else w.resolve(m.ok);
}

// ---- fetching for the host (via "browser") ----------------------------------------------------------------
//
// The host asks {t:"fetch", id, url, range?, method, referer?} for each request of the TV's; this answers
// {t:"head"}, {t:"body"}…, then {t:"end"} or {t:"fail"}, never more than the host's credit ahead of it ({t:"more"}),
// and stops at {t:"cancel"}. An open native port keeps Chrome's service worker alive meanwhile.

const fetches = new Map(); // the host's fetch id -> {stop(), more()}

function onFetchMessage(m) {
  if (m.t === "fetch") return void fetchForHost(m);
  const f = fetches.get(m.id);
  if (!f) return;
  if (m.t === "more") f.more();
  else if (m.t === "cancel") {
    fetches.delete(m.id);
    f.stop();
  }
}

function toHost(msg) {
  try {
    if (port) port.postMessage(msg);
  } catch (e) {
    // the host has gone; its fetches stop with it
  }
}

async function fetchForHost(m) {
  const ctl = new AbortController();
  let wake = null;
  let stopped = false;
  const credit = {
    left: 2 * LuchCore.WINDOW,
    wait: () => (stopped ? Promise.resolve(false) : new Promise((res) => (wake = res))),
  };
  const f = {
    stop() {
      stopped = true;
      ctl.abort();
      if (wake) wake(false);
    },
    more() {
      credit.left += LuchCore.WINDOW;
      if (wake) wake(true);
      wake = null;
    },
  };
  fetches.set(m.id, f);
  const say = (msg) => !stopped && toHost(Object.assign({ id: m.id }, msg));
  try {
    if (!/^https?:/i.test(m.url || "")) throw new Error("not a link");
    await useReferer(m.referer);
    const headers = m.range ? { Range: m.range } : {};
    const r = await fetch(m.url, { method: m.method === "HEAD" ? "HEAD" : "GET", headers, credentials: "include",
      cache: "no-store", signal: ctl.signal });
    say({ t: "head", status: r.status, url: r.url || m.url, headers: LuchCore.passedBack(r.headers) });
    if (r.body && m.method !== "HEAD") {
      const done = await LuchCore.pump(r.body.getReader(), (bytes) => say({ t: "body", data: LuchCore.toBase64(bytes) }), credit);
      if (!done) return;
    }
    say({ t: "end" });
  } catch (e) {
    say({ t: "fail", why: String((e && e.message) || e) });
  } finally {
    if (fetches.get(m.id) === f) fetches.delete(m.id);
  }
}

/**
 * The page's address as the Referer of what the extension fetches for the host, which a site may check: fetch()
 * cannot set it, a session rule can (Chrome 101+, Firefox 113+); without one the fetch goes with none.
 */
let referer = null;
async function useReferer(url) {
  const dnr = B.declarativeNetRequest;
  if (!url || url === referer || !/^https?:/.test(url) || !dnr || !dnr.updateSessionRules) return;
  try {
    await dnr.updateSessionRules({
      removeRuleIds: [1],
      addRules: [{
        id: 1,
        priority: 1,
        action: { type: "modifyHeaders", requestHeaders: [{ header: "Referer", operation: "set", value: url }] },
        condition: { initiatorDomains: [B.runtime.id], resourceTypes: ["xmlhttprequest", "other"] },
      }],
    });
    referer = url;
  } catch (e) {
    // an older browser: no Referer then
  }
}

/** To the frame that cast (every frame would show the same note otherwise). */
function toTab(tabId, msg, frameId) {
  if (tabId == null) return;
  B.tabs.sendMessage(tabId, msg, frameId == null ? {} : { frameId }).catch(() => {});
}

async function onState(receiver, state) {
  if (youtubeAsks.has(receiver)) return;
  const c = casts.get(receiver);
  if (!c) return;
  // The show moves to another TV: the old one's states are no longer the page's (its stop, once the new TV plays).
  if (c.moving && c.moving.from === receiver) {
    if (state.state === "stopped") casts.delete(receiver);
    return;
  }
  // A move made elsewhere (GNOME, luch-gui, luchctl) stopped it ("moved"): the show goes on on the new TV, which
  // the host's "moved" event names next. Kept for it a while; ended if it never comes.
  if (!c.moving && state.state === "stopped" && state.reason === "moved") {
    clearTimeout(c.movedOff);
    c.movedOff = setTimeout(() => {
      if (casts.get(receiver) !== c) return;
      casts.delete(receiver);
      toTab(c.tabId, { luch: "state", receiver, state, at: Date.now(), seq: c.seq }, c.frameId);
    }, MOVED_OFF_MS);
    return;
  }
  // The new TV's states while the move runs: the page still knows the cast by the old TV until it is told it moved.
  // No other way is tried meanwhile: the move is luchd's to end.
  if (c.moving && c.moving.to === receiver) {
    c.state = state;
    if (state.state !== "stopped") {
      toTab(c.tabId, { luch: "state", receiver: c.moving.from, state, at: Date.now(), seq: c.seq }, c.frameId);
    }
    return;
  }
  c.state = state;
  showTray();
  const next = !c.youtube && LuchCore.retryVia(c.tried, state);
  if (next) {
    // The TV could not fetch it (a VPN, a login): the browser passes it on instead, from the same moment, and if
    // even that fails, this computer's own network.
    try {
      await castVia(receiver, c, next);
    } catch (e) {
      toTab(c.tabId, { luch: "error", text: e.message }, c.frameId);
    }
    return;
  }
  const ours = !c.asking || LuchCore.inFlightState(state, c.request.currentTime);
  // A speed chosen on the TV's own remote is the site's too: only once this cast went (a state before it, or
  // while it is asked, may be the last media's).
  if (!c.youtube && ours && !c.asking && c.seq !== undefined && state.by === "receiver" && typeof state.rate === "number"
    && Math.round(state.rate * 1000) / 1000 !== c.rate) {
    c.rate = Math.round(state.rate * 1000) / 1000; // the receiver's float32 as the step it was
    c.request = Object.assign({}, c.request, { playbackRate: c.rate });
    rememberSiteRate(c.site, state.rate).catch(() => {});
  }
  toTab(c.tabId, { luch: "state", receiver, state, at: Date.now(), seq: ours ? c.seq : undefined }, c.frameId);
  if (state.state === "stopped") casts.delete(receiver);
}

/**
 * Casts `c.request` to `receiver` the way `via` says, and on along the ways LuchCore.retryVia gives while the receiver
 * refuses the link at once (a host it cannot resolve: `bad_link`). The person hears of each other way taken.
 */
/**
 * Each cast from a page (castFromTab, and its other ways), numbered as it goes to the host: a state is told to the
 * page with the number of the cast it is from, so a re-cast's page tells its own from the previous episode's late
 * ones (LuchCore.castAnswered). One that comes while the background still prepares the cast is the previous media's
 * (no number); one while the host has it is the new cast's only when LuchCore.inFlightState says it can be. A recast
 * of the same <video>'s new source (recast, sendEpisode) is no new cast to the page and is not numbered.
 */
let castSeq = 0;

async function castVia(receiver, c, via) {
  for (;;) {
    if (via !== c.via) {
      if (!c.tried.includes(via)) c.tried.push(via);
      toTab(c.tabId, { luch: "note", text: via }, c.frameId);
    }
    c.via = via;
    const cookie = via === "sender" || (c.request.trusted && via === "direct") ? await cookieFor(c.request.url) : "";
    const options = LuchCore.castOptions(Object.assign({}, c.request, { via, cookie }));
    if (c.sources.length > 1) options.sources = c.sources;
    if (c.nav) {
      options.nav = c.nav.nav;
      c.sentNav = JSON.stringify(c.nav.nav);
    }
    c.seq = ++castSeq;
    // Asks in flight (a retry another way may overlap the first).
    c.asking = (c.asking || 0) + 1;
    try {
      return await ask("cast", { receiver, items: [c.request.url], options }, CAST_WAIT_MS);
    } catch (e) {
      const next = LuchCore.retryVia(c.tried, LuchCore.refusal(e.message));
      if (!next) throw e;
      via = next;
    } finally {
      c.asking -= 1;
    }
  }
}

async function cookieFor(url) {
  try {
    const all = await B.cookies.getAll({ url });
    return all.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch (e) {
    return "";
  }
}

/** receiver id -> its volume and battery as the host last told them (PROTOCOL.md 4e). */
const levels = new Map();

/**
 * TVs' volume and battery as the host tells them ([{id, levels}]): its answer to "levels", then each change while
 * it asks the TVs again. The popup, when open, fills them in next to the TVs' names.
 */
function onLevels(tvs) {
  if (!Array.isArray(tvs)) return;
  for (const t of tvs) levels.set(t.id, t.levels);
  B.runtime.sendMessage({ luch: "levels", tvs }).catch(() => {}); // no popup open
}

/** receiver id -> its name, as the host last listed it: the page says which TV the cast moved to. */
const names = new Map();

async function receivers() {
  const list = await ask("receivers", {});
  for (const r of list) names.set(r.id, r.name);
  // Receivers that said they cannot play media (an older Luch) are left out; unknown ones stay. Levels heard since
  // the host listed them are newer than its list.
  const shown = list.filter((r) => !/^web/i.test(r.model || "") && r.media !== false);
  return LuchCore.withLevels(shown, [...levels].map(([id, l]) => ({ id, levels: l })));
}

async function chosenReceiver(list) {
  const { receiver } = await B.storage.local.get("receiver");
  if (list.some((r) => r.id === receiver)) return receiver;
  return list.length === 1 ? list[0].id : null;
}

// YouTube replaces the watch URL without replacing the document. The sender URL can
// still be the first video; use the content script's current location on the same origin.
function youtubeVideo(frameUrl, pageUrl) {
  if (!frameUrl || !pageUrl || frameUrl === pageUrl) return LuchCore.youtubeLink(frameUrl || pageUrl);
  try {
    if (new URL(pageUrl).origin === new URL(frameUrl).origin) return LuchCore.youtubeLink(pageUrl);
  } catch {
    // An invalid page address cannot override the browser's sender.
  }
  return LuchCore.youtubeLink(frameUrl);
}

/** Casts the video a tab's frame describes ({video, page}) to `receiver` (or the chosen one). */
async function castFromTab(tabId, frameId, frameUrl, req) {
  const list = await receivers();
  const receiver = req.receiver || (await chosenReceiver(list));
  if (!receiver) return { choose: list };
  // The next episode, after the TV asked for it: from its start, playing, wherever the page left it. A frame that
  // says so (`fresh`) is believed only while that TV waits; one that comes after another frame delivered is too late.
  const pending = takeover(tabId, frameId, frameUrl);
  const fresh = !!(pending && pending.receiver === receiver);
  if (req.fresh && !fresh) throw Object.assign(new Error("the episode is no longer awaited"), { stale: true });
  if (fresh) req.page = Object.assign({}, req.page, { currentTime: 0, paused: false });
  const yt = youtubeVideo(frameUrl, req.page?.pageUrl);
  if (yt) {
    const page = req.page || {};
    const options = { start: Math.floor(page.currentTime || 0), title: page.title || "", paused: !!page.paused };
    const c = { tabId, frameId, frameUrl, youtube: true, request: { url: yt }, seq: ++castSeq, state: null };
    youtubeAsks.set(receiver, c);
    let kind;
    try {
      kind = await ask("cast", { receiver, items: [yt], options }, CAST_WAIT_MS);
      // "media" means the host has installed the session for this video. Only now
      // is a receiver snapshot unambiguous, even if the old page already detached.
      if (kind === "media" && !c.detached && youtubeAsks.get(receiver) === c) {
        const state = await ask("state", { receiver }, 3000).catch(() => null);
        if (state?.state) c.state = state;
      }
      if (youtubeAsks.get(receiver) !== c) throw new Error("a newer cast was requested");
    } finally {
      if (youtubeAsks.get(receiver) === c) youtubeAsks.delete(receiver);
    }
    const name = (list.find((r) => r.id === receiver) || {}).name || "TV";
    const before = casts.get(receiver);
    const track = kind === "media" && !c.detached && c.state?.state !== "stopped";
    if (before && (!track || before.tabId !== tabId || before.frameId !== frameId)) {
      detachCast(receiver, before, "replaced");
    }
    if (fresh) navPending.delete(tabId);
    if (track) casts.set(receiver, c);
    await B.storage.local.set({ receiver });
    if (kind !== "media") return { receiver, name, app: "youtube" };
    if (casts.get(receiver) !== c) return { receiver, name, youtube: true, ended: true };
    return { receiver, name, youtube: true, url: yt, state: c.state, seq: c.seq };
  }
  const dash = LuchCore.playsDash(list.find((r) => r.id === receiver));
  // After a switch, what the page loaded since (the same frame may still list the episode before). A blob player
  // whose new playlist has not come yet waits for it: the old one would be the old episode again.
  let links = seen.get(tabId) || [];
  if (fresh) {
    const newer = links.filter((s) => s.at >= pending.at);
    const direct = /^https?:/.test((req.video && req.video.currentSrc) || "");
    if (!newer.length && !direct) throw Object.assign(new Error("the new episode's stream has not loaded yet"), { retry: true });
    if (newer.length) links = newer;
  }
  const src = LuchCore.pickSource(req.video, links, frameId, dash);
  if (!src) {
    const why = LuchCore.whyNoSource(req.video, (seen.get(tabId) || []).length, pieces.get(tabId) || 0);
    throw new Error(LuchCore.noSourceText(why, await wordsFor(req.page && req.page.lang)));
  }
  const { relay, relaySites = {}, trusted = [], rates = {} } =
    await B.storage.local.get(["relay", "relaySites", "trusted", "rates"]);
  const site = await siteOf(tabId, frameUrl);
  const via = LuchCore.chooseVia(src.url, relay, relaySites[site]);
  const trust = trusted.includes(receiver);
  // A page's player with one file per quality: its siblings go too, so the TV plays the best its screen shows.
  const sources = src.kind === "file" ? LuchCore.sourcesOf(src.url, src.mime, await probeVariants(src.url)) : [];
  const subs = [...new Set([...(req.page.subs || []), ...(subsSeen.get(tabId) || [])])];
  // The tab's title and icon go as the media's page (PROTOCOL.md 4b, "The page"); the media's own title is the
  // video's name where the page's MediaSession says it, else the tab's (a player's frame has a title of its own).
  const tab = await B.tabs.get(tabId).catch(() => null);
  const tabPage = LuchEpisodes.pageOf(tab && tab.title, tab && tab.favIconUrl);
  const named = LuchEpisodes.pageOf(req.page && req.page.mediaTitle); // by the text rule too
  const title = (named && named.title) || (tabPage && tabPage.title) || (req.page && req.page.title) || "";
  // The speed the person chose on this site before, unless the page plays at a speed of its own (kept once cast).
  const pageRate = req.page && req.page.playbackRate;
  const playbackRate = LuchCore.rateFor(rates, site, pageRate);
  // A private window's sites are not written down.
  const keepRates = !(tab && tab.incognito);
  const request = Object.assign({}, req.page, { url: src.url, mime: src.mime, trusted: trust, subs, title, tabPage,
    playbackRate });
  // Which episode it is and the ones beside it, when the page says (episodes.js, main.js); a page slow to say gets
  // it later.
  const nav = await Promise.race([probeNav(tabId, frameId), new Promise((r) => setTimeout(() => r(undefined), 1200))]);
  if (nav) request.title = LuchEpisodes.titleOf(nav.nav, request.title);
  const c = { tabId, frameId, frameUrl, via, request, sources, state: null, tried: [via], nav: nav || null,
    site: keepRates ? site : "", rate: playbackRate };
  const previous = casts.get(receiver);
  casts.set(receiver, c);
  try {
    await castVia(receiver, c, via);
  } catch (e) {
    if (casts.get(receiver) === c) {
      if (previous?.youtube) casts.set(receiver, previous);
      else casts.delete(receiver);
    }
    // An older Luch receiver plays HLS and files only; a DASH-only site (VK Video, ok.ru, Dzen) is said as such.
    if (src.kind === "dash" && dash !== true && /media_failed|no source/i.test(e.message)) {
      throw new Error((await wordsFor(req.page && req.page.lang)).dash_old_tv);
    }
    throw e;
  }
  if (previous?.youtube && (previous.tabId !== tabId || previous.frameId !== frameId)) {
    endCastInPage(receiver, previous, "replaced");
  }
  if (fresh) navPending.delete(tabId);
  if (pageRate !== 1) await rememberSiteRate(c.site, playbackRate);
  await B.storage.local.set({ receiver });
  if (nav === undefined) refreshNav(receiver);
  const name = (list.find((r) => r.id === receiver) || {}).name || "TV";
  return { receiver, name, via: c.via, kind: src.kind, url: src.url, seq: c.seq,
    qualities: sources.map((s) => ({ url: s.url, h: s.h })) };
}

/** The speed chosen on `site` (the tab's host), kept for its next cast (LuchCore.rememberRate). */
let ratesWritten = Promise.resolve(); // one read-modify-write at a time
function rememberSiteRate(site, rate) {
  ratesWritten = ratesWritten.then(async () => {
    if (!site) return;
    const { rates = {} } = await B.storage.local.get("rates");
    const next = LuchCore.rememberRate(rates, site, rate);
    if (next !== rates) await B.storage.local.set({ rates: next });
  }).catch(() => {});
  return ratesWritten;
}

/** The site a choice of the popup's is kept for: the tab's host (the top page's, for a player in an iframe). */
async function siteOf(tabId, frameUrl) {
  try {
    return new URL((await B.tabs.get(tabId)).url || frameUrl).hostname;
  } catch (e) {
    try {
      return new URL(frameUrl).hostname;
    } catch (e2) {
      return "";
    }
  }
}

/**
 * The same video again from where the TV is: another quality chosen in the panel (`url`, or null for the best),
 * or the page's player switched to another file.
 */
async function recast(receiver, url, start) {
  const c = casts.get(receiver);
  if (!c) throw new Error("nothing cast to that receiver");
  if (c.youtube) return {}; // never cast the page's CDN stream or an ad
  // The same <video> got the next episode the TV asked for: from its start, and its own episodes once the page says.
  const p = navPending.get(c.tabId);
  if (p && p.receiver === receiver && url) {
    if (hostOfUrl(url) !== hostOfUrl(c.request.url) && !(await episodeChanged(c))) {
      // Another host's stream while the page still names the old episode: an ad, or the episode from another CDN.
      // Held: sent if nothing better comes before the wait ends, never instead of the TV's nav_failed silence.
      p.candidate = url;
      return {};
    }
    await sendEpisode(receiver, c, url);
    return {};
  }
  const target = url || c.request.url;
  const request = Object.assign({}, c.request, { url: target, currentTime: start, paused: false });
  const cookie = c.via === "sender" || request.trusted ? await cookieFor(target) : "";
  const options = LuchCore.castOptions(Object.assign({}, request, { via: c.via, cookie }));
  if (!url && c.sources.length > 1) options.sources = c.sources;
  if (c.nav) options.nav = c.nav.nav;
  c.request = request;
  await ask("cast", { receiver, items: [target], options }, CAST_WAIT_MS);
  return {};
}

/** The episode the TV asked for, from the same <video>: from 0:00, its own nav once the page says. */
async function sendEpisode(receiver, c, url) {
  navPending.delete(c.tabId);
  c.nav = null;
  c.sentNav = "null"; // the TV got the episode without nav: whatever the page says next is news to it
  const request = Object.assign({}, c.request, { url, currentTime: 0, paused: false });
  const cookie = c.via === "sender" || request.trusted ? await cookieFor(url) : "";
  const options = LuchCore.castOptions(Object.assign({}, request, { via: c.via, cookie }));
  c.request = request;
  await ask("cast", { receiver, items: [url], options }, CAST_WAIT_MS);
  setTimeout(() => refreshNav(receiver), 1500);
}

/** Whether the page now names another episode than the one cast (it switched as asked). */
async function episodeChanged(c) {
  if (!c.nav) return false;
  const now = await probeNav(c.tabId, c.frameId, nearFrames(c));
  if (!now) return false;
  const was = c.nav.nav;
  return now.nav.episode !== was.episode || now.nav.season !== was.season;
}

function hostOfUrl(u) {
  try {
    return new URL(u).host;
  } catch (e) {
    return "";
  }
}

// ---- previous and next episode (luch-android PROTOCOL.md 4b, "Episodes"; episodes.js, main.js) ----------------------
//
// Each frame of the cast's tab says what its adapters find; the best goes with the cast as `nav` and again as it
// changes. The TV's "next" comes as {event:"go"}: the frame whose adapter found it switches the episode, and the
// first video the tab then plays (the same <video>, a new iframe, a new page) goes to the same TV from its start.

/**
 * tabId -> {receiver, to, at, host, top, frameId}: an episode asked for, its video awaited for NAV_GIVE_UP_MS (the
 * TV hears it failed then, before the host's own 30 s run out).
 */
const navPending = new Map();
const NAV_GIVE_UP_MS = 25000;

/**
 * main.js in a frame's page world: put there the first time (only session.js is there from the start), then asked.
 * What it answers is the page's to make up, as anything from that world: plain values, cleaned and ranked here.
 */
async function pageWorld(tabId, frameId, op, ...args) {
  const call = (o, a, b) => {
    const p = globalThis[Symbol.for("luch.page")];
    return p && typeof p[o] === "function" ? p[o](a, b) : "absent";
  };
  const run = async () => {
    const r = await B.scripting.executeScript({ target: { tabId, frameIds: [frameId] }, world: "MAIN", func: call, args: [op, ...args] });
    return r && r[0] ? r[0].result : null;
  };
  let out = await run();
  if (out === "absent") {
    await B.scripting.executeScript({ target: { tabId, frameIds: [frameId] }, world: "MAIN", files: ["main.js"] });
    out = await run();
  }
  return out === "absent" ? null : out;
}

/** What a frame finds: its content script's adapters (ours) and its page world's players (the page's). */
async function frameNav(tabId, frameId, frameUrl, castFrame) {
  const out = [];
  const own = await B.tabs.sendMessage(tabId, { luch: "navProbe" }, { frameId }).catch(() => null);
  // The rank is ours, by the adapter's id: what the frame says of it does not count.
  const a = own && typeof own.adapter === "string" && LuchEpisodes.adapter(own.adapter);
  if (a) out.push({ frameId, rank: a.rank, adapter: a.id, nav: LuchEpisodes.clean(own.nav) });
  let page = null;
  try {
    page = B.scripting ? await pageWorld(tabId, frameId, "read") : null;
  } catch (e) {
    page = null; // a frame the extension may not enter
  }
  // Only the players main.js has, under its own names, where each may be; a page that answers more is cut short.
  for (const f of Array.isArray(page) ? page.slice(0, LuchEpisodes.PAGE_RANK.size) : []) {
    const id = f && typeof f.id === "string" ? f.id : "";
    const rank = LuchEpisodes.pageRank(id, frameUrl, frameId === castFrame);
    if (rank === undefined) continue;
    out.push({ frameId, rank, adapter: `page:${id}`, page: true, nav: LuchEpisodes.clean(f.nav) });
  }
  return out;
}

/**
 * What the frames of a tab find: {nav, frameId, adapter} or null. `only`: the frame ids to ask (the rest of the tab's
 * frames, ads' among them, are not entered again every few seconds), or null for all.
 */
async function probeNav(tabId, castFrame, only = null) {
  let frames = [{ frameId: 0 }];
  try {
    frames = (await B.webNavigation.getAllFrames({ tabId })) || frames;
  } catch (e) {
    // only the top frame then
  }
  if (only) frames = frames.filter((f) => only.includes(f.frameId));
  else {
    sweptAt.set(tabId, Date.now());
    toSweep.delete(tabId);
  }
  const found = await Promise.all(frames.map((f) => Promise.race([
    frameNav(tabId, f.frameId, f.url, castFrame).catch(() => []),
    new Promise((r) => setTimeout(() => r([]), 3000)),
  ])));
  const best = LuchEpisodes.merge([].concat(...found), castFrame);
  if (!best) return null;
  // The TV's title wants the show: the tab's own title when the adapter did not say (Kodik's frame knows none).
  if (!best.nav.show) {
    try {
      const t = (await B.tabs.get(tabId)).title;
      if (t && best.frameId !== 0) best.nav.show = LuchEpisodes.clean({ show: t }).show;
    } catch (e) {
      // no title then
    }
  }
  return { nav: best.nav, frameId: best.frameId, adapter: best.adapter };
}

/** tabId -> when all its frames were last asked; tabs with a frame that navigated since. */
const sweptAt = new Map();
const toSweep = new Set();
const SWEEP_MS = 60000;
/** The frames worth asking again: where the nav was found, the top, the frame that cast; all now and then. */
function nearFrames(c) {
  if (toSweep.has(c.tabId) || Date.now() - (sweptAt.get(c.tabId) || 0) > SWEEP_MS) return null;
  return [0, c.frameId].concat(c.nav ? [c.nav.frameId] : []);
}

/** Sends the cast's episodes again when they changed (the list came late, another episode plays now). */
async function refreshNav(receiver) {
  const c = casts.get(receiver);
  if (!c || c.noNav || c.youtube) return;
  const nav = await probeNav(c.tabId, c.frameId, nearFrames(c));
  if (casts.get(receiver) !== c) return;
  c.nav = nav;
  const text = JSON.stringify(nav ? nav.nav : null);
  if (text === (c.sentNav || "null")) return;
  c.sentNav = text;
  try {
    await ask("nav", { receiver, nav: nav ? nav.nav : null });
  } catch (e) {
    if (/unknown op/.test(e.message)) c.noNav = true; // an older Luch app
  }
}
setInterval(() => {
  for (const receiver of casts.keys()) refreshNav(receiver);
}, 5000);

function navFailed(receiver, why) {
  for (const [tabId, p] of navPending) if (p.receiver === receiver) navPending.delete(tabId);
  ask("nav", { receiver, failed: why }).catch(() => {});
}

/** The TV asks for the previous or next episode. */
async function onGo(receiver, to) {
  const c = casts.get(receiver);
  // Not this browser's cast: another browser (the same host, another profile) may have it, and answers.
  if (!c || c.youtube) return;
  to = to === "prev" ? "prev" : "next";
  if (!c.nav || !c.nav.nav[to]) return navFailed(receiver, "no such episode on the page");
  const hostOf = (u) => {
    try {
      return new URL(u).host;
    } catch (e) {
      return "";
    }
  };
  let top = "";
  try {
    top = hostOf((await B.tabs.get(c.tabId)).url);
  } catch (e) {
    // a tab gone: nothing will come
  }
  const p = { receiver, to, at: Date.now(), host: hostOf(c.frameUrl), top, frameId: c.frameId };
  navPending.set(c.tabId, p);
  setTimeout(() => {
    if (navPending.get(c.tabId) !== p) return;
    // A stream from another host held meanwhile: the best there is, rather than nothing.
    if (p.candidate && casts.get(receiver) === c) {
      sendEpisode(receiver, c, p.candidate).catch((e) => navFailed(receiver, String(e.message || e)));
      return;
    }
    navFailed(receiver, "the page did not start the other episode");
  }, NAV_GIVE_UP_MS);
  // The frame that cast watches for its video's new source (a player that keeps its <video>).
  toTab(c.tabId, { luch: "switching", receiver, ms: NAV_GIVE_UP_MS }, c.frameId);
  let r = null;
  try {
    const { adapter, frameId } = c.nav;
    if (adapter.startsWith("page:")) r = await pageWorld(c.tabId, frameId, "go", adapter.slice(5), to);
    else r = await B.tabs.sendMessage(c.tabId, { luch: "go", to, adapter, receiver }, { frameId });
    // Only an answer that says it switched, and how: anything else (a throw, nothing, another word) failed.
    if (!r || r.ok !== true || !["src", "frame", "page"].includes(r.kind)) {
      r = { ok: false, error: (r && typeof r.error === "string" && r.error) || "the page could not switch the episode" };
    }
  } catch (e) {
    r = { ok: false, error: String(e.message || e) };
  }
  if (!r || !r.ok) {
    if (navPending.get(c.tabId) === p) navFailed(receiver, (r && r.error) || "the page could not switch the episode");
    return;
  }
  p.kind = r.kind;
}

/**
 * Whether a frame that comes up in a tab is where the episode asked for plays: the tab's new page on the same site,
 * or a frame of the same player's site (an ad's iframe meanwhile is not, nor a page of another site the person
 * opened). A cast from a frame without a host of its own (about:blank) lets only that frame and the same site's top.
 * Returns the pending switch or null.
 */
function takeover(tabId, frameId, frameUrl) {
  const p = navPending.get(tabId);
  if (!p) return null;
  if (Date.now() - p.at > NAV_GIVE_UP_MS) {
    navPending.delete(tabId);
    return null;
  }
  let host = "";
  try {
    host = new URL(frameUrl).host;
  } catch (e) {
    // none
  }
  if (frameId === 0) return host && host === p.top ? p : null;
  if (!p.host) return frameId === p.frameId ? p : null;
  return host === p.host ? p : null;
}

/**
 * The popup's "send this page's video": each frame says what its best video is, and only the frame with the one
 * the person most likely watches casts it (not every frame with an ad's player in it).
 */
async function castPage(tabId, receiver) {
  let frames = [{ frameId: 0 }];
  try {
    frames = (await B.webNavigation.getAllFrames({ tabId })) || frames;
  } catch (e) {
    // only the top frame then
  }
  const asked = await Promise.all(frames.map((f) =>
    B.tabs.sendMessage(tabId, { luch: "best" }, { frameId: f.frameId }).then((r) => r && Object.assign({ frameId: f.frameId }, r), () => null)));
  const found = asked.filter(Boolean);
  const i = LuchCore.chooseVideo(found);
  const frameId = i < 0 ? 0 : found[i].frameId;
  await B.tabs.sendMessage(tabId, { luch: "castBiggest", receiver }, { frameId }).catch(() => {});
  return { frameId };
}

/**
 * Moves what plays on `from` to the TV `to` (PROTOCOL.md 4p): luchd starts it there and stops the old TV once the new
 * one plays. What this browser cast follows it: the page hears the new TV's states, its episodes go there. A move that
 * did not happen leaves everything on the old TV and fails with the words luchd told the person.
 */
async function moveShow(from, to) {
  const c = casts.get(from);
  // Another cast of this browser on the new TV (another tab's): kept aside, back if the move does not happen.
  const there = casts.get(to);
  if (c) {
    c.moving = { from, to };
    casts.set(to, c);
  }
  try {
    const r = await ask("move", { receiver: from, to }, MOVE_WAIT_MS);
    moved(from, to, c);
    // What the other tab cast there is over: the TV plays the moved show now.
    if (there && there !== c && !(there.tabId === c.tabId && there.frameId === c.frameId)
      && !(there.state && there.state.state === "ended")) toTab(there.tabId, { luch: "state", receiver: to, state: { state: "stopped", reason: "moved" },
      at: Date.now() }, there.frameId);
    return { words: (r && r.words) || "" };
  } catch (e) {
    if (c) {
      delete c.moving;
      if (casts.get(to) === c) casts.delete(to);
    }
    if (there && there !== c) casts.set(to, there);
    throw e;
  }
}

/**
 * The show `from` played is on `to` now (this browser's move, or one made in GNOME, luch-gui or luchctl: the host's
 * {"event":"moved"}): its cast, its episodes and the chosen TV are `to`'s, and the page is told so. `c`: the cast that
 * was moved, when this browser's own move set it aside.
 */
function moved(from, to, c = casts.get(from)) {
  if (c) {
    clearTimeout(c.movedOff);
    delete c.moving;
    if (casts.get(from) === c) casts.delete(from);
    casts.set(to, c);
    toTab(c.tabId, { luch: "moved", from, to, name: names.get(to) || "" }, c.frameId);
  }
  for (const p of navPending.values()) if (p.receiver === from) p.receiver = to;
  B.storage.local.get("receiver").then(({ receiver }) => receiver === from && B.storage.local.set({ receiver: to }))
    .catch(() => {});
}

B.runtime.onMessage.addListener((msg, sender, reply) => {
  const tabId = sender.tab ? sender.tab.id : msg.tabId;
  const run = async () => {
    // Read once, before the first answer; then no wait at all (an op runs at once, as before the words were files).
    if (!W) await wordsReady;
    switch (msg.op) {
      case "words":
        // A page's words (content.js), in its language: it cannot read the extension's files itself.
        return { words: await wordsFor(msg.lang) };
      case "receivers":
        return Object.assign({ list: await receivers() }, await B.storage.local.get(["receiver", "trusted"]));
      case "levels":
        // What is known now; the host asks the TVs again and tells each answer as it comes (an older host: none).
        onLevels(await ask("levels", {}, 3000).catch(() => []));
        return {};
      case "choose":
        await B.storage.local.set({ receiver: msg.receiver });
        return {};
      case "trust": {
        const { trusted = [] } = await B.storage.local.get("trusted");
        const next = trusted.filter((id) => id !== msg.receiver);
        if (msg.on) next.push(msg.receiver);
        await B.storage.local.set({ trusted: next });
        return {};
      }
      case "cast":
        if (typeof msg.dark === "boolean") setDark(msg.dark); // the cast's own mark shows in that ink
        return castFromTab(tabId, sender.frameId, sender.url, msg);
      case "castPage":
        return castPage(msg.tabId, msg.receiver);
      case "recast":
        return recast(msg.receiver, msg.url || null, msg.start || 0);
      case "cmd": {
        await ask("cmd", { receiver: msg.receiver, cmd: msg.cmd });
        const c = casts.get(msg.receiver);
        if (c && msg.cmd && msg.cmd.do === "rate") {
          c.rate = msg.cmd.rate;
          c.request = Object.assign({}, c.request, { playbackRate: msg.cmd.rate }); // the next episode's too
          await rememberSiteRate(c.site, msg.cmd.rate);
        }
        return {};
      }
      case "state":
        return { state: await ask("state", { receiver: msg.receiver }) };
      case "move":
        return moveShow(msg.receiver, msg.to);
      case "stop":
        for (const [t, p] of navPending) if (p.receiver === msg.receiver) navPending.delete(t);
        const c = casts.get(msg.receiver);
        if (!c?.youtube) casts.delete(msg.receiver);
        await ask("stop", { receiver: msg.receiver });
        if (c?.youtube && casts.get(msg.receiver) === c) detachCast(msg.receiver, c);
        return {};
      case "active": {
        // The episode the TV asked for, in a new frame or page of the tab: it casts its video from the start.
        const p = takeover(tabId, sender.frameId, sender.url);
        if (p) return { receiver: p.receiver, takeover: true, wait: Math.max(0, NAV_GIVE_UP_MS - (Date.now() - p.at)) };
        // Otherwise only the frame that cast, reloaded: another page in the tab starts afresh.
        for (const [receiver, c] of casts) {
          if (c.tabId !== tabId) continue;
          if (c.youtube ? c.frameId !== sender.frameId || c.request.url !== youtubeVideo(sender.url, msg.pageUrl)
            : c.frameUrl !== sender.url) continue;
          c.frameId = sender.frameId; // a reloaded iframe has a new one
          return { receiver, state: c.state, seq: c.seq, ...(c.youtube ? { youtube: true, url: c.request.url } : {}) };
        }
        return {};
      }
      case "seen":
        return { seen: seen.get(tabId) || [] };
      case "scheme":
        // A page or the popup tells whether the browser is dark: the toolbar's mark is white there.
        setDark(!!msg.dark);
        return {};
      default:
        throw new Error("unknown op " + msg.op);
    }
  };
  run().then(
    (v) => reply(Object.assign({ ok: true }, v)),
    (e) => reply({ ok: false, error: String(e.message || e), problem: e.problem || null, why: e.why || null,
      stale: !!e.stale, retry: !!e.retry })
  );
  return true; // answered later
});
