// SPDX-License-Identifier: GPL-3.0-or-later
// In the page's own world, put there by the background (scripting.executeScript, world "MAIN") the first time it asks
// a frame: the players whose episodes only their JS API knows (Playerjs, Collaps, JW Player, Video.js with its
// playlist, YouTube's own player, Jellyfin and Emby), and the MediaSession handlers session.js kept. The background
// calls read() and go() under Symbol.for("luch.page") and gets their result straight back; no event carries it.
// This is the page's world: the page can change anything here, so the background takes only plain values, cleans
// them (episodes.js `clean`), ranks them itself (PAGE_RANK) and keeps their ids apart from its own adapters'.
(function () {
  "use strict";

  const RANK = { site: 1, player: 2, mediasession: 3 };

  function num(text) {
    const m = String(text == null ? "" : text).match(/(\d+(?:[.,]\d+)?)/);
    return m ? Number(m[1].replace(",", ".")) : null;
  }

  function ep(season, episode, title, id) {
    const o = {};
    if (season != null && Number.isFinite(Number(season))) o.season = Number(season);
    if (episode != null && Number.isFinite(Number(episode))) o.episode = Number(episode);
    if (title) o.title = String(title);
    if (id != null) o.id = id;
    return o;
  }

  function around(list, i) {
    return { prev: i > 0 ? list[i - 1] : null, next: i >= 0 && i < list.length - 1 ? list[i + 1] : null };
  }

  // ---- Playerjs ------------------------------------------------------------------------------------------------

  const SEASON = /(сезон|season|staffel|stagione|saison)/i;

  /**
   * Playerjs's playlist tree ([{title, folder: [...]} | {title, file, id}]) as leaves in order, each with its season
   * (from a folder named like one) and the titles of its other folders (a dubbing, a quality): neighbours are taken
   * among leaves with the same other folders only, so the last episode of one dubbing is never followed by another's.
   */
  function playerjsLeaves(tree) {
    const out = [];
    const walk = (nodes, path) => {
      for (const n of nodes || []) {
        if (!n || typeof n !== "object") continue;
        if (Array.isArray(n.folder)) walk(n.folder, path.concat(String(n.title || "")));
        else out.push({ node: n, path });
      }
    };
    walk(tree, []);
    return out.map(({ node, path }) => {
      const seasonAt = path.findIndex((t) => SEASON.test(t));
      const key = path.filter((t, i) => i !== seasonAt).join("\u0000");
      return { node, key, season: seasonAt >= 0 ? num(path[seasonAt]) : null };
    });
  }

  function playerjsNav(tree, currentId) {
    const leaves = playerjsLeaves(tree);
    const cur = leaves.find((l) => l.node.id != null && String(l.node.id) === String(currentId));
    if (!cur) return null;
    const same = leaves.filter((l) => l.key === cur.key);
    const e = (l) => (l ? ep(l.season, num(l.node.title), l.node.title, l.node.id) : null);
    const { prev, next } = around(same, same.indexOf(cur));
    return Object.assign({ by: "playerjs" }, e(cur), { prev: e(prev), next: e(next) });
  }

  /** The tree a player was made with: its options are kept somewhere in the object (the build is minified). */
  function findTree(obj) {
    const looks = (a) => Array.isArray(a) && a.length > 0 && a.every((x) => x && typeof x === "object" && ("folder" in x || "file" in x));
    const seen = new Set();
    let level = [obj];
    for (let depth = 0; depth < 3 && level.length; depth++) {
      const next = [];
      for (const o of level) {
        if (!o || typeof o !== "object" || seen.has(o) || seen.size > 2000) continue;
        seen.add(o);
        let keys = [];
        try {
          keys = Object.keys(o);
        } catch (e) {
          continue;
        }
        for (const k of keys.slice(0, 200)) {
          let v;
          try {
            v = o[k];
          } catch (e) {
            continue;
          }
          if (looks(v) && v.some((x) => Array.isArray(x.folder) || x.id != null)) return v;
          if (typeof v === "string" && v[0] === "[" && /"(folder|file)"/.test(v)) {
            try {
              const parsed = JSON.parse(v);
              if (looks(parsed)) return parsed;
            } catch (e) {
              // not the tree
            }
          }
          if (v && typeof v === "object" && !(typeof Node !== "undefined" && v instanceof Node)) next.push(v);
        }
      }
      level = next;
    }
    return null;
  }

  function playerjsPlayers(win) {
    const all = win.pljssglobal;
    return Array.isArray(all) ? all.filter((p) => p && typeof p.api === "function") : [];
  }

  // ---- Collaps (VenomPlayer) -------------------------------------------------------------------------------------

  function collapsList(pl) {
    if (Array.isArray(pl.flat)) return pl.flat.map((e) => ({ season: e.season, e }));
    return (pl.seasons || []).flatMap((s) => (s.episodes || []).map((e) => ({ season: s.season, e })));
  }

  function collapsAt(pl) {
    const list = collapsList(pl);
    const c = pl.current || {};
    const at = list.findIndex((x) => (c.id != null && x.e.id === c.id) ||
      (c.id == null && String(x.season) === String(c.season) && String(x.e.episode) === String(c.episode)));
    return { list, at };
  }

  function collapsNav(pl) {
    if (!pl) return null;
    const { list, at } = collapsAt(pl);
    if (at < 0) return null;
    const e = (x) => (x ? ep(x.season, num(x.e.episode), x.e.title || "") : null);
    const { prev, next } = around(list, at);
    return Object.assign({ by: "collaps" }, e(list[at]), { prev: e(prev), next: e(next) });
  }

  const collapsPlaylist = (win) => {
    const app = win.app;
    return app && typeof app.changeEpisode === "function" ? (app.config && app.config.playlist) || app.playlist || null : null;
  };

  // ---- the players -----------------------------------------------------------------------------------------------

  /** The page's next/previous MediaSession handlers, as session.js kept them. */
  const jellyfinSeen = new Map(); // item id -> {at, nav}
  const handlers = (win) => win[Symbol.for("luch.mediasession")] || {};

  function jwInstance(win) {
    if (typeof win.jwplayer !== "function") return null;
    try {
      const p = win.jwplayer();
      return p && typeof p.getPlaylist === "function" ? p : null;
    } catch (e) {
      return null;
    }
  }

  function videojsPlayers(win) {
    const vj = win.videojs;
    if (!vj || typeof vj.getPlayers !== "function") return [];
    const all = vj.getPlayers() || {};
    return Object.keys(all).map((k) => all[k]).filter(Boolean);
  }

  function videojsList(p) {
    if (typeof p.getPlaylist === "function") {
      const pl = p.getPlaylist() || {};
      return { list: pl.list || pl.items || [], at: pl.currentIndex != null ? pl.currentIndex : -1, v6: true };
    }
    if (typeof p.playlist === "function") {
      return { list: p.playlist() || [], at: typeof p.playlist.currentItem === "function" ? p.playlist.currentItem() : -1, v6: false };
    }
    return null;
  }

  const indexNav = (by, titles, at) => {
    const list = titles.map((t, i) => ep(null, i + 1, t));
    const { prev, next } = around(list, at);
    return Object.assign({ by }, list[at], { prev, next });
  };

  /** Each of them: {id, rank, read(win) → nav | null (or a promise), go(win, to) → kind}. */
  const PLAYERS = [
    {
      id: "playerjs",
      rank: RANK.player,
      read(win) {
        for (const p of playerjsPlayers(win)) {
          const tree = findTree(p);
          const nav = tree && playerjsNav(tree, p.api("playlist_id"));
          if (nav) return nav;
        }
        return null;
      },
      go(win, to) {
        for (const p of playerjsPlayers(win)) {
          const tree = findTree(p);
          const nav = tree && playerjsNav(tree, p.api("playlist_id"));
          const t = nav && nav[to];
          if (!t) continue;
          p.api("find", t.id);
          return "src";
        }
        throw new Error("no such episode");
      },
    },
    {
      id: "collaps",
      rank: RANK.player,
      read: (win) => collapsNav(collapsPlaylist(win)),
      go(win, to) {
        const pl = collapsPlaylist(win);
        const { list, at } = pl ? collapsAt(pl) : { list: [], at: -1 };
        const t = at >= 0 && list[at + (to === "next" ? 1 : -1)];
        if (!t) throw new Error("no such episode");
        win.app.changeEpisode(t.e);
        return "src";
      },
    },
    {
      id: "jwplayer",
      rank: RANK.player,
      read(win) {
        const p = jwInstance(win);
        const list = p ? p.getPlaylist() || [] : [];
        if (list.length < 2) return null;
        return indexNav("jwplayer", list.map((x) => x.title || ""), p.getPlaylistIndex());
      },
      go(win, to) {
        const p = jwInstance(win);
        if (!p) throw new Error("no player");
        if (to === "next") p.playlistNext();
        else p.playlistPrev();
        return "src";
      },
    },
    {
      id: "videojs",
      rank: RANK.player,
      read(win) {
        for (const p of videojsPlayers(win)) {
          const l = videojsList(p);
          if (l && l.list.length > 1 && l.at >= 0) return indexNav("videojs", l.list.map((x) => (x && (x.name || x.title)) || ""), l.at);
        }
        return null;
      },
      go(win, to) {
        for (const p of videojsPlayers(win)) {
          const l = videojsList(p);
          if (!l || l.list.length < 2) continue;
          if (l.v6) to === "next" ? p.loadNextItem() : p.loadPreviousItem();
          else to === "next" ? p.playlist.next() : p.playlist.previous();
          return "src";
        }
        throw new Error("no player");
      },
    },
    {
      id: "youtube",
      rank: RANK.site,
      read(win) {
        if (!/(^|\.)youtube\.com$/.test((win.location && win.location.hostname) || "")) return null;
        const mp = win.document.getElementById("movie_player");
        const list = mp && typeof mp.getPlaylist === "function" ? mp.getPlaylist() : null;
        if (!Array.isArray(list) || list.length < 2) return null;
        const at = mp.getPlaylistIndex();
        const data = (typeof mp.getVideoData === "function" && mp.getVideoData()) || {};
        return Object.assign({ by: "youtube" }, ep(null, at + 1, data.title || ""),
          { prev: at > 0 ? {} : null, next: at < list.length - 1 ? {} : null });
      },
      go(win, to) {
        const mp = win.document.getElementById("movie_player");
        if (!mp) throw new Error("no player");
        if (to === "next") mp.nextVideo();
        else mp.previousVideo();
        return "page";
      },
    },
    {
      id: "jellyfin",
      rank: RANK.site,
      async read(win) {
        const api = win.ApiClient;
        if (!api || typeof api.getItem !== "function") return null;
        const ids = Array.from(win.document.querySelectorAll("video"))
          .map((v) => (String(v.currentSrc || v.src || "").match(/\/videos\/([0-9a-f]{32})\//i) || [])[1]).filter(Boolean);
        if (!ids.length) return null;
        // Asked of the server once per episode playing, not on every read of the nav (every few seconds).
        const hit = jellyfinSeen.get(ids[0]);
        if (hit && Date.now() - hit.at < 600000) return hit.nav;
        const user = typeof api.getCurrentUserId === "function" ? api.getCurrentUserId() : undefined;
        const item = await api.getItem(user, ids[0]);
        if (!item || item.Type !== "Episode" || !item.SeriesId) return null;
        const r = await api.getEpisodes(item.SeriesId, { userId: user, UserId: user, AdjacentTo: item.Id, Fields: "" });
        const items = (r && r.Items) || [];
        const at = items.findIndex((x) => x.Id === item.Id);
        const e = (x) => (x ? ep(x.ParentIndexNumber, x.IndexNumber, x.Name || "") : null);
        const { prev, next } = around(items, at);
        const nav = Object.assign({ by: "jellyfin", show: item.SeriesName || undefined }, e(item), { prev: e(prev), next: e(next) });
        jellyfinSeen.set(ids[0], { at: Date.now(), nav });
        return nav;
      },
      go(win, to) {
        // Its own player switches through the MediaSession handlers it sets (jellyfin-web mediaSessionSubscriber).
        const h = handlers(win)[to === "next" ? "nexttrack" : "previoustrack"];
        if (!h) throw new Error("no handler");
        h({ action: to === "next" ? "nexttrack" : "previoustrack" });
        return "src";
      },
    },
    {
      id: "mediasession",
      rank: RANK.mediasession,
      read(win) {
        const h = handlers(win);
        if (!h.nexttrack && !h.previoustrack) return null;
        const meta = (win.navigator.mediaSession && win.navigator.mediaSession.metadata) || {};
        const nav = { by: "mediasession", prev: h.previoustrack ? {} : null, next: h.nexttrack ? {} : null };
        if (meta.title) nav.title = String(meta.title);
        if (meta.album) nav.show = String(meta.album);
        return nav;
      },
      go(win, to) {
        const action = to === "next" ? "nexttrack" : "previoustrack";
        const h = handlers(win)[action];
        if (!h) throw new Error("no handler");
        h({ action });
        return "src";
      },
    },
  ];

  /** What every player of the page finds: [{id, rank, nav}]. */
  async function readAll(win) {
    const out = [];
    for (const p of PLAYERS) {
      try {
        const nav = await p.read(win);
        if (nav && (nav.next || nav.prev)) out.push({ id: p.id, rank: p.rank, nav: JSON.parse(JSON.stringify(nav)) });
      } catch (e) {
        // a player that is not what it looked like
      }
    }
    return out;
  }

  async function go(win, id, to) {
    const p = PLAYERS.find((x) => x.id === id);
    if (!p) throw new Error("unknown player");
    return p.go(win, to === "prev" ? "prev" : "next");
  }

  /** What the background calls, under a symbol, once: read() → [{id, nav}], go(id, to) → the kind of change. */
  function expose(win) {
    const key = Symbol.for("luch.page");
    if (win[key]) return;
    Object.defineProperty(win, key, {
      value: Object.freeze({
        read: () => readAll(win),
        // {ok, kind} or {ok: false, error}: a throw would reach the background as nothing at all.
        go: async (id, to) => {
          try {
            return { ok: true, kind: String(await go(win, String(id), to)) };
          } catch (e) {
            return { ok: false, error: String((e && e.message) || e).slice(0, 300) };
          }
        },
      }),
    });
  }

  const api = { playerjsNav, collapsNav, findTree, readAll, go, expose, PLAYERS };
  // In a page `module` may be the site's own: only where there is no window (the tests, in Node) is it ours.
  if (typeof window === "undefined") module.exports = api;
  else expose(window);
})();
