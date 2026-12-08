// SPDX-License-Identifier: GPL-3.0-or-later
// The extension's middle: watches which media links each tab loads, talks to luchd through the native host
// (`luchctl`, see luchctl/src/native.rs) and passes the TV's playback state to the tab that cast. For a cast "through
// the browser" it also fetches what the TV asks for, for the host to pass on (README, "The host's messages").
"use strict";
if (typeof importScripts === "function" && typeof LuchCore === "undefined") importScripts("core.js");
const B = typeof browser !== "undefined" ? browser : chrome;
const HOST = "dev.luch.host";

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
  const list = seen.get(tabId) || [];
  if (list.some((s) => s.url === url)) return;
  list.push({ url, kind, type: type || "", frameId });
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
    if (d.frameId === 0) {
      seen.delete(d.tabId);
      subsSeen.delete(d.tabId);
      pieces.delete(d.tabId);
    }
  });
B.tabs.onRemoved.addListener((tabId) => {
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
/** receiver id -> {tabId, via, last state, the cast request (for a relayed retry)} */
const casts = new Map();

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
  const e = new Error(LuchCore.hostText(problem, navigator.language).line);
  e.problem = problem;
  e.why = why;
  return e;
}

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
  const c = casts.get(receiver);
  if (!c) return;
  c.state = state;
  const next = LuchCore.retryVia(c.tried, state);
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
  toTab(c.tabId, { luch: "state", receiver, state, at: Date.now() }, c.frameId);
  if (state.state === "stopped") casts.delete(receiver);
}

/**
 * Casts `c.request` to `receiver` the way `via` says, and on along the ways LuchCore.retryVia gives while the receiver
 * refuses the link at once (a host it cannot resolve: `bad_link`). The person hears of each other way taken.
 */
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
    try {
      return await ask("cast", { receiver, items: [c.request.url], options });
    } catch (e) {
      const next = LuchCore.retryVia(c.tried, LuchCore.refusal(e.message));
      if (!next) throw e;
      via = next;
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

async function receivers() {
  const list = await ask("receivers", {});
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

/** Casts the video a tab's frame describes ({video, page}) to `receiver` (or the chosen one). */
async function castFromTab(tabId, frameId, frameUrl, req) {
  const list = await receivers();
  const receiver = req.receiver || (await chosenReceiver(list));
  if (!receiver) return { choose: list };
  const yt = LuchCore.youtubeLink(frameUrl || (req.page && req.page.pageUrl));
  if (yt) {
    // The TV's own YouTube app, from the same moment; the page's player stays as it is.
    const start = Math.floor((req.page && req.page.currentTime) || 0);
    await ask("cast", { receiver, items: [yt], options: { start, title: (req.page && req.page.title) || "" } });
    await B.storage.local.set({ receiver });
    const name = (list.find((r) => r.id === receiver) || {}).name || "TV";
    return { receiver, name, app: "youtube" };
  }
  const dash = LuchCore.playsDash(list.find((r) => r.id === receiver));
  const src = LuchCore.pickSource(req.video, seen.get(tabId), frameId, dash);
  if (!src) {
    const why = LuchCore.whyNoSource(req.video, (seen.get(tabId) || []).length, pieces.get(tabId) || 0);
    throw new Error(LuchCore.noSourceText(why, req.page && req.page.lang));
  }
  const { relay, relaySites = {}, trusted = [] } = await B.storage.local.get(["relay", "relaySites", "trusted"]);
  const via = LuchCore.chooseVia(src.url, relay, relaySites[await siteOf(tabId, frameUrl)]);
  const trust = trusted.includes(receiver);
  // A page's player with one file per quality: its siblings go too, so the TV plays the best its screen shows.
  const sources = src.kind === "file" ? LuchCore.sourcesOf(src.url, src.mime, await probeVariants(src.url)) : [];
  const subs = [...new Set([...(req.page.subs || []), ...(subsSeen.get(tabId) || [])])];
  const request = Object.assign({}, req.page, { url: src.url, mime: src.mime, trusted: trust, subs });
  const c = { tabId, frameId, frameUrl, via, request, sources, state: null, tried: [via] };
  casts.set(receiver, c);
  try {
    await castVia(receiver, c, via);
  } catch (e) {
    casts.delete(receiver);
    // An older Luch receiver plays HLS and files only; a DASH-only site (VK Video, ok.ru, Dzen) is said as such.
    if (src.kind === "dash" && dash !== true && /media_failed|no source/i.test(e.message)) {
      throw new Error(/^ru/i.test((req.page && req.page.lang) || "")
        ? "Сайт отдаёт видео в DASH, а Luch на этом ТВ его не играет: обновите его"
        : "This site streams in DASH, which Luch on this TV does not play: update it");
    }
    throw e;
  }
  await B.storage.local.set({ receiver });
  const name = (list.find((r) => r.id === receiver) || {}).name || "TV";
  return { receiver, name, via: c.via, kind: src.kind, url: src.url, qualities: sources.map((s) => ({ url: s.url, h: s.h })) };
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
  const target = url || c.request.url;
  const request = Object.assign({}, c.request, { url: target, currentTime: start, paused: false });
  const cookie = c.via === "sender" || request.trusted ? await cookieFor(target) : "";
  const options = LuchCore.castOptions(Object.assign({}, request, { via: c.via, cookie }));
  if (!url && c.sources.length > 1) options.sources = c.sources;
  c.request = request;
  await ask("cast", { receiver, items: [target], options });
  return {};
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

B.runtime.onMessage.addListener((msg, sender, reply) => {
  const tabId = sender.tab ? sender.tab.id : msg.tabId;
  const run = async () => {
    switch (msg.op) {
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
        return castFromTab(tabId, sender.frameId, sender.url, msg);
      case "castPage":
        return castPage(msg.tabId, msg.receiver);
      case "recast":
        return recast(msg.receiver, msg.url || null, msg.start || 0);
      case "cmd":
        await ask("cmd", { receiver: msg.receiver, cmd: msg.cmd });
        return {};
      case "state":
        return { state: await ask("state", { receiver: msg.receiver }) };
      case "stop":
        casts.delete(msg.receiver);
        await ask("stop", { receiver: msg.receiver });
        return {};
      case "active": {
        // Only the frame that cast, reloaded: another page in the tab (the next episode) starts afresh.
        for (const [receiver, c] of casts) {
          if (c.tabId !== tabId || c.frameUrl !== sender.url) continue;
          c.frameId = sender.frameId; // a reloaded iframe has a new one
          return { receiver, state: c.state };
        }
        return {};
      }
      case "seen":
        return { seen: seen.get(tabId) || [] };
      default:
        throw new Error("unknown op " + msg.op);
    }
  };
  run().then(
    (v) => reply(Object.assign({ ok: true }, v)),
    (e) => reply({ ok: false, error: String(e.message || e), problem: e.problem || null, why: e.why || null })
  );
  return true; // answered later
});
