// SPDX-License-Identifier: GPL-3.0-or-later
// Previous and next episode (luch-android PROTOCOL.md 4b, "Episodes"): which episode a page plays and how to switch
// it, one adapter per player or site, read in the frame a content script runs in. Players reached only through their
// JS API (Playerjs, Collaps, JW Player, Video.js, YouTube, Jellyfin, MediaSession) are main.js's, in the page's own
// world. Loaded by content.js and by the tests under Node; the merge of the frames' findings by the background too.
//
// An adapter: {id, rank, where: "top" | "frame" | "any", detect(ctx), read(ctx) → nav | null, go(ctx, "next"|"prev")
// → the kind of change to expect: "src" (the same <video> gets another source), "frame" (its iframe loads again or
// gets another src), "page" (the tab goes to another page)}. ctx = {doc, url, top, win: {postMessage, location},
// fetch}. A nav is the protocol's: {show, season, episode, title, prev, next, outro_at, by}.
(function (root) {
  "use strict";

  /** Who is believed first when several frames say something: the site, then a player, then MediaSession, then words. */
  const RANK = { site: 1, player: 2, mediasession: 3, heuristic: 4 };

  // ---- small helpers ---------------------------------------------------------------------------------------------

  /** The first number in a text ("5 серия", "Серия 12.5", "E07"), or null. */
  function num(text) {
    const m = String(text == null ? "" : text).match(/(\d+(?:[.,]\d+)?)/);
    return m ? Number(m[1].replace(",", ".")) : null;
  }

  /** querySelectorAll as an Array: a NodeList has no map, find or findIndex. */
  const all = (root, sel) => Array.from(root.querySelectorAll(sel));
  const text = (el) => (el ? String(el.textContent || "").replace(/\s+/g, " ").trim() : "");

  function hostOf(url) {
    try {
      return new URL(url).hostname.toLowerCase();
    } catch (e) {
      return "";
    }
  }

  /** {season, episode, title} without the empty ones. */
  function ep(season, episode, title) {
    const o = {};
    if (season != null && Number.isFinite(Number(season))) o.season = Number(season);
    if (episode != null && Number.isFinite(Number(episode))) o.episode = Number(episode);
    if (title) o.title = String(title);
    return o;
  }

  /** Neighbours in an ordered list of episodes, by the index of the one playing. */
  function around(list, i) {
    return { prev: i > 0 ? list[i - 1] : null, next: i >= 0 && i < list.length - 1 ? list[i + 1] : null };
  }

  const strip = (e) => (e ? ep(e.season, e.episode, e.title) : null);

  // ---- what goes out --------------------------------------------------------------------------------------------

  // Control and direction characters (line breaks, U+202E and the like) would let a page draw on the TV what it
  // wants; a nav's text is one plain line. The rule is PROTOCOL.md 4b's, the same in luchd, the Mac's and Windows'
  // hosts and on the TV: these characters a space, spaces collapsed, at most 200 code points (a pair never split).
  // eslint-disable-next-line no-control-regex
  const UNSAFE = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u2069\ufeff\ufff9-\ufffb]/g;
  const TEXT_MAX = 200;
  const line = (s) => String(s).replace(UNSAFE, " ").replace(/\s+/g, " ").trim();
  const cut = (s) => Array.from(line(s)).slice(0, TEXT_MAX).join("").trim();
  /** A JSON number only (a string of one is not), finite, 0 to 2^53 - 1. */
  const number = (v) => (typeof v === "number" && Number.isFinite(v) && v >= 0 && v <= Number.MAX_SAFE_INTEGER ? v : undefined);

  function cleanEpisode(e) {
    if (e == null || typeof e !== "object" || Array.isArray(e)) return null;
    const o = {};
    const s = number(e.season), n = number(e.episode);
    if (s !== undefined) o.season = s;
    if (n !== undefined) o.episode = n;
    if (typeof e.title === "string" && cut(e.title)) o.title = cut(e.title);
    return o;
  }

  /**
   * A nav as the protocol has it (media_nav.json, PROTOCOL.md 4b): only its fields, numbers as JSON numbers, text one
   * line of at most 200 code points.
   * What a page's own world said is never trusted further than that.
   */
  function clean(nav) {
    if (!nav || typeof nav !== "object" || Array.isArray(nav)) return null;
    const o = {};
    for (const k of ["show", "title"]) if (typeof nav[k] === "string" && cut(nav[k])) o[k] = cut(nav[k]);
    for (const k of ["season", "episode", "outro_at"]) {
      const n = number(nav[k]);
      if (n !== undefined) o[k] = n;
    }
    for (const k of ["prev", "next"]) if (k in nav) o[k] = cleanEpisode(nav[k]);
    const by = typeof nav.by === "string" ? nav.by.toLowerCase() : "";
    if (/^[a-z0-9_.-]{1,40}$/.test(by)) o.by = by;
    return o;
  }

  const ICON_MAX = 2048;

  /**
   * The tab a cast comes from as the protocol's media page (PROTOCOL.md 4b, "The page"): its title by the text rule,
   * its icon (favicon) only as an http(s) link of at most 2048 characters (never a data: or the browser's own).
   * Undefined when neither is there.
   */
  function pageOf(title, icon) {
    const o = {};
    if (typeof title === "string" && cut(title)) o.title = cut(title);
    if (typeof icon === "string" && /^https?:\/\//.test(icon) && icon.length <= ICON_MAX) o.icon = icon;
    return Object.keys(o).length ? o : undefined;
  }

  /** The title for the TV: "Show · S1 E5 · Episode title", else the page's. */
  function titleOf(nav, fallback) {
    if (!nav) return fallback || "";
    const se = [nav.season != null ? `S${nav.season}` : "", nav.episode != null ? `E${nav.episode}` : ""].filter(Boolean).join(" ");
    const parts = [nav.show, se, nav.title && nav.title !== nav.show ? nav.title : ""].filter(Boolean);
    return parts.length ? parts.join(" · ") : fallback || "";
  }

  /**
   * The nav to send, from what each frame of the tab found ([{frameId, rank, nav}]): the best rank; between equals the
   * frame that cast (`castFrame`). Null when nothing offers another episode.
   */
  function merge(found, castFrame) {
    const offers = (found || []).filter((f) => f && f.nav && (f.nav.next || f.nav.prev));
    if (!offers.length) return null;
    // Between equals, our own adapters before a page world's players, then the frame that cast.
    offers.sort((a, b) => a.rank - b.rank || !!a.page - !!b.page || (b.frameId === castFrame) - (a.frameId === castFrame));
    return offers[0];
  }

  // ---- words for "next episode" ------------------------------------------------------------------------------------

  const NEXT = /(^|\s)(следующ(ая|ий|ую)|след\.|далее|дальше|наступн(а|ий|у)|далі|next|prossim[oa])(\s|$|›|»|→|>)/i;
  const PREV = /(^|\s)(предыдущ(ая|ий|ую)|пред\.|попередн(я|ій|ю)|previous|prev\.?|precedente)(\s|$|‹|«|←|<)/i;
  const EPISODE = /(сери[яюи]|сері[яюї]|эпизод|епізод|episod[ei]?|episode|ep\.)/i;

  function nextWords(s) {
    s = String(s || "").trim();
    return NEXT.test(s) && (EPISODE.test(s) || /^(далее|дальше|далі|next)\W*$/i.test(s));
  }
  function prevWords(s) {
    s = String(s || "").trim();
    return PREV.test(s) && (EPISODE.test(s) || /^(previous|prev)\W*$/i.test(s));
  }

  /** The episode number a link names: the last number in its path (".../e6", "episode-6.html", "?episode=6"). */
  function linkNumber(url) {
    try {
      const u = new URL(url);
      const q = u.searchParams.get("episode") || u.searchParams.get("e") || u.searchParams.get("ep");
      if (q && num(q) != null) return num(q);
      const nums = u.pathname.match(/\d+(?:\.\d+)?/g);
      return nums ? Number(nums[nums.length - 1]) : null;
    } catch (e) {
      return null;
    }
  }

  // ---- the adapters ------------------------------------------------------------------------------------------------

  const adapters = [];
  const add = (a) => adapters.push(a);

  // Kodik: the serial player's own lists in its frame; change_episode through its postMessage API ([P]: the live
  // app.serial bundle, track-anime's copy of the player API docs). Never in an iframe a site made for one episode.
  const KODIK_HOST = /(^|\.)(kodik(player)?\.[a-z]+|kodik\.(info|biz|cc)|aniqit\.com)$/;
  function kodikList(doc) {
    const seasons = all(doc, ".serial-seasons-box option");
    const chosenSeason = seasons.find((o) => o.selected) || seasons[0];
    const curSeason = chosenSeason ? num(chosenSeason.value) : null;
    const current = all(doc, ".serial-series-box option").find((o) => o.selected);
    const list = [];
    let at = -1;
    const push = (season, o) => {
      const e = ep(season, num(o.value), o.getAttribute("data-title") || text(o));
      if (season === curSeason && current && num(o.value) === num(current.value)) at = list.length;
      list.push(e);
    };
    const groups = seasons.length ? seasons.map((s) => num(s.value)) : [curSeason];
    for (const s of groups) {
      let opts = s != null ? all(doc, `.series-options .season-${s} option`) : [];
      if (!opts.length && s === curSeason) opts = all(doc, ".serial-series-box option");
      for (const o of opts) push(s, o);
    }
    return { list, at };
  }
  add({
    id: "kodik",
    rank: RANK.player,
    where: "frame",
    detect(ctx) {
      if (!KODIK_HOST.test(hostOf(ctx.url))) return false;
      if (/[?&]only_episode=(true|1)/.test(ctx.url)) return false;
      return !!ctx.doc.querySelector(".serial-series-box option");
    },
    read(ctx) {
      const { list, at } = kodikList(ctx.doc);
      if (at < 0) return null;
      const { prev, next } = around(list, at);
      // The player's own "next" button says the end too.
      const end = ctx.doc.querySelector(".serial-next-button.disabled");
      return Object.assign({ by: "kodik" }, strip(list[at]), { prev: strip(prev), next: end ? null : strip(next) });
    },
    async go(ctx, to) {
      const { list, at } = kodikList(ctx.doc);
      const target = list[at + (to === "next" ? 1 : -1)];
      if (at < 0 || !target || target.episode == null) throw new Error("no such episode");
      const value = { method: "change_episode", episode: Number(target.episode) };
      if (target.season != null) value.season = Number(target.season);
      ctx.win.postMessage({ key: "kodik_player_api", value }, "*");
      return "frame";
    },
  });

  // YummyAnime: one episode per iframe (Kodik with only_episode, Alloha with hidden=episode), the site switches.
  // Its API ([P] for the endpoints; the fields as the research read them: data.player, data.dubbing, number,
  // iframe_url, skips) gives the neighbours of the same dubbing and player; the page's buttons do otherwise.
  const YUMMY_HOST = /(^|\.)yummy-?ani(me)?\.[a-z]+$|(^|\.)yani\.tv$/;
  const YUMMY_API = "https://api.yani.tv";
  function yummyButtons(doc) {
    const sel = doc.querySelector('[role="button"][data-selected="1"]');
    if (!sel) return null;
    const wrap = sel.parentElement;
    const row = wrap && wrap.parentElement ? Array.from(wrap.parentElement.children) : [];
    const buttons = row.map((w) => (w.matches('[role="button"]') ? w : w.querySelector('[role="button"]'))).filter(Boolean);
    return { buttons, at: buttons.indexOf(sel) };
  }
  /** A player URL in comparable parts, no scheme: "host/path" and the sorted query. */
  function frameKey(u) {
    try {
      const x = new URL(u, "https://x.invalid/");
      const q = [...x.searchParams.entries()].map(([k, v]) => `${k}=${v}`).sort().join("&");
      return { path: `${x.hostname}${x.pathname.replace(/\/+$/, "")}`, query: q };
    } catch (e) {
      return { path: String(u), query: "" };
    }
  }
  /**
   * The video of the API's list that one of the page's iframes shows: the same host and path; when more than one
   * has that, the same query too (players add their own parameters, so the query alone decides nothing).
   */
  function yummyCurrent(videos, srcs) {
    for (const src of srcs) {
      const k = frameKey(src);
      const same = videos.filter((v) => v.iframe_url && frameKey(v.iframe_url).path === k.path);
      if (same.length === 1) return same[0];
      const exact = same.find((v) => frameKey(v.iframe_url).query === k.query);
      if (exact) return exact;
    }
    return null;
  }
  /**
   * A site's API answer, kept a while: the nav is read again every few seconds, the API is asked again only for
   * another URL (another title, another episode) or after 10 minutes.
   */
  const jsonCache = new Map();
  async function getJson(ctx, u) {
    const hit = jsonCache.get(u);
    if (hit && Date.now() - hit.at < 600000) return hit.value;
    const r = await ctx.fetch(u, { credentials: "omit" });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    const value = await r.json();
    jsonCache.set(u, { at: Date.now(), value });
    if (jsonCache.size > 30) jsonCache.delete(jsonCache.keys().next().value);
    return value;
  }

  async function yummyApiList(ctx) {
    const slug = (ctx.url.match(/\/(?:catalog\/item|anime)\/([^/?#]+)/) || [])[1];
    const srcs = all(ctx.doc, "iframe[src]").map((f) => f.src).filter((u) => /^https?:|^\/\//.test(u));
    if (!slug || !srcs.length || !ctx.fetch) return null;
    const get = (u) => getJson(ctx, u);
    const anime = await get(`${YUMMY_API}/anime/${encodeURIComponent(slug)}`);
    const id = anime && anime.response && anime.response.anime_id;
    if (id == null) return null;
    const listed = await get(`${YUMMY_API}/anime/${encodeURIComponent(id)}/videos`);
    const videos = (listed && listed.response) || [];
    const kind = (v) => [(v.data && v.data.player) || v.player || "", (v.data && v.data.dubbing) || v.dubbing || ""].join("\u0000");
    const cur = yummyCurrent(videos, srcs);
    if (!cur) return null;
    const list = videos.filter((v) => kind(v) === kind(cur) && num(v.number) != null).sort((a, b) => num(a.number) - num(b.number));
    return { list, at: list.indexOf(cur) };
  }
  add({
    id: "yummyanime",
    rank: RANK.site,
    where: "top",
    detect: (ctx) => ctx.top && YUMMY_HOST.test(hostOf(ctx.url)),
    async read(ctx) {
      const show = text(ctx.doc.querySelector("h1")) || undefined;
      let api = null;
      try {
        api = await yummyApiList(ctx);
      } catch (e) {
        api = null; // the page's buttons then
      }
      if (api && api.at >= 0) {
        const e = (v) => (v ? ep(null, num(v.number), v.title || "") : null);
        const { prev, next } = around(api.list, api.at);
        const cur = api.list[api.at];
        const ending = cur.skips && cur.skips.ending && number(cur.skips.ending.time);
        const nav = Object.assign({ by: "yummyanime", show }, e(cur), { prev: e(prev), next: e(next) });
        if (ending) nav.outro_at = ending;
        return nav;
      }
      const b = yummyButtons(ctx.doc);
      if (!b || b.at < 0) return null;
      const e = (el) => (el ? ep(null, num(text(el))) : null);
      const { prev, next } = around(b.buttons, b.at);
      return Object.assign({ by: "yummyanime", show }, e(b.buttons[b.at]), { prev: e(prev), next: e(next) });
    },
    async go(ctx, to) {
      const b = yummyButtons(ctx.doc);
      if (!b || b.at < 0) throw new Error("no episode list on the page");
      let target = b.buttons[b.at + (to === "next" ? 1 : -1)];
      try {
        const api = await yummyApiList(ctx);
        const want = api && api.at >= 0 && api.list[api.at + (to === "next" ? 1 : -1)];
        if (want) target = b.buttons.find((x) => num(text(x)) === num(want.number)) || target;
      } catch (e) {
        // the button beside it then
      }
      if (!target) throw new Error("no such episode");
      target.click();
      return "frame";
    },
  });

  // Jut.su: an episode per page; the page names season and episode, where the credits begin, and links both ways
  // ([P], a live page).
  add({
    id: "jutsu",
    rank: RANK.site,
    where: "top",
    detect: (ctx) => ctx.top && /(^|\.)jut\.su$/.test(hostOf(ctx.url)),
    read(ctx) {
      const js = all(ctx.doc, "script").map((s) => s.textContent).join("\n");
      const v = (k) => num((js.match(new RegExp(`${k}\\s*=\\s*"?([\\d.]+)`)) || [])[1]);
      const fromLink = (a) => {
        if (!a) return null;
        const m = (a.getAttribute("href") || "").match(/season-(\d+)\/episode-(\d+)/) || [];
        const film = (a.getAttribute("href") || "").match(/episode-(\d+)/) || [];
        // The link says "Следующая серия", no title: only the numbers.
        return ep(m[1] != null ? m[1] : v("pview_season") || null, m[2] != null ? m[2] : film[1]);
      };
      const prevA = ctx.doc.querySelector("a.previous");
      const nextA = ctx.doc.querySelector("a.there_is_link_to_next_episode");
      const h1 = ctx.doc.querySelector("h1");
      const show = h1 && h1.querySelector("i") ? text(h1.querySelector("i")) : undefined;
      const nav = Object.assign({ by: "jutsu", show }, ep(v("pview_season"), v("pview_episode")),
        { prev: fromLink(prevA), next: fromLink(nextA) });
      const outro = v("video_outro_start");
      if (outro) nav.outro_at = outro;
      return nav;
    },
    async go(ctx, to) {
      const a = ctx.doc.querySelector(to === "next" ? "a.there_is_link_to_next_episode" : "a.previous");
      if (!a) throw new Error("no such episode");
      ctx.win.location.assign(a.href);
      return "page";
    },
  });

  // AniLiberty (Anilibria): /anime/video/episode/{uuid}; the public API gives the release with its episodes ([P]).
  const ANILIBERTY_HOST = /(^|\.)(aniliberty\.top|anilibria\.(top|tv)|anilib\.top)$/;
  async function anilibertyList(ctx) {
    const id = (ctx.url.match(/\/anime\/video\/episode\/([\w-]+)/) || [])[1];
    if (!id || !ctx.fetch) return null;
    const base = new URL(ctx.url).origin;
    const cur = await getJson(ctx, `${base}/api/v1/anime/releases/episodes/${encodeURIComponent(id)}`).catch(() => null);
    if (!cur) return null;
    let release = cur.release || {};
    if (!Array.isArray(release.episodes) && release.id != null) {
      release = (await getJson(ctx, `${base}/api/v1/anime/releases/${encodeURIComponent(release.id)}`).catch(() => null)) || release;
    }
    const list = (release.episodes || []).slice().sort((a, b) => a.ordinal - b.ordinal);
    return { base, cur, release, list, at: list.findIndex((e) => e.id === cur.id) };
  }
  add({
    id: "aniliberty",
    rank: RANK.site,
    where: "top",
    detect: (ctx) => ctx.top && ANILIBERTY_HOST.test(hostOf(ctx.url)) && /\/anime\/video\/episode\//.test(ctx.url),
    async read(ctx) {
      const l = await anilibertyList(ctx);
      if (!l || l.at < 0) return null;
      const e = (x) => (x ? ep(null, x.ordinal, x.name || "") : null);
      const { prev, next } = around(l.list, l.at);
      const name = l.release.name || {};
      const nav = Object.assign({ by: "aniliberty", show: name.main || name.english || undefined }, e(l.list[l.at]),
        { prev: e(prev), next: e(next) });
      const end = l.cur.ending && number(l.cur.ending.start);
      if (end) nav.outro_at = end;
      return nav;
    },
    async go(ctx, to) {
      const l = await anilibertyList(ctx);
      const t = l && l.at >= 0 && l.list[l.at + (to === "next" ? 1 : -1)];
      if (!t) throw new Error("no such episode");
      ctx.win.location.assign(`${l.base}/anime/video/episode/${encodeURIComponent(t.id)}`);
      return "page";
    },
  });

  // HDRezka and its mirrors: the player is in the page; episodes per season in lists, one shown ([R]: MALSync,
  // HdRezkaApi). A click makes the site load the episode into the same <video>.
  function rezkaList(doc) {
    const items = all(doc, ".b-simple_episode__item[data-episode_id]");
    const list = items.map((li) => Object.assign(ep(li.getAttribute("data-season_id"), li.getAttribute("data-episode_id"), text(li)), { li }));
    list.sort((a, b) => (a.season || 0) - (b.season || 0) || a.episode - b.episode);
    return { list, at: list.findIndex((e) => e.li.classList.contains("active")) };
  }
  add({
    id: "hdrezka",
    rank: RANK.site,
    where: "top",
    detect: (ctx) => ctx.top && !!ctx.doc.querySelector(".b-simple_episode__item") && (/rezka/.test(hostOf(ctx.url)) || !!ctx.doc.querySelector(".b-post__title")),
    read(ctx) {
      const { list, at } = rezkaList(ctx.doc);
      if (at < 0) return null;
      const { prev, next } = around(list, at);
      return Object.assign({ by: "hdrezka", show: text(ctx.doc.querySelector(".b-post__title h1")) || undefined }, strip(list[at]),
        { prev: strip(prev), next: strip(next) });
    },
    async go(ctx, to) {
      const { list, at } = rezkaList(ctx.doc);
      const t = at >= 0 && list[at + (to === "next" ? 1 : -1)];
      if (!t) throw new Error("no such episode");
      if (t.season !== list[at].season) {
        const tab = ctx.doc.querySelector(`.b-simple_season__item[data-tab_id="${t.season}"]`);
        if (tab) tab.click();
      }
      t.li.click();
      return "src";
    },
  });

  // Animevost: the episode buttons call the site's ajax2(), which loads the player for that episode ([P]).
  add({
    id: "animevost",
    rank: RANK.site,
    where: "top",
    detect: (ctx) => ctx.top && !!ctx.doc.querySelector("#items .epizode"),
    read(ctx) {
      const items = all(ctx.doc, "#items .epizode");
      const at = items.findIndex((e) => e.classList.contains("active"));
      if (at < 0) return null;
      const e = (el) => (el ? ep(null, num(text(el)), num(text(el)) == null ? text(el) : "") : null);
      const { prev, next } = around(items, at);
      const h1 = text(ctx.doc.querySelector(".shortstoryHead h1"));
      return Object.assign({ by: "animevost", show: h1 ? h1.split(" / ")[0] : undefined }, e(items[at]), { prev: e(prev), next: e(next) });
    },
    async go(ctx, to) {
      const items = all(ctx.doc, "#items .epizode");
      const at = items.findIndex((e) => e.classList.contains("active"));
      const t = at >= 0 && items[at + (to === "next" ? 1 : -1)];
      if (!t) throw new Error("no such episode");
      t.click();
      return "frame";
    },
  });

  // The last resort: schema.org's TVEpisode, rel=next/prev, and links that say "next episode". Only a link of the
  // same site whose number is one episode away counts ([V]).
  function jsonLdEpisode(doc) {
    for (const s of doc.querySelectorAll('script[type="application/ld+json"]')) {
      let data;
      try {
        data = JSON.parse(s.textContent);
      } catch (e) {
        continue;
      }
      const items = [].concat(data && data["@graph"] ? data["@graph"] : data);
      const e = items.find((x) => x && /TVEpisode|Episode/.test([].concat(x["@type"]).join(" ")));
      if (e) {
        const season = e.partOfSeason && (e.partOfSeason.seasonNumber != null ? e.partOfSeason.seasonNumber : null);
        const series = (e.partOfSeries && e.partOfSeries.name) || (e.partOfTVSeries && e.partOfTVSeries.name);
        return { show: series || undefined, season, episode: num(e.episodeNumber), title: e.name || undefined };
      }
    }
    return null;
  }
  function heuristicLinks(ctx, cur) {
    const host = hostOf(ctx.url);
    const ok = (href, step) => {
      if (!href || hostOf(href) !== host) return null;
      const n = linkNumber(href);
      if (cur == null || n == null || n !== cur + step) return null;
      return href;
    };
    const find = (rel, words, step) => {
      const l = ctx.doc.querySelector(`link[rel="${rel}"], a[rel="${rel}"]`);
      if (l && ok(l.href, step)) return l.href;
      for (const a of ctx.doc.querySelectorAll("a[href]")) {
        if (words(text(a)) || words(a.getAttribute("aria-label") || a.getAttribute("title") || "")) {
          const h = ok(a.href, step);
          if (h) return h;
        }
      }
      return null;
    };
    return { next: find("next", nextWords, 1), prev: find("prev", prevWords, -1) };
  }
  function heuristicCurrent(ctx) {
    const ld = jsonLdEpisode(ctx.doc);
    if (ld && ld.episode != null) return ld;
    const t = ctx.doc.title || "";
    const m = t.match(/(?:episode|серия|серія|эпизод|епізод|ep\.?)\s*(\d+)|(\d+)\s*(?:серия|серія|эпизод|епізод)/i);
    if (m) return { episode: Number(m[1] || m[2]) };
    const n = linkNumber(ctx.url);
    return n != null ? { episode: n } : null;
  }
  add({
    id: "heuristics",
    rank: RANK.heuristic,
    where: "any",
    detect: () => true,
    read(ctx) {
      const cur = heuristicCurrent(ctx);
      if (!cur) return null;
      const l = heuristicLinks(ctx, cur.episode);
      if (!l.next && !l.prev) return null;
      const nav = Object.assign({ by: "heuristics" }, cur.show ? { show: cur.show } : {}, ep(cur.season, cur.episode, cur.title),
        { prev: l.prev ? ep(cur.season, cur.episode - 1) : null, next: l.next ? ep(cur.season, cur.episode + 1) : null });
      return nav;
    },
    async go(ctx, to) {
      const cur = heuristicCurrent(ctx);
      const l = cur && heuristicLinks(ctx, cur.episode);
      const href = l && l[to];
      if (!href) throw new Error("no such episode");
      ctx.win.location.assign(href);
      return "page";
    },
  });

  function adapter(id) {
    return adapters.find((a) => a.id === id) || null;
  }

  /**
   * What this frame's adapters find: [{id, rank, nav}] best first, each nav clean. A throwing adapter counts as
   * finding nothing.
   */
  async function readFrame(ctx) {
    const out = [];
    for (const a of adapters) {
      if (a.where === "top" && !ctx.top) continue;
      let nav = null;
      try {
        if (!a.detect(ctx)) continue;
        nav = clean(await a.read(ctx));
      } catch (e) {
        nav = null;
      }
      if (nav && (nav.next || nav.prev)) out.push({ id: a.id, rank: a.rank, nav });
    }
    return out.sort((x, y) => x.rank - y.rank);
  }

  /**
   * The players main.js reads in a page's own world, and their ranks: what that world says of its rank, or of a
   * player it does not have, does not count.
   */
  const PAGE_RANK = new Map([["playerjs", RANK.player], ["collaps", RANK.player], ["jwplayer", RANK.player],
    ["videojs", RANK.player], ["youtube", RANK.site], ["jellyfin", RANK.site], ["mediasession", RANK.mediasession]]);
  /**
   * A page world's player's rank where it was found, or undefined: YouTube only in a YouTube frame, Jellyfin and Emby
   * (whose page could be any host) only in the frame that cast, the others anywhere.
   */
  function pageRank(id, frameUrl, castingFrame) {
    if (typeof id !== "string" || !PAGE_RANK.has(id)) return undefined;
    if (id === "youtube" && !/(^|\.)youtube\.com$/.test(hostOf(frameUrl || ""))) return undefined;
    if (id === "jellyfin" && !castingFrame) return undefined;
    return PAGE_RANK.get(id);
  }

  const api = { RANK, PAGE_RANK, pageRank, adapters, adapter, readFrame, merge, clean, pageOf, titleOf, nextWords, prevWords, num, linkNumber };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else root.LuchEpisodes = api;
})(typeof self !== "undefined" ? self : this);
