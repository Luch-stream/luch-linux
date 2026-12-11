// SPDX-License-Identifier: GPL-3.0-or-later
// node --test browser-extension/test/*.test.js (a directory alone is taken for a module, and fails)
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const c = require("../core.js");

test("links are told apart by extension and Content-Type", () => {
  assert.equal(c.kindOf("https://cdn.example/v/master.m3u8?t=1"), "hls");
  assert.equal(c.kindOf("https://cdn.example/play", "application/vnd.apple.mpegurl"), "hls");
  assert.equal(c.kindOf("https://cdn.example/m.mpd"), "dash");
  assert.equal(c.kindOf("https://cdn.example/a/film.MP4"), "file");
  assert.equal(c.kindOf("https://cdn.example/stream", "video/webm"), "file");
  assert.equal(c.kindOf("https://cdn.example/app.js", "text/javascript"), null);
  assert.equal(c.kindOf("blob:https://site.example/4f0c"), null);
  assert.equal(c.kindOf("data:video/mp4;base64,AAAA"), null);
});

test("hosts the TV cannot reach by itself", () => {
  for (const h of ["localhost", "intranet", "wiki.corp", "nas.local", "printer.lan", "10.1.2.3", "172.16.0.9",
    "192.168.1.20", "100.64.3.1", "169.254.0.5", "127.0.0.1", "[::1]", "fd12::5", "fe80::1", "media.home.arpa"]) {
    assert.equal(c.isPrivateHost(h), true, h);
  }
  for (const h of ["www.youtube.com", "cdn.example", "93.184.216.34", "172.32.0.1", "100.128.0.1", "2001:db8::1"]) {
    assert.equal(c.isPrivateHost(h), false, h);
  }
});

test("through the browser when private, direct otherwise, or as the person chose", () => {
  assert.equal(c.chooseVia("https://video.corp/a.mp4"), "browser");
  assert.equal(c.chooseVia("http://192.168.1.5:8080/a.mp4"), "browser");
  assert.equal(c.chooseVia("https://cdn.example/a.mp4"), "direct");
  assert.equal(c.chooseVia("https://cdn.example/a.mp4", "auto"), "direct");
  assert.equal(c.chooseVia("https://cdn.example/a.mp4", "browser"), "browser");
  assert.equal(c.chooseVia("https://cdn.example/a.mp4", "always"), "sender");
  assert.equal(c.chooseVia("http://nas.local/a.mp4", "never"), "direct");
  // a choice for the site wins over the one for every site; "auto" or none leaves it to that
  assert.equal(c.chooseVia("https://cdn.example/a.mp4", "never", "browser"), "browser");
  assert.equal(c.chooseVia("https://cdn.example/a.mp4", "browser", "always"), "sender");
  assert.equal(c.chooseVia("https://cdn.example/a.mp4", "always", "auto"), "sender");
  assert.equal(c.chooseVia("https://cdn.example/a.mp4", "browser", undefined), "browser");
});

test("a video's own link wins over what the page fetched", () => {
  const v = { currentSrc: "https://cdn.example/a.webm", sources: [{ src: "https://cdn.example/a.webm", type: "video/webm" }] };
  assert.deepEqual(c.pickSource(v, [{ url: "https://cdn.example/x.m3u8", kind: "hls" }]),
    { url: "https://cdn.example/a.webm", kind: "file", mime: "video/webm" });
});

test("a blob: player falls back to the playlist the page loaded, master first", () => {
  const v = { currentSrc: "blob:https://site.example/123", src: "blob:https://site.example/123", sources: [] };
  const seen = [
    { url: "https://cdn.example/v/720p.m3u8", kind: "hls" },
    { url: "https://cdn.example/v/master.m3u8", kind: "hls" },
    { url: "https://cdn.example/v/seg1.ts", kind: "file" },
  ];
  assert.deepEqual(c.pickSource(v, seen), { url: "https://cdn.example/v/master.m3u8", kind: "hls", mime: c.MIME.hls });
  assert.equal(c.pickSource(v, [{ url: "https://cdn.example/d.mpd", kind: "dash" }]).kind, "dash");
  assert.equal(c.pickSource(v, []), null);
});

test("cookies stay on this computer unless it relays or the TV is trusted", () => {
  const base = { title: "Film", currentTime: 61.37, pageUrl: "https://site.example/watch/1", userAgent: "UA",
    cookie: "session=s3cret", playbackRate: 1.5 };
  const direct = c.castOptions({ ...base, via: "direct" });
  assert.equal(direct.headers.Cookie, undefined);
  assert.equal(direct.headers.Referer, "https://site.example/watch/1");
  assert.equal(direct.headers.Origin, "https://site.example");
  assert.equal(direct.start, 61.3);
  assert.equal(direct.rate, 1.5);
  const relayed = c.castOptions({ ...base, via: "sender" });
  assert.equal(relayed.headers.Cookie, "session=s3cret");
  const home = c.castOptions({ ...base, via: "direct", trusted: true });
  assert.equal(home.headers.Cookie, "session=s3cret");
});

test("a failed cast is retried through the browser, then this computer, each once", () => {
  assert.equal(c.retryVia(["direct"], { state: "error" }), "browser");
  assert.equal(c.retryVia(["direct"], { code: "bad_link" }), "browser");
  assert.equal(c.retryVia(["direct", "browser"], { state: "error" }), "sender");
  assert.equal(c.retryVia(["direct", "browser", "sender"], { state: "error" }), null);
  // chosen to go through this computer, it still tries the browser when that fails
  assert.equal(c.retryVia(["sender"], { state: "error" }), "browser");
  assert.equal(c.retryVia(["browser"], { state: "error", detail: "HTTP 502" }), "sender");
  assert.equal(c.retryVia(["direct"], { state: "playing" }), null);
  assert.equal(c.retryVia(["direct"], null), null);
});

test("a link the receiver refuses at once (no such host) goes the next way too", () => {
  assert.equal(c.retryVia(["direct"], c.refusal("bad_link: unknown host")), "browser");
  assert.equal(c.retryVia(["direct"], c.refusal("busy")), null);
  assert.equal(c.retryVia(["direct"], c.refusal("")), null);
});

test("through the browser the cookies stay in it, even for a trusted TV", () => {
  const o = c.castOptions({ title: "Film", pageUrl: "https://intranet.corp/v/1", cookie: "s=1", via: "browser", trusted: true });
  assert.equal(o.via, "browser");
  assert.equal(o.headers.Cookie, undefined);
  assert.equal(o.headers.Referer, "https://intranet.corp/v/1");
});

test("the answer's headers passed on, without a length the browser unpacked", () => {
  const h = new Map(Object.entries({ "content-type": "video/mp4", "content-length": "1000", "content-range": "bytes 0-999/5000",
    "accept-ranges": "bytes", "set-cookie": "s=1", "x-other": "y" }));
  assert.deepEqual(c.passedBack(h), { "content-type": "video/mp4", "content-length": "1000",
    "content-range": "bytes 0-999/5000", "accept-ranges": "bytes" });
  const packed = new Map(Object.entries({ "content-type": "application/vnd.apple.mpegurl", "content-length": "80",
    "content-encoding": "gzip" }));
  assert.deepEqual(c.passedBack(packed), { "content-type": "application/vnd.apple.mpegurl" });
  assert.equal(c.passedBack({ "content-length": "5", "content-encoding": "identity" })["content-length"], "5");
});

test("bytes as base64, as Buffer has them", () => {
  const b = new Uint8Array(100000).map((_, i) => (i * 7) & 255);
  assert.equal(c.toBase64(b), Buffer.from(b).toString("base64"));
  assert.equal(c.toBase64(new Uint8Array(0)), "");
});

/** A stream's reader handing out `pieces` (sizes), each after `gap` ms. */
function reader(pieces, gap = 0) {
  let i = 0, n = 0;
  return {
    read: () => new Promise((res) => setTimeout(() => {
      if (i >= pieces.length) return res({ done: true });
      const v = new Uint8Array(pieces[i++]).map(() => n++ & 255);
      res({ done: false, value: v });
    }, gap)),
  };
}

test("a body goes in pieces of 256 KB at most, all of it, in order", async () => {
  const sent = [];
  const credit = { left: Infinity, wait: async () => true };
  const done = await c.pump(reader([100000, 300000, 50000, 1]), (b) => sent.push(b), credit);
  assert.equal(done, true);
  assert.ok(sent.every((b) => b.length <= c.CHUNK && b.length > 0));
  const all = Buffer.concat(sent.map((b) => Buffer.from(b)));
  assert.equal(all.length, 450001);
  assert.ok(all.every((x, i) => x === (i & 255)));
});

test("a slow stream is passed on as it trickles, not held until 256 KB", async () => {
  const sent = [];
  const at = [];
  const t0 = Date.now();
  await c.pump(reader([1000, 1000, 1000], 150), (b) => (sent.push(b.length), at.push(Date.now() - t0)),
    { left: Infinity, wait: async () => true }, 50);
  assert.deepEqual(sent, [1000, 1000, 1000]);
  assert.ok(at[0] < 300, `the first came at ${at[0]} ms`);
});

test("no more than the host's credit is sent until it gives more; stopped, it ends", async () => {
  const sent = [];
  let more = null;
  const credit = { left: 300000, wait: () => new Promise((res) => (more = res)) };
  const run = c.pump(reader(Array(10).fill(100000)), (b) => sent.push(b.length), credit);
  await new Promise((r) => setTimeout(r, 50));
  assert.equal(sent.reduce((a, b) => a + b, 0), 300000, "it waits at the credit");
  credit.left += 400000;
  more(true);
  await new Promise((r) => setTimeout(r, 50));
  assert.equal(sent.reduce((a, b) => a + b, 0), 700000);
  more(false); // the host went, or cancelled
  assert.equal(await run, false);
});

test("clock and position between reports", () => {
  assert.equal(c.clock(75), "1:15");
  assert.equal(c.clock(3723), "1:02:03");
  const s = { state: "playing", pos: 10, rate: 2, dur: 12 };
  assert.equal(c.positionNow(s, 1000, 1500), 11);
  assert.equal(c.positionNow(s, 1000, 9000), 12);
  assert.equal(c.positionNow({ state: "paused", pos: 5 }, 0, 99999), 5);
});

test("the quality a link names, and its siblings", () => {
  assert.equal(c.qualityOf("https://cdn.example/v/720/1234.mp4"), 720);
  assert.equal(c.qualityOf("https://cdn.example/v/1234_480p.mp4"), 480);
  assert.equal(c.qualityOf("https://cdn.example/v/1234.mp4?q=1080&t=1"), 1080);
  assert.equal(c.qualityOf("https://cdn.example/v/episode-7201.mp4"), 0);
  assert.equal(c.qualityOf("https://cdn.example/v/1234.mp4"), 0);
  const v = c.variantLinks("https://cdn.example/v/360/1234.mp4?token=a");
  assert.ok(v.some((x) => x.url === "https://cdn.example/v/720/1234.mp4?token=a" && x.h === 720));
  assert.ok(v.some((x) => x.url === "https://cdn.example/v/1080/1234.mp4?token=a"));
  assert.ok(!v.some((x) => x.h === 360));
  const p = c.variantLinks("https://cdn.example/v/1234_360p.mp4");
  assert.ok(p.some((x) => x.url === "https://cdn.example/v/1234_720p.mp4"));
  assert.deepEqual(c.variantLinks("https://cdn.example/v/1234.mp4"), []);
});

test("sources go best first with their sizes", () => {
  const s = c.sourcesOf("https://cdn.example/360/a.mp4", "video/mp4",
    [{ url: "https://cdn.example/720/a.mp4", h: 720 }, { url: "https://cdn.example/480/a.mp4", h: 480 }]);
  assert.deepEqual(s.map((x) => x.h), [720, 480, 360]);
  assert.equal(s[0].w, 1280);
  assert.equal(s[0].mime, "video/mp4");
});

test("subtitle files are told apart", () => {
  assert.ok(c.isSubtitle("https://x.example/subs/ep1.ass"));
  assert.ok(c.isSubtitle("https://x.example/s?id=1", "text/vtt; charset=utf-8"));
  assert.ok(!c.isSubtitle("https://x.example/a.mp4"));
});

test("the browser's words for a Luch app that is missing, too old or not running", () => {
  // Chrome's and Firefox's own messages, and the Mac host's.
  assert.equal(c.hostProblem("Specified native messaging host not found."), "missing");
  assert.equal(c.hostProblem("No such native application dev.luch.host"), "missing");
  assert.equal(c.hostProblem("Access to the specified native messaging host is forbidden."), "old");
  assert.equal(c.hostProblem("Native host has exited."), "stopped");
  assert.equal(c.hostProblem("Luch.app is not running"), "stopped");
  assert.equal(c.hostProblem("bad_link"), null);
  assert.equal(c.hostProblem("receiver not found"), null);
  const ru = c.hostText("missing", "ru-RU");
  assert.match(ru.title, /Установите/);
  assert.match(c.hostText("old", "en-US").title, /Update/);
  assert.match(c.hostText("stopped").line, /^Open the Luch app: /);
  assert.deepEqual(c.downloadsFor("mac"), ["mac", "win", "linux"]);
  assert.deepEqual(c.downloadsFor("cros"), ["win", "mac", "linux"]);
  for (const os of c.downloadsFor("")) assert.match(c.DOWNLOADS[os], /^https:\/\/github\.com\/Luch-stream\//);
});

test("a TV's levels: the host's text, filled in as each answer comes", () => {
  assert.equal(c.levelsText({ text: "🔊 35% · 🔋 80%", volume: 35, muted: false, battery: 80, charging: false }), "🔊 35% · 🔋 80%");
  assert.equal(c.levelsText(undefined), "");
  assert.equal(c.levelsText({ text: 35 }), "");
  const list = [{ id: "a", name: "Living room TV" }, { id: "b", name: "Bedroom TV", levels: { text: "🔇 12%" } }];
  assert.equal(c.levelsText({}), "", "nothing known yet");
  // The host's "levels" answer and its events carry the TVs that changed, as [{id, levels}].
  const next = c.withLevels(list, [{ id: "a", levels: { text: "🔊 35%" } }, { id: "gone", levels: { text: "🔊 1%" } }]);
  assert.equal(c.levelsText(next[0].levels), "🔊 35%");
  assert.equal(c.levelsText(next[1].levels), "🔇 12%");
  assert.equal(c.levelsText(list[0].levels), "", "the list it was given stays as it was");
  assert.deepEqual(c.withLevels(list, []), list);
  assert.deepEqual(c.withLevels(list, undefined), list);
});

test("a TV that did not open its player is said in words, and its late start clears it", () => {
  const waiting = { t: "media_state", state: "waiting", reason: "screen_not_shown" };
  assert.equal(c.screenNote(waiting, 0, "ru-RU"),
    "ТВ не открыл плеер. Откройте Луч на ТВ: показ откроется сам (ждёт минуту). Чтобы открывалось без этого: на ТВ Луч → Настройки → «Открывать показ самому».");
  assert.equal(c.screenNote(waiting, 0, "en-US"),
    "The TV did not open the player. Open Luch on the TV and the show opens (it waits a minute). To have it open by itself: Luch's settings on the TV, \"Open shows by itself\".");
  assert.equal(c.screenNote({ state: "stopped", reason: "screen_not_shown" }, 30000, "ru"), "Никто не открыл показ на ТВ");
  assert.equal(c.screenNote({ state: "stopped", reason: "screen_not_shown" }, 30000, "en"), "Nobody opened the show on the TV");
  // The late media_ready brings the TV's own states: nothing to say any more.
  assert.equal(c.screenNote({ state: "loading" }, 12000, "ru"), null);
  assert.equal(c.screenNote({ state: "playing", pos: 1 }, 12000, "en"), null);
});

test("an older TV that says nothing for 10 s after the cast is asked to be opened", () => {
  assert.equal(c.screenNote(null, 9000, "ru"), null);
  assert.equal(c.screenNote(null, 10000, "ru"), "ТВ не открыл плеер: откройте Луч на ТВ");
  assert.equal(c.screenNote({}, 10000, "en"), "The TV did not open the player: open Luch on the TV");
  assert.equal(c.SCREEN_WAIT_MS, 10000);
});

test("a host that still fails the cast on screen_not_shown is said in words too, with no promise", () => {
  // That host has dropped the show: nothing opens by itself, the person sends it again.
  assert.equal(c.screenNote(null, 0, "en", "screen_not_shown"),
    "The TV did not open the player: open Luch on the TV and send the video again");
  assert.equal(c.screenNote(null, 0, "ru", "screen_not_shown"),
    "ТВ не открыл плеер: откройте Луч на ТВ и отправьте видео снова");
  assert.equal(c.screenNote(null, 0, "en", "media_failed: 404"), null);
});

test("a cast of the same video (the next episode in the same player) is a new cast: the 10 s check runs again", () => {
  const v = {};
  const cast = { video: v, state: { state: "playing" }, at: 1 };
  assert.equal(c.castAnswered(cast, v, 500, 2), "rearm");
  assert.equal(cast.state, null, "the last episode's state is not taken for the TV's answer");
  assert.equal(cast.at, 500);
  assert.equal(c.screenNote(cast.state, c.SCREEN_WAIT_MS, "en"), "The TV did not open the player: open Luch on the TV");
  assert.equal(c.castAnswered(cast, {}, 600, 550), "start", "another video starts its own cast");
  assert.equal(c.castAnswered(null, v, 600, 550), "start");
});

test("a state told under the re-cast's own seq, before its answer reached the page, is the new cast's and stays", () => {
  const v = {};
  // The host's word that the TV waits for its screen, a cast that starts paused (the TV says so only once), its
  // loading, even its periodic playing: all told under this cast's seq, so all this cast's.
  for (const state of [{ state: "waiting", reason: "screen_not_shown" }, { state: "paused", pos: 0 }, { state: "loading" },
    { state: "playing", pos: 1 }]) {
    const cast = { video: v, state, seq: 8, at: 900 };
    assert.equal(c.castAnswered(cast, v, 1000, 8), "rearm");
    assert.equal(cast.state, state, state.state);
    assert.equal(cast.at, 900);
    assert.equal(cast.seq, 8);
    if (!state.reason) assert.equal(c.screenNote(cast.state, c.SCREEN_WAIT_MS, "en"), null, "no false 'did not open the player'");
  }
});

test("the previous episode's late ended or paused, come between the re-cast and its answer, is not the new cast's", () => {
  const v = {};
  // Told under the previous cast's seq (or under none: while the host had the cast, before it answered): forgotten,
  // so the 10 s check for an older TV runs from the answer.
  for (const [state, seq] of [[{ state: "ended", pos: 1420 }, 7], [{ state: "paused", pos: 40 }, 7],
    [{ state: "ended" }, undefined], [{ state: "waiting", reason: "screen_not_shown" }, 7]]) {
    const cast = { video: v, state, seq, at: 950 };
    assert.equal(c.castAnswered(cast, v, 1000, 8), "rearm");
    assert.equal(cast.state, null, `${state.state} ${seq}`);
    assert.equal(cast.at, 1000);
    assert.equal(cast.seq, 8, "later states are compared with this cast's seq");
  }
  // A host that tells no seq at all: nothing before the answer is taken for this cast's.
  const none = { video: v, state: { state: "paused" }, at: 950 };
  assert.equal(c.castAnswered(none, v, 1000, undefined), "rearm");
  assert.equal(none.state, null);
});

test("a state come while the host has a re-cast is the new cast's only when it can be: its start, not the last's end", () => {
  // The new cast's: the host's waiting for the TV's screen, its loading, a start paused where it was asked to start.
  assert.equal(c.inFlightState({ state: "waiting", reason: "screen_not_shown" }, 0), true);
  assert.equal(c.inFlightState({ state: "loading" }, 0), true);
  assert.equal(c.inFlightState({ state: "paused", pos: 0.4 }, 0), true);
  assert.equal(c.inFlightState({ state: "paused", pos: 61 }, 60), true);
  // The last episode's: paused elsewhere, its end, its error, its periodic playing (the next comes within 5 s).
  assert.equal(c.inFlightState({ state: "paused", pos: 1420 }, 0), false);
  assert.equal(c.inFlightState({ state: "ended", pos: 1420 }, 0), false);
  assert.equal(c.inFlightState({ state: "error", detail: "x" }, 0), false);
  assert.equal(c.inFlightState({ state: "playing", pos: 3 }, 0), false);
  assert.equal(c.inFlightState(null, 0), false);
});

test("the toolbar mark: Luch's tray mark for what the casts are doing, black on a light toolbar, white on a dark", () => {
  assert.equal(c.trayIcon([], false).id, "tray-idle");
  assert.equal(c.trayIcon([{ state: "playing" }], false).id, "tray-showing");
  assert.equal(c.trayIcon([null], false).id, "tray-showing", "a cast whose TV has said nothing yet is shown");
  assert.equal(c.trayIcon([{ state: "paused" }], false).id, "tray-paused");
  assert.equal(c.trayIcon([{ state: "paused" }, { state: "playing" }], false).id, "tray-showing");
  assert.deepEqual(c.trayIcon([], false).path, { 16: "icons/tray-idle-template-16.png", 32: "icons/tray-idle-template-32.png" });
  assert.deepEqual(c.trayIcon([{ state: "playing" }], true).path, { 16: "icons/tray-showing-white-16.png", 32: "icons/tray-showing-white-32.png" });
});

test("the tray marks follow luch-parity's spec/icons.json, as every platform's", () => {
  const spec = require("./icons_cases.json");
  for (const k of spec.tray.filter((k) => !k.now.receiving && !k.now.busy && !k.now.attention)) {
    const casts = k.now.showing ? [{ state: k.now.paused ? "paused" : "playing" }] : [];
    assert.equal(c.trayIcon(casts, false).id, k.want, k.id);
  }
});

test("the speed chosen on a site is remembered for it, 1× forgets it", () => {
  let r = c.rememberRate({}, "kodik.example", 1.5);
  assert.deepEqual(r, { "kodik.example": 1.5 });
  r = c.rememberRate(r, "www.youtube.com", 2);
  assert.deepEqual(c.rememberRate(r, "kodik.example", 1), { "www.youtube.com": 2 });
  // nothing that is no speed, no site
  assert.equal(c.rememberRate(r, "kodik.example", "fast"), r);
  assert.equal(c.rememberRate(r, "kodik.example", 0), r);
  assert.equal(c.rememberRate(r, "kodik.example", 9), r);
  assert.equal(c.rememberRate(r, "", 1.5), r);
  assert.equal(c.rememberRate(undefined, "a.example", 1.25)["a.example"], 1.25);
  // a receiver's float32 back as the step it was
  assert.equal(c.rememberRate({}, "a.example", Math.fround(1.1))["a.example"], 1.1);
  // the newest first, at most 200 sites
  let many = {};
  for (let i = 0; i < 205; i++) many = c.rememberRate(many, `s${i}.example`, 1.5);
  assert.equal(Object.keys(many).length, 200);
  assert.equal(many["s0.example"], undefined);
  assert.equal(many["s204.example"], 1.5);
  // a site chosen again is the newest
  many = c.rememberRate(many, "s5.example", 2);
  assert.equal(Object.keys(many).pop(), "s5.example");
});

test("a cast plays at the page's own speed, else the site's remembered one", () => {
  const rates = { "kodik.example": 1.5 };
  assert.equal(c.rateFor(rates, "kodik.example", 1), 1.5);
  assert.equal(c.rateFor(rates, "kodik.example", undefined), 1.5);
  assert.equal(c.rateFor(rates, "kodik.example", 1.25), 1.25);
  assert.equal(c.rateFor(rates, "other.example", 1), 1);
  assert.equal(c.rateFor(undefined, "kodik.example", 1), 1);
  // a page's speed past what the TV plays is held to it, as the TV would
  assert.equal(c.rateFor(rates, "kodik.example", 8), 4);
  assert.equal(c.rateFor(rates, "kodik.example", 0.1), 0.25);
  assert.equal(c.rateFor(rates, "kodik.example", NaN), 1.5);
  assert.equal(c.castOptions({ title: "x", via: "direct", playbackRate: c.rateFor(rates, "kodik.example", 1) }).rate, 1.5);
});

test("the tab's title and icon go with a cast as page", () => {
  const page = { title: "Frieren — watch online", icon: "https://kodik.example/favicon.ico" };
  assert.deepEqual(c.castOptions({ title: "Frieren · S1 E5", via: "direct", tabPage: page }).page, page);
  assert.equal(c.castOptions({ title: "x", via: "direct" }).page, undefined);
});

test("a row's Move to: luchd's entries in its order and words, a greyed one not to be picked, nothing odd", () => {
  const move = [
    { id: "luch-2", label: "Bedroom TV", enabled: true },
    { id: "dlna:5", label: "Kitchen TV — cannot show this screen", enabled: false, reason: "cannot show this screen" },
    { id: "", label: "nameless", enabled: true },
    { id: "x", enabled: true },
    null,
  ];
  assert.deepEqual(c.moveTargets(move), [
    { id: "luch-2", label: "Bedroom TV", enabled: true },
    { id: "dlna:5", label: "Kitchen TV — cannot show this screen", enabled: false },
  ]);
  assert.deepEqual(c.moveTargets(undefined), []);
  assert.deepEqual(c.moveTargets("Bedroom TV"), []);
});

test("a greyed Move to entry says why in the popup's language; a reason it has no words for stays luchd's", () => {
  const move = [{ id: "dlna:5", label: "Kitchen TV — cannot show this screen", enabled: false, reason: "cannot show this screen" }];
  const ru = { "cannot show this screen": "не может показать этот экран" };
  assert.equal(c.moveTargets(move, ru)[0].label, "Kitchen TV — не может показать этот экран");
  assert.equal(c.moveTargets(move)[0].label, "Kitchen TV — cannot show this screen");
});

test("the words are in Russian, Ukrainian or English, by the browser's language", () => {
  assert.equal(c.langOf("uk-UA"), "uk");
  assert.equal(c.langOf("UK"), "uk");
  assert.equal(c.langOf("ru"), "ru");
  assert.equal(c.langOf("de-DE"), "en");
  assert.equal(c.langOf(undefined), "en");
  assert.match(c.hostText("missing", "uk-UA").title, /Встановіть/);
  assert.equal(c.screenNote(null, 10000, "uk"), "ТБ не відкрив плеєр: відкрийте Luch на ТБ");
  assert.match(c.noSourceText("pieces", "uk"), /частин/);
  // Every reason, trouble and screen note is there in each language.
  for (const lang of ["ru", "uk"]) {
    for (const why of ["not_started", "pieces", "hidden"]) assert.notEqual(c.noSourceText(why, lang), c.noSourceText(why, "en"), `${lang} ${why}`);
    for (const p of ["missing", "old", "stopped"]) assert.notEqual(c.hostText(p, lang).title, c.hostText(p, "en").title, `${lang} ${p}`);
    for (const os of ["win", "mac"]) assert.ok(c.hostText("missing", lang).download[os], `${lang} ${os}`);
  }
});

test("the popup's and the page's word tables have the same words in every language", () => {
  const fs = require("node:fs");
  const path = require("node:path");
  for (const file of ["popup.js", "content.js"]) {
    const src = fs.readFileSync(path.join(__dirname, "..", file), "utf8");
    const body = src.match(/const T = (\{\n[\s\S]*?\n *\})\[LuchCore\.langOf\(navigator\.language\)\];/);
    const t = new Function(`return ${body[1]};`)();
    assert.deepEqual(Object.keys(t).sort(), ["en", "ru", "uk"], file);
    for (const lang of ["ru", "uk"]) assert.deepEqual(Object.keys(t[lang]).sort(), Object.keys(t.en).sort(), `${file} ${lang}`);
  }
  // Every folder of _locales names the extension and says what it does.
  assert.deepEqual(fs.readdirSync(path.join(__dirname, "..", "_locales")).sort(), ["en", "ru", "uk"]);
});
