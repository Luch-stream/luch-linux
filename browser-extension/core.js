// SPDX-License-Identifier: GPL-3.0-or-later
// The extension's decisions, without the browser: what a link is, which one to cast, whether the TV can fetch it
// itself or this computer has to pass it on. Loaded by the background (importScripts / background.scripts) and by
// the tests under Node.
(function (root) {
  "use strict";

  const MIME = {
    hls: "application/vnd.apple.mpegurl",
    dash: "application/dash+xml",
  };

  const FILE_TYPES = {
    mp4: "video/mp4", m4v: "video/mp4", mov: "video/mp4", webm: "video/webm", mkv: "video/x-matroska",
    ts: "video/mp2t", mp3: "audio/mpeg", m4a: "audio/mp4", aac: "audio/aac", ogg: "audio/ogg", oga: "audio/ogg",
    opus: "audio/ogg", flac: "audio/flac", wav: "audio/wav",
  };

  function pathOf(url) {
    try {
      return new URL(url).pathname.toLowerCase();
    } catch (e) {
      return "";
    }
  }

  function extension(url) {
    const p = pathOf(url);
    const dot = p.lastIndexOf(".");
    return dot > p.lastIndexOf("/") ? p.slice(dot + 1) : "";
  }

  /** "hls", "dash", "file" or null: what a link (and the Content-Type it came with, if known) is. */
  function kindOf(url, contentType) {
    if (!/^https?:/i.test(url || "")) return null;
    const c = (contentType || "").toLowerCase().split(";")[0].trim();
    const ext = extension(url);
    // A link named like a playlist that answered with a page or a document is something else (Dailymotion's ad
    // schedule, VMAP XML, behind a ".m3u8").
    if (/^(text\/html|application\/(xml|json)|text\/xml)/.test(c)) return null;
    if (c.includes("mpegurl") || ext === "m3u8") return "hls";
    if (c === "application/dash+xml" || ext === "mpd") return "dash";
    if (FILE_TYPES[ext] || /^(video|audio)\//.test(c)) return "file";
    return null;
  }

  /** The MIME type to tell the receiver for a link, "" when the receiver had better sniff it. */
  function mimeOf(url, kind, contentType) {
    if (kind === "hls" || kind === "dash") return MIME[kind];
    const c = (contentType || "").toLowerCase().split(";")[0].trim();
    if (/^(video|audio)\//.test(c)) return c;
    return FILE_TYPES[extension(url)] || "";
  }

  /**
   * Hosts the TV cannot be expected to reach on its own: loopback, link-local, private and CGNAT addresses,
   * names without a dot and names under the local suffixes networks use (a company's intranet behind a VPN).
   */
  function isPrivateHost(host) {
    let h = (host || "").toLowerCase().replace(/^\[|\]$/g, "");
    if (!h) return true;
    if (h === "localhost" || !h.includes(".") && !h.includes(":")) return true;
    if (/\.(local|lan|home|internal|intranet|corp|home\.arpa|localdomain|test)$/.test(h)) return true;
    const v4 = h.match(/^(\d+)\.(\d+)\.(\d+)\.(\d+)$/);
    if (v4) {
      const [a, b] = [Number(v4[1]), Number(v4[2])];
      return a === 10 || a === 127 || a === 0 || (a === 169 && b === 254) || (a === 172 && b >= 16 && b <= 31)
        || (a === 192 && b === 168) || (a === 100 && b >= 64 && b <= 127);
    }
    if (h.includes(":")) return h === "::1" || /^f[cd]/.test(h) || /^fe[89ab]/.test(h);
    return false;
  }

  function hostOf(url) {
    try {
      return new URL(url).hostname;
    } catch (e) {
      return "";
    }
  }

  /**
   * How a link gets to the TV: "direct" (the TV fetches it itself), "browser" (this browser fetches it and the host
   * passes the bytes on, so the browser's proxy or VPN extension, its cookies and its certificates apply) or "sender"
   * (the sender app fetches it with this computer's own network). A private host goes through the browser, which is
   * what reached the page. `prefer` is the person's choice for every site ("auto", "browser", "always" for this
   * computer, "never" for the TV itself), `site` theirs for this site, which wins.
   */
  function chooseVia(mediaUrl, prefer, site) {
    const p = site && site !== "auto" ? site : prefer;
    if (p === "browser") return "browser";
    if (p === "always") return "sender";
    if (p === "never") return "direct";
    return isPrivateHost(hostOf(mediaUrl)) ? "browser" : "direct";
  }

  /**
   * A piece of a stream rather than a whole file: an HLS or DASH segment (`.ts`, `.m4s`, `segment.mp4`, `init.mp4`,
   * `seg-12-v1.mp4`, `chunk_3.mp4`, `frag5.mp4`), or a byte range a player asks for in the link itself
   * (`?bytes=0-6938`, `&range=100-200`). Casting one would play a second or two.
   */
  function isSegment(url) {
    const p = pathOf(url);
    if (/\.(ts|m4s|aac|m4f|cmfv|cmfa)$/.test(p)) return true;
    const name = p.slice(p.lastIndexOf("/") + 1);
    if (/^(init|segment|seg|chunk|frag|fragment)([-_.]?\d+)?([-_.][^/]*)?\.(mp4|m4v|m4a|webm)$/.test(name)) return true;
    if (/(^|[-_])(seg|segment|chunk|frag|fragment)[-_]?\d+[^/]*\.(mp4|m4v|m4a|webm)$/.test(name)) return true;
    try {
      const q = new URL(url).searchParams;
      // CMCD: the data a DASH or HLS player adds to every piece it asks for (CTA-5004).
      return ["bytes", "range"].some((k) => /^\d+-\d*$/.test(q.get(k) || "")) || q.has("CMCD");
    } catch (e) {
      return false;
    }
  }

  /** The link's origin and folder: "https://cdn.example/a/b/" for "https://cdn.example/a/b/c.mp4?x". */
  function dirOf(url) {
    try {
      const u = new URL(url);
      return u.origin + u.pathname.slice(0, u.pathname.lastIndexOf("/") + 1);
    } catch (e) {
      return "";
    }
  }

  /**
   * A YouTube video's link in the form both senders open in the TV's own YouTube app, from a watch, shorts, embed
   * or youtu.be page; null for anything else. The site hides its streams from a page's video element.
   */
  function youtubeLink(pageUrl) {
    let u;
    try {
      u = new URL(pageUrl);
    } catch (e) {
      return null;
    }
    const host = u.hostname.replace(/^(www|m|music)\./, "");
    const parts = u.pathname.split("/").filter(Boolean);
    let id = null;
    if (host === "youtu.be") id = parts[0];
    else if (host === "youtube.com" || host === "youtube-nocookie.com") {
      if (parts[0] === "watch") id = u.searchParams.get("v");
      else if (["embed", "shorts", "live", "v"].includes(parts[0])) id = parts[1];
    }
    return id && /^[\w-]{6,20}$/.test(id) ? `https://www.youtube.com/watch?v=${id}` : null;
  }

  /**
   * What to cast for a <video>: its own link when it has one (not a blob: of a page's own player), else what the
   * page fetched for it: an HLS playlist (a master one first), then DASH when the receiver plays it (`dash`: a Luch
   * receiver with Media3, a Chromecast), then a plain file, and DASH last for a receiver that does not. `video` is {currentSrc, src, sources: [{src, type}], audio}; `seen` the
   * media links the page loaded, oldest first: [{url, kind, type, frameId}]. What the video's own frame loaded wins
   * over other frames' (an ad's player in another iframe); pieces of streams never count as files, nor sounds for a
   * video (a site's interface beeps). Returns {url, kind, mime} or null.
   */
  function pickSource(video, seen, frameId, dash) {
    const own = [video && video.currentSrc, video && video.src]
      .concat(((video && video.sources) || []).map((s) => s.src))
      .filter((u) => kindOf(u));
    if (own.length) {
      const url = own[0];
      const type = ((video.sources || []).find((s) => s.src === url) || {}).type;
      const kind = kindOf(url, type);
      return { url, kind, mime: mimeOf(url, kind, type) };
    }
    let list = (seen || []).filter((s) => s && s.kind);
    if (frameId != null && list.some((s) => s.frameId === frameId)) list = list.filter((s) => s.frameId === frameId);
    const hls = list.filter((s) => s.kind === "hls");
    if (hls.length) {
      // A subtitle or sound-only rendition's playlist is never the one to cast.
      const name = (s) => pathOf(s.url).slice(pathOf(s.url).lastIndexOf("/") + 1);
      const whole = hls.filter((s) => !/sub|caption|audio/i.test(name(s)));
      const master = hls.find((s) => /master|index|playlist|manifest/i.test(pathOf(s.url))) || whole[0] || hls[0];
      return { url: master.url, kind: "hls", mime: MIME.hls };
    }
    const isVideo = !(video && video.audio);
    // A file next to a playlist the page loaded, or in a folder under it, is one of its pieces, whatever its name (a
    // live DASH stream's "…_001236492.mp4", a DASH track's "v/3_0171f8/v2.mp4").
    const dirs = list.filter((s) => s.kind !== "file").map((s) => dirOf(s.url)).filter((d) => !/^[^/]+\/\/[^/]+\/$/.test(d));
    const files = list.filter((s) => s.kind === "file" && !isSegment(s.url) && !dirs.some((d) => dirOf(s.url).startsWith(d))
      && !(isVideo && /^audio\//.test(mimeOf(s.url, "file", s.type))));
    const manifests = list.filter((s) => s.kind === "dash");
    const manifest = manifests.length && { url: manifests[manifests.length - 1].url, kind: "dash", mime: MIME.dash };
    if (manifest && dash) return manifest;
    if (files.length) {
      const f = files[files.length - 1];
      return { url: f.url, kind: "file", mime: mimeOf(f.url, "file", f.type) };
    }
    return manifest || null;
  }

  /**
   * Every <video> and <audio> under `root`, also inside shadow roots: players built as web components keep theirs
   * there (VK's). `shadowOf(el)` reaches closed roots where the browser lets an extension do so.
   */
  function mediaElements(root, shadowOf) {
    const out = [];
    const walk = (r) => {
      for (const el of r.querySelectorAll("*")) {
        if (el.tagName === "VIDEO" || el.tagName === "AUDIO") out.push(el);
        const sr = el.shadowRoot || (shadowOf && shadowOf(el));
        if (sr) walk(sr);
      }
    };
    walk(root);
    return out;
  }

  /**
   * Which video "send this page's video" means, among [{area, playing, muted}] (one per frame, or per video): one
   * playing with its sound first (what the person watches; a muted one playing by itself is a site's teaser or an
   * ad), then the biggest. Videos smaller than a thumbnail never count. Returns the index, or -1.
   */
  function chooseVideo(list) {
    let best = -1;
    const score = (c) => [c.playing && !c.muted ? 1 : 0, c.area];
    (list || []).forEach((c, i) => {
      if (!c || !(c.area >= 160 * 90)) return;
      if (best < 0) return (best = i);
      const [a, b] = [score(c), score(list[best])];
      if (a[0] > b[0] || (a[0] === b[0] && a[1] > b[1])) best = i;
    });
    return best;
  }

  /**
   * The Cast options for luchd (docs/dbus.md). The page's cookies (the site's login) go when this computer relays
   * the link, where they stay on it, or to a TV the person trusts with them (`trusted`: their own TV at home);
   * never to any other TV, and not at all when the browser fetches the link itself.
   */
  function castOptions(o) {
    const out = {
      title: (o.title || "").slice(0, 200),
      start: Math.max(0, Math.floor((o.currentTime || 0) * 10) / 10),
      via: o.via,
    };
    if (o.mime) out.mime = o.mime;
    if (o.playbackRate && o.playbackRate !== 1) out.rate = o.playbackRate;
    if (o.paused) out.paused = true;
    if (o.tabPage) out.page = o.tabPage;
    if (o.poster && /^https?:/.test(o.poster)) out.poster = o.poster;
    const headers = {};
    if (o.pageUrl && /^https?:/.test(o.pageUrl)) {
      headers.Referer = o.pageUrl;
      try {
        headers.Origin = new URL(o.pageUrl).origin;
      } catch (e) {
        // no origin
      }
    }
    if (o.userAgent) headers["User-Agent"] = o.userAgent;
    // Through the browser the cookies are the browser's own, and never leave it.
    if (o.cookie && (o.via === "sender" || (o.trusted && o.via === "direct"))) headers.Cookie = o.cookie;
    out.headers = headers;
    const subs = (o.subs || []).filter((s) => /^https?:/.test(s));
    if (subs.length) out.subs = subs;
    return out;
  }

  // The speeds the TV plays (PROTOCOL.md 4b: 0.25 to 4) and how many sites keep theirs.
  const RATE_MIN = 0.25, RATE_MAX = 4, RATE_SITES = 200;
  const isRate = (r) => typeof r === "number" && Number.isFinite(r) && r >= RATE_MIN && r <= RATE_MAX;

  /**
   * The speed the person chose on a site (`site`: the tab's host), remembered for its next cast: a new object, the
   * site newest, at most 200 sites (the oldest go); 1× forgets the site. Anything else changes nothing.
   */
  function rememberRate(rates, site, rate) {
    if (!site || !isRate(rate)) return rates;
    rate = Math.round(rate * 1000) / 1000; // a receiver's float32 (1.100000023841858) is 1.1
    const out = {};
    for (const [k, v] of Object.entries(rates || {})) if (k !== site && isRate(v)) out[k] = v;
    if (rate !== 1) out[site] = rate;
    const keys = Object.keys(out);
    for (const k of keys.slice(0, Math.max(0, keys.length - RATE_SITES))) delete out[k];
    return out;
  }

  /**
   * A cast's speed: the page's own when it is not 1× (the person set it there; held to 0.25–4, as the TV would),
   * else the site's remembered one. A page's 1× is its default too, so it cannot tell a 1× chosen from none.
   */
  function rateFor(rates, site, pageRate) {
    if (typeof pageRate === "number" && Number.isFinite(pageRate) && pageRate > 0 && pageRate !== 1) {
      return Math.min(RATE_MAX, Math.max(RATE_MIN, pageRate));
    }
    const r = rates && site ? rates[site] : undefined;
    return isRate(r) ? r : 1;
  }

  /**
   * Why there is nothing to cast for a video: "not_started" (it has no source yet, or the page loaded nothing: an
   * iframe player waiting for its first click, an ad first), "pieces" (the page loaded pieces of a stream but no
   * playlist for them: Bilibili's player puts its DASH together from data in the page), else "hidden".
   */
  function whyNoSource(video, seenCount, piecesCount) {
    if (piecesCount > 0 && !seenCount) return "pieces";
    if (!(video && video.currentSrc) || !seenCount) return "not_started";
    return "hidden";
  }

  /** The language of the words: Russian or Ukrainian when `lang` is (a locale such as "uk-UA"), else English. */
  function langOf(lang) {
    const l = String(lang || "").slice(0, 2).toLowerCase();
    return l === "ru" || l === "uk" ? l : "en";
  }

  const NO_SOURCE = {
    en: {
      not_started: "The video has not loaded yet (or an ad plays first): start it on the page, then send it again",
      pieces: "This player builds its video from pieces with no playlist the TV could use: it cannot be sent",
      hidden: "no link to this video (it may be protected)",
    },
    ru: {
      not_started: "Видео ещё не загрузилось (или идёт реклама): запустите его на странице и нажмите снова",
      pieces: "Этот плеер собирает видео из кусков без плейлиста, который мог бы открыть ТВ: показать его нельзя",
      hidden: "Ссылки на это видео нет (возможно, оно защищено)",
    },
    uk: {
      not_started: "Відео ще не завантажилося (або спершу йде реклама): запустіть його на сторінці й натисніть знову",
      pieces: "Цей плеєр складає відео з частин без плейлиста, який міг би відкрити телевізор: показати його не вийде",
      hidden: "Посилання на це відео немає (можливо, воно захищене)",
    },
  };

  function noSourceText(why, lang) {
    return NO_SOURCE[langOf(lang)][why];
  }

  /**
   * Whether a receiver plays DASH, from the MIME types its welcome listed (`media_types`): true, false, or null when
   * its sender has not talked to it yet.
   */
  function playsDash(receiver) {
    const types = receiver && receiver.media_types;
    return Array.isArray(types) ? types.includes(MIME.dash) : null;
  }

  /**
   * The way to try next after the receiver could not play a cast, or null: the browser first (it reached the page),
   * then this computer's own network (the browser's way itself may fail: the browser closing, a fetch it refuses).
   * Each way once; `tried` lists those already used, the first one included.
   */
  function retryVia(tried, state) {
    if (!state || !(state.state === "error" || state.code === "bad_link")) return null;
    return ["browser", "sender"].find((v) => !(tried || []).includes(v)) || null;
  }

  /** A cast the receiver refused at once, as a state for retryVia: its own check found no such host (`bad_link`). */
  function refusal(message) {
    return /bad_link/.test(message || "") ? { state: "error", code: "bad_link" } : null;
  }

  // ---- the browser's own fetch for the host (via "browser"), README "The host's messages" ----

  /** Raw bytes in one `body` message: 256 KB, a third more as base64, well under what a host takes in one. */
  const CHUNK = 256 * 1024;
  /** Each `more` lets the extension send this much again; it starts with two of them. */
  const WINDOW = 4 * 1024 * 1024;
  const PASSED_BACK = ["content-type", "content-length", "content-range", "accept-ranges", "last-modified", "etag"];

  /**
   * The headers of a fetched answer the host passes on to the TV. The browser has unpacked a gzipped body by then, so
   * the length it came with is not the one of what the host gets, and is left out.
   */
  function passedBack(headers) {
    const out = {};
    const get = (k) => (typeof headers.get === "function" ? headers.get(k) : headers[k]);
    const packed = !/^(|identity)$/i.test((get("content-encoding") || "").trim());
    for (const k of PASSED_BACK) {
      const v = get(k);
      if (v != null && !(packed && k === "content-length")) out[k] = String(v);
    }
    return out;
  }

  function toBase64(bytes) {
    if (typeof bytes.toBase64 === "function") return bytes.toBase64();
    let s = "";
    for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    return btoa(s);
  }

  /**
   * Passes a body on as it comes (`reader`: a ReadableStream's), in pieces of at most CHUNK bytes to `send`. What is
   * read is sent once it fills a piece, or when the stream pauses for `idleMs` (a live stream's slow trickle), or at
   * its end. It never sends more than `credit` allows: `credit.left` bytes, and `credit.wait()` until the host gives
   * more (false: it went, stop). Resolves when the body has all been sent, or false when stopped.
   */
  async function pump(reader, send, credit, idleMs = 100) {
    let held = [], size = 0;
    const flush = async () => {
      while (size > 0) {
        while (credit.left <= 0) if (!(await credit.wait())) return false;
        const n = Math.min(size, CHUNK, credit.left);
        const out = new Uint8Array(n);
        let at = 0;
        while (at < n) {
          const b = held[0];
          const take = Math.min(b.length, n - at);
          out.set(b.subarray(0, take), at);
          at += take;
          if (take === b.length) held.shift();
          else held[0] = b.subarray(take);
        }
        size -= n;
        credit.left -= n;
        send(out);
      }
      return true;
    };
    let next = reader.read();
    for (;;) {
      let r = null;
      if (size > 0) {
        let timer;
        const idle = new Promise((res) => (timer = setTimeout(() => res(null), idleMs)));
        r = await Promise.race([next, idle]);
        clearTimeout(timer);
        if (r === null) {
          if (!(await flush())) return false;
          continue;
        }
      } else {
        r = await next;
      }
      if (r.done) return flush();
      next = reader.read();
      if (r.value && r.value.length) {
        held.push(r.value);
        size += r.value.length;
      }
      if (size >= CHUNK && !(await flush())) return false;
    }
  }

  function clock(s) {
    s = Math.max(0, Math.floor(s || 0));
    const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, sec = s % 60;
    const two = (n) => String(n).padStart(2, "0");
    return h ? `${h}:${two(m)}:${two(sec)}` : `${m}:${two(sec)}`;
  }

  /** Where playback is now: the receiver's last position moved on by the time since, at its speed. */
  function positionNow(state, receivedAt, now) {
    if (!state || typeof state.pos !== "number") return 0;
    if (state.state !== "playing") return state.pos;
    const p = state.pos + ((now - receivedAt) / 1000) * (state.rate || 1);
    return typeof state.dur === "number" ? Math.min(p, state.dur) : p;
  }

  const QUALITIES = [144, 240, 360, 480, 540, 576, 720, 1080, 1440, 2160, 4320];
  // A quality in a link: "720p", "/720/", "_720.", "-1080-", "=480&": a known height between separators.
  const Q_RE = /(^|[\/_\-.=])(144|240|360|480|540|576|720|1080|1440|2160|4320)(p?)(?=$|[\/_\-.?&=])/i;

  /** The video height a link names, or 0. */
  function qualityOf(url) {
    let path;
    try {
      const u = new URL(url);
      path = u.pathname + u.search;
    } catch (e) {
      return 0;
    }
    const m = path.match(Q_RE);
    return m ? Number(m[2]) : 0;
  }

  /** The same link with another quality in place of the one it names; [] when it names none. */
  function variantLinks(url) {
    const q = qualityOf(url);
    if (!q) return [];
    let u;
    try {
      u = new URL(url);
    } catch (e) {
      return [];
    }
    const path = u.pathname + u.search;
    const m = path.match(Q_RE);
    const at = m.index + m[1].length;
    const out = [];
    for (const other of QUALITIES) {
      if (other === q) continue;
      const replaced = path.slice(0, at) + other + m[3] + path.slice(at + String(q).length + m[3].length);
      out.push({ url: u.origin + replaced, h: other });
    }
    return out;
  }

  /**
   * The cast's sources, best first: the link itself and the variants that answered ([{url, h}]), each with its size
   * (16:9 assumed) so the receiver can pick what its screen shows.
   */
  function sourcesOf(url, mime, found) {
    const all = [{ url, h: qualityOf(url) }].concat(found || []);
    const seen = new Set();
    return all
      .filter((s) => !seen.has(s.url) && seen.add(s.url))
      .sort((a, b) => b.h - a.h)
      .map((s) => {
        const o = { url: s.url };
        if (mime) o.mime = mime;
        if (s.h) {
          o.h = s.h;
          o.w = Math.round((s.h * 16) / 9);
        }
        return o;
      });
  }

  /** "subtitles" for a link the page loaded: WebVTT, SubRip or ASS by its extension or type. */
  function isSubtitle(url, type) {
    const c = (type || "").toLowerCase();
    // A player's preview pictures and chapter marks come as WebVTT too (Mux's storyboard.vtt, JW Player's strips/).
    if (/storyboard|thumbnail|sprite|chapters|preview|\/strips?\//i.test(pathOf(url))) return false;
    return /\.(vtt|srt|ass|ssa)(\?|$)/i.test(pathOf(url)) || c.includes("text/vtt") || c.includes("subrip");
  }

  // ---- the Luch app on this computer (the native host) ----

  /** Where the Luch app comes from, by runtime.getPlatformInfo().os. */
  const DOWNLOADS = {
    win: "https://github.com/Luch-stream/luch-win/releases/latest",
    mac: "https://github.com/Luch-stream/luch-mac/releases/latest",
    linux: "https://github.com/Luch-stream/luch-linux#download",
  };

  /**
   * What is wrong with the Luch app, from the browser's words when it cannot start the host or the host's own:
   * "missing" (no host for this browser: the app is not installed, or was installed before this browser was),
   * "old" (a host that does not allow this copy of the extension: an app older than the store's id), "stopped"
   * (the host is there, the app is not running), or null for anything else.
   */
  function hostProblem(message) {
    const m = String(message || "");
    if (/forbidden|does not have permission|not allowed to use/i.test(m)) return "old";
    if (/host not found|no such native application|is not installed/i.test(m)) return "missing";
    if (/host has exited|not running|went away|failed to start/i.test(m)) return "stopped";
    return null;
  }

  const HOST_TEXT = {
    en: {
      missing: ["Install the Luch app", "To show videos on a TV, this browser needs the free Luch app on this computer.",
        "Already installed? Open Luch once, then restart the browser."],
      old: ["Update the Luch app", "The Luch app on this computer is older than this extension.",
        "Install the new one, open it once, then restart the browser."],
      stopped: ["Open the Luch app", "Luch is installed, but it is not running.", "Open Luch, then press Try again."],
      download: { win: "Download Luch for Windows", mac: "Download Luch for Mac", linux: "Get Luch for Linux" },
      others: "Other systems:", retry: "Try again", toolbar: "the Luch button in the toolbar shows what to do",
    },
    ru: {
      missing: ["Установите программу Luch", "Чтобы показывать видео на ТВ, браузеру нужна бесплатная программа Luch на этом компьютере.",
        "Уже установлена? Откройте Luch один раз и перезапустите браузер."],
      old: ["Обновите программу Luch", "Программа Luch на этом компьютере старее этого расширения.",
        "Установите новую, откройте её один раз и перезапустите браузер."],
      stopped: ["Откройте программу Luch", "Luch установлена, но не запущена.", "Откройте Luch и нажмите «Повторить»."],
      download: { win: "Скачать Luch для Windows", mac: "Скачать Luch для Mac", linux: "Luch для Linux" },
      others: "Другие системы:", retry: "Повторить", toolbar: "кнопка Luch на панели браузера подскажет, что делать",
    },
    uk: {
      missing: ["Встановіть програму Luch", "Щоб показувати відео на ТБ, браузеру потрібна безкоштовна програма Luch на цьому комп’ютері.",
        "Уже встановлена? Відкрийте Luch один раз і перезапустіть браузер."],
      old: ["Оновіть програму Luch", "Програма Luch на цьому комп’ютері старіша за це розширення.",
        "Встановіть нову, відкрийте її один раз і перезапустіть браузер."],
      stopped: ["Відкрийте програму Luch", "Luch встановлено, але не запущено.", "Відкрийте Luch і натисніть «Повторити»."],
      download: { win: "Завантажити Luch для Windows", mac: "Завантажити Luch для Mac", linux: "Luch для Linux" },
      others: "Інші системи:", retry: "Повторити", toolbar: "кнопка Luch на панелі браузера підкаже, що робити",
    },
  };

  /**
   * The words for a hostProblem: {title, text, more, download: {os: label}, others, retry, line} (`line`: one
   * sentence for a note over the page). In `lang`.
   */
  function hostText(problem, lang) {
    const t = HOST_TEXT[langOf(lang)];
    const [title, text, more] = t[problem] || t.missing;
    return { title, text, more, download: t.download, others: t.others, retry: t.retry, line: `${title}: ${t.toolbar}` };
  }

  /** The systems to offer the app for: this one first (when it is one of them), then the others. */
  function downloadsFor(os) {
    const all = Object.keys(DOWNLOADS);
    return all.includes(os) ? [os].concat(all.filter((o) => o !== os)) : all;
  }

  /**
   * A TV's volume and battery as the host says them ({text: "🔊 35% · 🔋 80%", volume, muted, battery, charging};
   * PROTOCOL.md 4e): the text shown next to its name, empty when it told none.
   */
  function levelsText(levels) {
    return levels && typeof levels.text === "string" ? levels.text : "";
  }

  /**
   * The list with the TVs' levels as the host's `levels` answer or event says them now (`tvs`: [{id, levels}]); TVs
   * it does not list are passed over.
   */
  function withLevels(list, tvs) {
    const now = new Map((tvs || []).map((t) => [t.id, t.levels]));
    if (!list.some((r) => now.has(r.id))) return list;
    return list.map((r) => (now.has(r.id) ? Object.assign({}, r, { levels: now.get(r.id) }) : r));
  }


  // ---- a TV that did not open its player (PROTOCOL.md 4, "When the screen does not come up") ----

  /** How long after the cast an older receiver, which never says screen_not_shown, has to show any state. */
  const SCREEN_WAIT_MS = 10000;
  const SCREEN_TEXT = {
    en: {
      waiting: "The TV did not open the player. Open Luch on the TV and the show opens (it waits a minute). To have it open by itself: Luch's settings on the TV, \"Open shows by itself\".",
      nobody: "Nobody opened the show on the TV",
      silent: "The TV did not open the player: open Luch on the TV",
      dropped: "The TV did not open the player: open Luch on the TV and send the video again",
    },
    ru: {
      waiting: "ТВ не открыл плеер. Откройте Луч на ТВ: показ откроется сам (ждёт минуту). Чтобы открывалось без этого: на ТВ Луч → Настройки → «Открывать показ самому».",
      nobody: "Никто не открыл показ на ТВ",
      silent: "ТВ не открыл плеер: откройте Луч на ТВ",
      dropped: "ТВ не открыл плеер: откройте Луч на ТВ и отправьте видео снова",
    },
    uk: {
      waiting: "ТБ не відкрив плеєр. Відкрийте Luch на ТБ: показ відкриється сам (чекає хвилину). Щоб відкривалося без цього: на ТБ Luch → Налаштування → «Відкривати показ самому».",
      nobody: "Ніхто не відкрив показ на ТБ",
      silent: "ТБ не відкрив плеєр: відкрийте Luch на ТБ",
      dropped: "ТБ не відкрив плеєр: відкрийте Luch на ТБ і надішліть відео знову",
    },
  };

  /**
   * What to tell the person about the TV's screen, or null: the host's `state` for the cast (null or {} while the TV
   * has said nothing), `waitedMs` since the cast was answered, and `error`, a cast the host failed (an older host
   * fails it on screen_not_shown). The waiting state's text stays until the TV's own states come (its late start).
   */
  function screenNote(state, waitedMs, lang, error) {
    const t = SCREEN_TEXT[langOf(lang)];
    // That host has given the show up: nothing will open by itself.
    if (error !== undefined) return /screen_not_shown/.test(error || "") ? t.dropped : null;
    if (state && state.reason === "screen_not_shown") return state.state === "stopped" ? t.nobody : t.waiting;
    if (state && state.state) return null;
    return waitedMs >= SCREEN_WAIT_MS ? t.silent : null;
  }

  /**
   * What a cast the host took does to the page's cast `c`: another video starts a cast of its own ("start"); the same
   * video (the next episode in the same player, a cast again) keeps its panel but is a new cast to the TV ("rearm"):
   * the last show's state is forgotten, so an older TV's silence is noticed again from `now`. A state the background
   * told under this cast's `seq` (come after the host's answer, before the answer reached this page: the host's word
   * that the TV waits for its screen, a cast that starts paused, which the TV says only once) is this cast's and stays;
   * one under another seq or none is the previous episode's (its late "ended" or "paused") and goes.
   */
  function castAnswered(c, video, now, seq) {
    if (!c || c.video !== video) return "start";
    if (!(c.state && seq !== undefined && c.seq === seq)) {
      c.state = null;
      c.at = now;
    }
    c.seq = seq;
    return "rearm";
  }

  /**
   * Whether a state that comes while the host has a re-cast (sent, not yet answered) is the new cast's: the host's
   * waiting for the TV's screen, the TV's loading, or paused where the cast was asked to start (`start`, s; a cast
   * that starts paused, which the TV says only once). Anything else then (paused elsewhere, ended, an error, the
   * periodic playing, whose next comes within 5 s) is the previous media's: the TV sends the new one's states only
   * after media_ready, but they may reach the browser before the host's answer, behind the last episode's late ones.
   */
  function inFlightState(state, start) {
    if (!state) return false;
    if (state.reason === "screen_not_shown" || state.state === "loading") return true;
    return state.state === "paused" && Math.abs((Number(state.pos) || 0) - (Number(start) || 0)) <= 2;
  }

  /**
   * Where this computer's own show on a TV may move (PROTOCOL.md 4p; the host's "move" on a receiver's row, luchd's
   * Devices entries): [{id, label, enabled}] in luchd's order with its words, a greyed one's label saying why.
   */
  function moveTargets(move, reasons = {}) {
    if (!Array.isArray(move)) return [];
    const label = (m) => {
      const said = typeof m.reason === "string" ? reasons[m.reason] : undefined;
      const suffix = ` \u2014 ${m.reason}`;
      return said && m.label.endsWith(suffix) ? `${m.label.slice(0, -suffix.length)} \u2014 ${said}` : m.label;
    };
    return move
      .filter((m) => m && typeof m.id === "string" && m.id && typeof m.label === "string" && m.label)
      .map((m) => ({ id: m.id, label: label(m), enabled: m.enabled === true }));
  }

  /**
   * The toolbar's mark: Luch's tray mark (luch-linux assets/transports, luch-parity spec/icons.json) for what the
   * casts are doing (`states`: each cast's last state from its TV, null before the first), black for a light toolbar,
   * white for a dark one. Paused when every cast is paused; the extension knows no other state.
   */
  function trayIcon(states, dark) {
    const id = states.length === 0 ? "tray-idle"
      : states.every((s) => s && s.state === "paused") ? "tray-paused" : "tray-showing";
    const ink = dark ? "white" : "template";
    return { id, path: { 16: `icons/${id}-${ink}-16.png`, 32: `icons/${id}-${ink}-32.png` } };
  }

  const api = { trayIcon, langOf, levelsText, withLevels, moveTargets, whyNoSource, noSourceText, playsDash, youtubeLink, isSegment, mediaElements, chooseVideo, qualityOf, variantLinks, sourcesOf, isSubtitle, kindOf, mimeOf, isPrivateHost, chooseVia, pickSource, castOptions, rememberRate, rateFor, retryVia, refusal, clock,
    positionNow, passedBack, toBase64, pump, hostProblem, hostText, downloadsFor, screenNote, castAnswered, inFlightState, SCREEN_WAIT_MS, CHUNK, WINDOW, MIME, DOWNLOADS };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else root.LuchCore = api;
})(typeof self !== "undefined" ? self : this);
