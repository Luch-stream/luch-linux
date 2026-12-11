// SPDX-License-Identifier: GPL-3.0-or-later
// Previous and next episode: each player's and site's adapter on saved pages (test/fixtures/episodes, shaped after the
// live sites, ids and links made up), the MAIN-world players on stand-ins for their APIs, and how the frames' findings
// are merged. PROTOCOL.md (luch-android) 4b, "Episodes".
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const E = require("../episodes.js");
const M = require("../main.js");
const S = require("../session.js");
const { parseHTML } = require("./minidom.js");

const FIX = path.join(__dirname, "fixtures", "episodes");
const read = (f) => fs.readFileSync(path.join(FIX, f), "utf8");

/** The page `file` at `url` as an adapter sees it; what it posts, opens and fetches is recorded. */
function page(file, url, answers = {}) {
  const doc = parseHTML(read(file), url);
  const did = { posted: [], opened: [], fetched: [] };
  const ctx = {
    doc,
    url,
    top: true,
    win: { postMessage: (m, o) => did.posted.push({ m, o }), location: { assign: (u) => did.opened.push(u) } },
    fetch: async (u) => {
      did.fetched.push(u);
      if (!(u in answers)) return { ok: false, status: 404, json: async () => ({}) };
      return { ok: true, status: 200, json: async () => answers[u] };
    },
  };
  return { ctx, doc, did };
}

const ep = (season, episode, title) => {
  const o = {};
  if (season != null) o.season = season;
  if (episode != null) o.episode = episode;
  if (title) o.title = title;
  return o;
};

// ---- Kodik (in its own iframe) -----------------------------------------------------------------------------------

const KODIK = "https://kodik.example/serial/1001/abc/720p?translations=false";

test("Kodik: the last episode of a season has the next season's first as next", async () => {
  const { ctx } = page("kodik-s1-last.html", KODIK);
  const a = E.adapter("kodik");
  assert.equal(a.detect(ctx), true);
  const nav = await a.read(ctx);
  assert.equal(nav.by, "kodik");
  assert.equal(nav.season, 1);
  assert.equal(nav.episode, 3);
  assert.deepEqual(nav.prev, ep(1, 2, "2 серия"));
  assert.deepEqual(nav.next, ep(2, 1, "1 серия"));
});

test("Kodik: the last episode of the last season has no next", async () => {
  const { ctx } = page("kodik-last.html", KODIK);
  const nav = await E.adapter("kodik").read(ctx);
  assert.equal(nav.next, null);
  assert.deepEqual(nav.prev, ep(3, 1, "1 серия"));
});

test("Kodik: next is the player's own change_episode, its numbers as numbers", async () => {
  const { ctx, did } = page("kodik-s2-middle.html", KODIK);
  const a = E.adapter("kodik");
  const kind = await a.go(ctx, "next");
  assert.ok(["frame", "src"].includes(kind));
  assert.equal(did.posted.length, 1);
  const { m } = did.posted[0];
  assert.equal(m.key, "kodik_player_api");
  assert.equal(m.value.method, "change_episode");
  assert.equal(m.value.episode, 3);
  assert.equal(typeof m.value.episode, "number");
  assert.equal(m.value.season, 2);
  await a.go(ctx, "prev");
  assert.equal(did.posted[1].m.value.episode, 1);
});

test("Kodik: a single-episode iframe (only_episode=true, YummyAnime's) is left to the site", () => {
  const { ctx } = page("kodik-s2-middle.html", "https://kodik.example/seria/1005/h5/720p?only_episode=true&season=1&episode=5");
  assert.equal(E.adapter("kodik").detect(ctx), false);
  // Not on other hosts either.
  assert.equal(E.adapter("kodik").detect(page("kodik-s2-middle.html", "https://video.example/serial/1").ctx), false);
});

// ---- YummyAnime (the site, top frame) ------------------------------------------------------------------------------

const YUMMY = "https://ru.yummyani.me/catalog/item/frieren";
const API = "https://api.yani.tv";
const videos = JSON.parse(read("yummy-videos.json"));
const yummyApi = { [`${API}/anime/frieren`]: { response: { anime_id: 111 } }, [`${API}/anime/111/videos`]: videos };

test("YummyAnime from the page: the episodes beside the selected one", async () => {
  const { ctx } = page("yummy-ep5.html", YUMMY); // no API answers: the page alone
  const a = E.adapter("yummyanime");
  assert.equal(a.detect(ctx), true);
  const nav = await a.read(ctx);
  assert.equal(nav.by, "yummyanime");
  assert.equal(nav.episode, 5);
  assert.equal(nav.show, "Провожающая в последний путь Фрирен");
  assert.equal(nav.prev.episode, 4);
  assert.equal(nav.next.episode, 6);
  const last = await a.read(page("yummy-last.html", YUMMY).ctx);
  assert.equal(last.episode, 7);
  assert.equal(last.next, null);
  assert.equal(last.prev.episode, 6);
});

test("YummyAnime through its API: neighbours of the same dubbing and player only", async () => {
  const { ctx } = page("yummy-ep5.html", YUMMY, yummyApi);
  const nav = await E.adapter("yummyanime").read(ctx);
  assert.equal(nav.episode, 5);
  assert.deepEqual([nav.prev.episode, nav.next.episode], [4, 6]);
  assert.equal(nav.outro_at, 1310);
  // The other dubbing has no episode 6: its 5 is followed by its 7, never by AniLibria's 6.
  const sb = page("yummy-ep5.html", YUMMY, yummyApi);
  sb.doc.querySelector("iframe").setAttribute("src", "https://kodik.example/seria/1005/h5/720p?t=sb&only_episode=true&season=1&episode=5");
  const other = await E.adapter("yummyanime").read(sb.ctx);
  assert.equal(other.next.episode, 7);
  assert.equal(other.prev.episode, 4);
  // The first episode has no previous.
  const first = page("yummy-ep5.html", YUMMY, yummyApi);
  first.doc.querySelector("iframe").setAttribute("src", "https://kodik.example/seria/1001/h1/720p?only_episode=true&season=1&episode=1");
  const n1 = await E.adapter("yummyanime").read(first.ctx);
  assert.equal(n1.prev, null);
  assert.equal(n1.next.episode, 2);
});

test("YummyAnime: next clicks the site's own episode button (Kodik is not asked)", async () => {
  const { ctx, doc, did } = page("yummy-ep5.html", YUMMY);
  const kind = await E.adapter("yummyanime").go(ctx, "next");
  assert.equal(kind, "frame");
  const six = Array.from(doc.querySelectorAll('[role="button"]')).find((b) => /^6/.test(b.textContent.trim()));
  assert.equal(six.clicked, 1);
  assert.equal(did.posted.length, 0);
  // With the API's list the button of the next episode of that dubbing is clicked (7 after 5 in the gap).
  const sb = page("yummy-ep5.html", YUMMY, yummyApi);
  sb.doc.querySelector("iframe").setAttribute("src", "https://kodik.example/seria/1005/h5/720p?t=sb&only_episode=true&season=1&episode=5");
  await E.adapter("yummyanime").go(sb.ctx, "next");
  const seven = Array.from(sb.doc.querySelectorAll('[role="button"]')).find((b) => /^7/.test(b.textContent.trim()));
  assert.equal(seven.clicked, 1);
});

// ---- Jut.su, AniLiberty, HDRezka, Animevost -----------------------------------------------------------------------

test("Jut.su: season and episode from the page, the links beside it, where the credits begin", async () => {
  const url = "https://jut.su/naruuto/season-2/episode-5.html";
  const { ctx, did } = page("jutsu-ep.html", url);
  const a = E.adapter("jutsu");
  assert.equal(a.detect(ctx), true);
  const nav = await a.read(ctx);
  assert.deepEqual([nav.season, nav.episode, nav.outro_at], [2, 5, 1290]);
  assert.deepEqual([nav.prev.season, nav.prev.episode, nav.next.season, nav.next.episode], [2, 4, 2, 6]);
  assert.equal(nav.show, "Наруто");
  assert.equal(await a.go(ctx, "next"), "page");
  assert.deepEqual(did.opened, ["https://jut.su/naruuto/season-2/episode-6.html"]);
  const end = await a.read(page("jutsu-season-end.html", url).ctx);
  assert.deepEqual([end.next.season, end.next.episode], [3, 1]);
  const last = await a.read(page("jutsu-last.html", url).ctx);
  assert.equal(last.next, null);
});

test("AniLiberty: the release's episodes by ordinal, from its public API", async () => {
  const url = "https://aniliberty.top/anime/video/episode/uuid-2";
  const api = { "https://aniliberty.top/api/v1/anime/releases/episodes/uuid-2": JSON.parse(read("aniliberty-episode.json")) };
  const { ctx, did } = page("relnext.html", url, api);
  const a = E.adapter("aniliberty");
  assert.equal(a.detect(ctx), true);
  const nav = await a.read(ctx);
  assert.equal(nav.show, "Фрирен");
  assert.equal(nav.episode, 2);
  assert.deepEqual(nav.prev, ep(null, 1, "Начало"));
  assert.deepEqual(nav.next, ep(null, 3, "Серия про 3"));
  assert.equal(nav.outro_at, 1302);
  assert.equal(await a.go(ctx, "next"), "page");
  assert.deepEqual(did.opened, ["https://aniliberty.top/anime/video/episode/uuid-3"]);
});

test("HDRezka: the episode list, across seasons, by clicks", async () => {
  const { ctx, doc } = page("hdrezka.html", "https://rezka.example/series/thriller/1-dark.html#t:56-s:2-e:1");
  const a = E.adapter("hdrezka");
  assert.equal(a.detect(ctx), true);
  const nav = await a.read(ctx);
  assert.equal(nav.show, "Тьма");
  assert.deepEqual([nav.season, nav.episode], [2, 1]);
  assert.deepEqual(nav.prev, ep(1, 2, "Серия 2"));
  assert.deepEqual(nav.next, ep(2, 2, "Серия 2"));
  assert.equal(await a.go(ctx, "prev"), "src");
  assert.equal(doc.querySelector('.b-simple_season__item[data-tab_id="1"]').clicked, 1);
  assert.equal(doc.querySelector('#simple-episodes-list-1 [data-episode_id="2"]').clicked, 1);
});

test("Animevost: the active episode and its neighbours, a special without a number too", async () => {
  const { ctx, doc } = page("animevost.html", "https://animevost.example/tip/tv/5-one-piece.html");
  const a = E.adapter("animevost");
  assert.equal(a.detect(ctx), true);
  const nav = await a.read(ctx);
  assert.deepEqual([nav.episode, nav.prev.episode, nav.next.episode], [2, 1, 3]);
  await a.go(ctx, "next");
  assert.equal(doc.querySelector("#p3").clicked, 1);
  doc.querySelector("#p2").setAttribute("class", "epizode");
  doc.querySelector("#p3").setAttribute("class", "epizode active");
  const at3 = await a.read(ctx);
  assert.deepEqual(at3.next, ep(null, null, "ОВА"));
});

// ---- the fallbacks: structured data, rel=next, words ----------------------------------------------------------------

test("JSON-LD TVEpisode and 'Следующая серия' links of the same site, one episode away", async () => {
  const { ctx, did } = page("jsonld-episode.html", "https://site.example/serial/s1/e5");
  const a = E.adapter("heuristics");
  const nav = await a.read(ctx);
  assert.deepEqual([nav.show, nav.season, nav.episode, nav.title], ["Сериал", 1, 5, "Возвращение"]);
  assert.equal(nav.next.episode, 6);
  assert.equal(nav.prev.episode, 4);
  assert.equal(await a.go(ctx, "next"), "page");
  assert.deepEqual(did.opened, ["https://site.example/serial/s1/e6"]);
});

test("a link that only says 'next' is not trusted unless it is one episode on (or another site's)", async () => {
  const nav = await E.adapter("heuristics").read(page("jsonld-wrong-number.html", "https://site.example/serial/s1/e5").ctx);
  assert.equal(nav, null);
  assert.equal(E.nextWords("Следующая статья"), false);
  assert.equal(E.nextWords("Следующая серия"), true);
  assert.equal(E.nextWords("Next episode ›"), true);
  assert.equal(E.prevWords("Предыдущая серия"), true);
  assert.equal(E.nextWords("Наступна серія"), true);
  assert.equal(E.nextWords("Дивитися наступну серію"), true);
  assert.equal(E.nextWords("Далі"), true);
  assert.equal(E.prevWords("Попередню серію"), true);
  assert.equal(E.nextWords("Наступна стаття"), false);
});

test("rel=next and rel=prev with the episode number in the title", async () => {
  const nav = await E.adapter("heuristics").read(page("relnext.html", "https://tv.example/show/episode-7").ctx);
  assert.equal(nav.episode, 7);
  assert.equal(nav.next.episode, 8);
  assert.equal(nav.prev.episode, 6);
});

// ---- the frames together ----------------------------------------------------------------------------------------

test("the site wins over the player in its iframe, the player over MediaSession and words", () => {
  const site = { frameId: 0, rank: E.RANK.site, nav: { by: "yummyanime", episode: 5, next: { episode: 6 } } };
  const player = { frameId: 4, rank: E.RANK.player, nav: { by: "kodik", episode: 5, next: { episode: 6 } } };
  const ms = { frameId: 4, rank: E.RANK.mediasession, nav: { by: "mediasession", next: {} } };
  const words = { frameId: 0, rank: E.RANK.heuristic, nav: { by: "heuristics", next: { episode: 9 } } };
  assert.equal(E.merge([player, site, ms, words], 4).nav.by, "yummyanime");
  assert.equal(E.merge([ms, words, player], 4).frameId, 4);
  assert.equal(E.merge([ms, words], 4).nav.by, "mediasession");
  // Equal rank: the frame that cast first.
  const other = { frameId: 9, rank: E.RANK.player, nav: { by: "jwplayer", next: { episode: 2 } } };
  assert.equal(E.merge([other, player], 4).nav.by, "kodik");
  // Nothing that offers anything: no nav.
  assert.equal(E.merge([{ frameId: 0, rank: 1, nav: { by: "x", next: null, prev: null } }], 0), null);
  assert.equal(E.merge([], 0), null);
});

test("what goes to the TV is clean: numbers as numbers, short strings, no other fields", () => {
  const n = E.clean({ by: "Kodik!", show: "x".repeat(500), season: "2", episode: 5, url: "https://x", next: { episode: "6", title: 7, extra: 1 },
    prev: null, outro_at: -5 });
  // The shared rule (PROTOCOL.md 4b): a "by" that is not one plain word, numbers given as strings: left out.
  assert.deepEqual(Object.keys(n).sort(), ["episode", "next", "prev", "show"]);
  assert.equal(n.show.length, 200);
  assert.deepEqual(n.next, {});
  assert.equal(E.clean({ by: "Kodik" }).by, "kodik");
  assert.equal(E.titleOf({ show: "Фрирен", season: 1, episode: 5, title: "Серия 5" }, "kodik player"), "Фрирен · S1 E5 · Серия 5");
  assert.equal(E.titleOf(null, "Page"), "Page");
});


/** A page's window for main.js: the globals given, a document with listeners and videos, a MediaSession. */
function stubWindow(g) {
  const listeners = {};
  class MediaSession {
    setActionHandler() {}
  }
  const document = {
    getElementById: (id) => (g.byId || {})[id] || null,
    querySelectorAll: (s) => (s === "video" ? g.videos || [] : []),
    addEventListener: (t, f) => (listeners[t] = listeners[t] || []).push(f),
    dispatchEvent: (e) => (listeners[e.type] || []).forEach((f) => f(e)),
  };
  class CustomEvent {
    constructor(type, o) {
      this.type = type;
      this.detail = o && o.detail;
    }
  }
  const win = Object.assign({ document, MediaSession, CustomEvent, location: { hostname: "video.example" } }, g);
  win.navigator = { mediaSession: new MediaSession() };
  return win;
}

// ---- MAIN world: players with a JS API ---------------------------------------------------------------------------

const leaf = (title, id) => ({ title, file: `https://cdn.example/${id}.m3u8`, id });

test("Playerjs: neighbours from its playlist tree, never into another dubbing", () => {
  const tree = [
    { title: "AniLibria", folder: [
      { title: "Сезон 1", folder: [leaf("Серия 1", "a11"), leaf("Серия 2", "a12")] },
      { title: "Сезон 2", folder: [leaf("Серия 1", "a21")] },
    ] },
    { title: "AniDub", folder: [{ title: "Сезон 1", folder: [leaf("Серия 1", "b11"), leaf("Серия 2", "b12")] }] },
  ];
  const at12 = M.playerjsNav(tree, "a12");
  assert.deepEqual([at12.season, at12.episode], [1, 2]);
  assert.deepEqual(at12.next, { season: 2, episode: 1, title: "Серия 1", id: "a21" });
  assert.equal(at12.prev.id, "a11");
  const last = M.playerjsNav(tree, "a21");
  assert.equal(last.next, null, "AniDub's first episode is not AniLibria's next");
  assert.equal(M.playerjsNav(tree, "b11").prev, null);
  // Folders the other way round: season, then dubbing.
  const flipped = [
    { title: "1 сезон", folder: [{ title: "AniLibria", folder: [leaf("1 серия", "x1"), leaf("2 серия", "x2")] },
      { title: "AniDub", folder: [leaf("1 серия", "y1"), leaf("2 серия", "y2")] }] },
    { title: "2 сезон", folder: [{ title: "AniLibria", folder: [leaf("1 серия", "x3")] }, { title: "AniDub", folder: [leaf("1 серия", "y3")] }] },
  ];
  assert.equal(M.playerjsNav(flipped, "x2").next.id, "x3");
  assert.equal(M.playerjsNav(flipped, "y2").next.id, "y3");
  assert.equal(M.playerjsNav(flipped, "y1").prev, null);
  // A plain list (a film's parts): just the next one.
  assert.equal(M.playerjsNav([leaf("Часть 1", "p1"), leaf("Часть 2", "p2")], "p1").next.id, "p2");
});

test("Playerjs on the page: found in pljssglobal, its tree read, next found by id", async () => {
  const tree = [{ title: "Сезон 1", folder: [leaf("Серия 1", "e1"), leaf("Серия 2", "e2")] }];
  const calls = [];
  const p = { o: { file: tree }, api: (c, v) => (calls.push([c, v]), c === "playlist_id" ? "e1" : c === "find" ? true : undefined) };
  const win = stubWindow({ pljssglobal: [p] });
  const found = await M.readAll(win);
  const pj = found.find((f) => f.id === "playerjs");
  assert.equal(pj.nav.next.episode, 2);
  assert.equal(await M.go(win, "playerjs", "next"), "src");
  assert.deepEqual(calls.find((c) => c[0] === "find"), ["find", "e2"]);
});

test("Collaps (VenomPlayer): the playlist's seasons, changeEpisode with the episode object", async () => {
  const seasons = [{ season: 1, episodes: [{ episode: "1", id: 11 }, { episode: "2", id: 12, title: "Вторая" }] },
    { season: 2, episodes: [{ episode: "1", id: 21 }] }];
  const nav = M.collapsNav({ seasons, current: { id: 12, season: 1, episode: "2" } });
  assert.deepEqual([nav.season, nav.episode, nav.title], [1, 2, "Вторая"]);
  assert.deepEqual([nav.next.season, nav.next.episode], [2, 1]);
  assert.equal(M.collapsNav({ seasons, current: { id: 21, season: 2, episode: "1" } }).next, null);
  let changed = null;
  const app = { config: { playlist: { seasons, current: { id: 11, season: 1, episode: "1" } } }, changeEpisode: (e) => (changed = e) };
  const win = stubWindow({ app });
  assert.equal((await M.readAll(win)).find((f) => f.id === "collaps").nav.next.episode, 2);
  assert.equal(await M.go(win, "collaps", "next"), "src");
  assert.equal(changed, seasons[0].episodes[1]);
});

test("JW Player's playlist: index, titles, playlistNext", async () => {
  let did = "";
  const inst = { getPlaylist: () => [{ title: "Pilot" }, { title: "Two" }, { title: "Three" }], getPlaylistIndex: () => 1,
    playlistNext: () => (did = "next"), playlistPrev: () => (did = "prev") };
  const win = stubWindow({ jwplayer: () => inst });
  const nav = (await M.readAll(win)).find((f) => f.id === "jwplayer").nav;
  assert.deepEqual([nav.episode, nav.title, nav.prev.title, nav.next.title], [2, "Two", "Pilot", "Three"]);
  await M.go(win, "jwplayer", "prev");
  assert.equal(did, "prev");
  // A single video is no series.
  const one = stubWindow({ jwplayer: () => Object.assign({}, inst, { getPlaylist: () => [{ title: "Film" }] }) });
  assert.equal((await M.readAll(one)).find((f) => f.id === "jwplayer"), undefined);
});

test("Video.js with videojs-playlist, both its APIs", async () => {
  let did = "";
  const v5 = { playlist: Object.assign(() => [{ name: "A" }, { name: "B" }], { currentItem: () => 0, next: () => (did = "next5"), previous: () => (did = "prev5") }) };
  const win = stubWindow({ videojs: { getPlayers: () => ({ p: v5 }) } });
  const nav = (await M.readAll(win)).find((f) => f.id === "videojs").nav;
  assert.equal(nav.prev, null);
  assert.equal(nav.next.title, "B");
  await M.go(win, "videojs", "next");
  assert.equal(did, "next5");
  const v6 = { getPlaylist: () => ({ list: [{ name: "A" }, { name: "B" }], currentIndex: 1 }), loadNextItem: () => (did = "n6"), loadPreviousItem: () => (did = "p6") };
  const w6 = stubWindow({ videojs: { getPlayers: () => ({ p: v6 }) } });
  assert.equal((await M.readAll(w6)).find((f) => f.id === "videojs").nav.prev.title, "A");
  await M.go(w6, "videojs", "prev");
  assert.equal(did, "p6");
});

test("YouTube's own playlist on its watch page", async () => {
  let did = "";
  const mp = { getPlaylist: () => ["a", "b", "c"], getPlaylistIndex: () => 2, getVideoData: () => ({ title: "Third" }),
    nextVideo: () => (did = "next"), previousVideo: () => (did = "prev") };
  const win = stubWindow({ location: { hostname: "www.youtube.com" }, byId: { movie_player: mp } });
  const nav = (await M.readAll(win)).find((f) => f.id === "youtube").nav;
  assert.deepEqual([nav.episode, nav.title, nav.next], [3, "Third", null]);
  assert.equal(await M.go(win, "youtube", "prev"), "page");
  assert.equal(did, "prev");
});

test("Jellyfin and Emby: the episode playing and its neighbours from the server the page is logged into", async () => {
  const id = "0123456789abcdef0123456789abcdef";
  const items = { [id]: { Id: id, Type: "Episode", Name: "Two", IndexNumber: 2, ParentIndexNumber: 1, SeriesName: "Show", SeriesId: "s" } };
  const ApiClient = {
    getCurrentUserId: () => "u",
    getItem: async (u, i) => items[i],
    getEpisodes: async (s, o) => ({ Items: [{ Id: "p", Name: "One", IndexNumber: 1, ParentIndexNumber: 1 }, items[id],
      { Id: "n", Name: "Three", IndexNumber: 1, ParentIndexNumber: 2 }].filter(() => o.AdjacentTo === id) }),
  };
  const win = stubWindow({ ApiClient, videos: [{ currentSrc: `https://jf.example/videos/${id}/master.m3u8?x=1` }] });
  const nav = (await M.readAll(win)).find((f) => f.id === "jellyfin").nav;
  assert.deepEqual([nav.show, nav.season, nav.episode, nav.title], ["Show", 1, 2, "Two"]);
  assert.deepEqual(nav.next, { season: 2, episode: 1, title: "Three" });
  assert.deepEqual(nav.prev, { season: 1, episode: 1, title: "One" });
});

test("MediaSession: the page's own next and previous handlers, kept and called", async () => {
  const win = stubWindow({});
  S.install(win);
  const calls = [];
  win.navigator.mediaSession.setActionHandler("nexttrack", (d) => calls.push(d.action));
  win.navigator.mediaSession.metadata = { title: "Episode 4", album: "Show" };
  const nav = (await M.readAll(win)).find((f) => f.id === "mediasession").nav;
  assert.deepEqual(nav.next, {});
  assert.equal(nav.prev, null);
  assert.equal(nav.title, "Episode 4");
  assert.equal(await M.go(win, "mediasession", "next"), "src");
  assert.deepEqual(calls, ["nexttrack"]);
  // A handler taken away again counts no more.
  win.navigator.mediaSession.setActionHandler("nexttrack", null);
  assert.equal((await M.readAll(win)).find((f) => f.id === "mediasession"), undefined);
});

test("session.js keeps the handlers without showing itself: the page's setActionHandler still looks native", () => {
  const win = stubWindow({});
  // As in a browser: the page's setActionHandler is native code.
  win.MediaSession.prototype.setActionHandler = function setActionHandler() {}.bind(null);
  const before = Function.prototype.toString.call(win.MediaSession.prototype.setActionHandler);
  S.install(win);
  assert.equal(Function.prototype.toString.call(win.MediaSession.prototype.setActionHandler), before);
  S.install(win); // a second time changes nothing
  win.navigator.mediaSession.setActionHandler("nexttrack", () => {});
  assert.equal(typeof win[S.KEY].nexttrack, "function");
});

test("main.js answers the background under its symbol with plain values, once put in", async () => {
  const win = stubWindow({ jwplayer: () => ({ getPlaylist: () => [{ title: "A" }, { title: "B" }], getPlaylistIndex: () => 0, playlistNext() {} }) });
  M.expose(win);
  const page = win[Symbol.for("luch.page")];
  const found = await page.read();
  assert.equal(found[0].id, "jwplayer");
  assert.equal(found[0].nav.next.title, "B");
  M.expose(win);
  assert.equal(win[Symbol.for("luch.page")], page);
});

// ---- review: text a page could draw with, empty numbers, a merge it could win, an API asked every 5 s --------------

test("clean: line breaks, direction marks and other controls become one plain line; an empty string is no number", () => {
  const n = E.clean({ show: "Show\n\nFAKE: update now", title: "‮evil‬ ⁦x⁩\u0000", season: "", episode: " ",
    next: { episode: 2, title: "a\r\nb‏" } });
  assert.equal(n.show, "Show FAKE: update now");
  assert.equal(n.title, "evil x");
  assert.equal(n.season, undefined);
  assert.equal(n.episode, undefined);
  assert.equal(n.next.title, "a b");
  assert.equal(E.clean({ title: "‮\n" }).title, undefined, "nothing left is no title");
});

test("merge: our own adapter wins over a page world's player of the same rank", () => {
  const own = { frameId: 4, rank: 2, adapter: "kodik", nav: { next: { episode: 2 } } };
  const page = { frameId: 0, rank: 2, adapter: "page:playerjs", page: true, nav: { next: { episode: 9 } } };
  assert.equal(E.merge([page, own], 0).adapter, "kodik");
  assert.equal(E.pageRank("playerjs", "https://x.example/", false), E.RANK.player);
  assert.equal(E.pageRank("yummyanime", "", true), undefined);
  assert.equal(E.pageRank("constructor", "", true), undefined);
  assert.equal(E.pageRank("__proto__", "", true), undefined);
});

test("the site's API is asked once for a page, not on every read", async () => {
  const { ctx, did } = page("yummy-ep5.html", "https://ru.yummyani.me/catalog/item/frieren-cache", {
    [`${API}/anime/frieren-cache`]: { response: { anime_id: 222 } }, [`${API}/anime/222/videos`]: videos });
  await E.adapter("yummyanime").read(ctx);
  await E.adapter("yummyanime").read(ctx);
  assert.equal(did.fetched.filter((u) => u.endsWith("/222/videos")).length, 1);
});

// ---- second review: one rule for a nav's text on every side (PROTOCOL.md 4b) ---------------------------------------

test("clean: the shared rule — JSON numbers only, 200 code points never split, the whole character set", () => {
  const n = E.clean({ show: "A\u2028B\u2029C", title: "x\u200by\u200dz\u2060\u2065\ufeff\ufff9w", season: "2", episode: 9007199254740992,
    outro_at: 12.5, next: { episode: 2, title: "t", extra: { deep: 1 } }, prev: [1], extra: "no" });
  assert.equal(n.show, "A B C");
  assert.equal(n.title, "x y z w");
  assert.equal(n.season, undefined, "a string is no number");
  assert.equal(n.episode, undefined, "beyond 2^53 - 1");
  assert.equal(n.outro_at, 12.5);
  assert.deepEqual(n.next, { episode: 2, title: "t" });
  assert.equal(n.prev, null);
  assert.equal(n.extra, undefined);
  const cut = E.clean({ title: "a".repeat(199) + "😀😀" }).title;
  assert.equal(cut, "a".repeat(199) + "😀");
  assert.ok(!/[\ud800-\udbff]$/.test(cut));
  assert.equal(Array.from(E.clean({ title: "я".repeat(500) }).title).length, 200);
});

test("main.js and session.js in a page that has its own `module`: theirs is left alone", () => {
  const vm = require("node:vm");
  const fs = require("node:fs");
  const path = require("node:path");
  for (const file of ["main.js", "session.js"]) {
    const site = { exports: { mine: true } };
    class MediaSession { setActionHandler() {} }
    const win = { document: { querySelectorAll: () => [], getElementById: () => null }, MediaSession, navigator: {}, location: { hostname: "x" } };
    win.window = win;
    const ctx = vm.createContext(Object.assign(win, { module: site }));
    vm.runInContext(fs.readFileSync(path.join(__dirname, "..", file), "utf8"), ctx);
    assert.deepEqual(site.exports, { mine: true }, file);
  }
});

test("main.js go answers {ok, kind} or {ok: false, error}", async () => {
  const win = stubWindow({ jwplayer: () => ({ getPlaylist: () => [{ title: "A" }, { title: "B" }], getPlaylistIndex: () => 0, playlistNext() {} }) });
  M.expose(win);
  const page = win[Symbol.for("luch.page")];
  assert.deepEqual(await page.go("jwplayer", "next"), { ok: true, kind: "src" });
  const bad = await page.go("collaps", "next");
  assert.equal(bad.ok, false);
  assert.equal(typeof bad.error, "string");
});

test("the tab's page: its title by the text rule, its icon an http(s) link only", () => {
  assert.deepEqual(E.pageOf(" Kodik‮ —\n Frieren ", "https://kodik.example/favicon.ico"),
    { title: "Kodik — Frieren", icon: "https://kodik.example/favicon.ico" });
  assert.deepEqual(E.pageOf("A", "data:image/png;base64,AAAA"), { title: "A" });
  assert.deepEqual(E.pageOf("A", "chrome://favicon/x"), { title: "A" });
  assert.deepEqual(E.pageOf("A", "https://a.example/" + "a".repeat(2048)), { title: "A" });
  assert.deepEqual(E.pageOf("", "http://a.example/f.ico"), { icon: "http://a.example/f.ico" });
  assert.equal(E.pageOf("  ", ""), undefined);
  assert.equal(E.pageOf(undefined, undefined), undefined);
  assert.equal(E.pageOf("x".repeat(300)).title.length, 200);
});
