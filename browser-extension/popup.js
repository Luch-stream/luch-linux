// SPDX-License-Identifier: GPL-3.0-or-later
// The toolbar popup: which TV to cast to, how links travel, and "send this page's video".
"use strict";
const B = typeof browser !== "undefined" ? browser : chrome;
const T = {
  ru: { wait: "Ищу приёмники…", none: "Приёмников Луча не найдено", cast: "Показать видео этой страницы",
      auto: "Ссылки: ТВ сам, если сможет, иначе через браузер", browser: "Ссылки: всегда через браузер",
      always: "Ссылки: всегда через этот компьютер", never: "Ссылки: всегда ТВ сам",
      site: "На этом сайте: как для всех", trust: "мой ТВ: можно передавать вход на сайты (cookies)",
      access: "Луч не видит видео на сайтах: ему не дали к ним доступ.", allow: "Дать Лучу доступ ко всем сайтам",
      moveTo: "Перенести на:", moving: "Переношу…", reasons: {"does not play videos": "не играет видео", "cannot show this screen": "не может показать этот экран", "cannot play this sound": "не может играть этот звук"} },
  uk: { wait: "Шукаю приймачі…", none: "Приймачів Luch не знайдено", cast: "Показати відео цієї сторінки",
      auto: "Посилання: ТБ сам, якщо зможе, інакше через браузер", browser: "Посилання: завжди через браузер",
      always: "Посилання: завжди через цей комп’ютер", never: "Посилання: завжди ТБ сам",
      site: "На цьому сайті: як для всіх", trust: "мій ТБ: можна передавати вхід на сайти (cookies)",
      access: "Luch не бачить відео на сайтах: йому не дали доступу до них.", allow: "Дозволити Luch на всіх сайтах",
      moveTo: "Перенести на:", moving: "Переношу…", reasons: {"does not play videos": "не відтворює відео", "cannot show this screen": "не може показати цей екран", "cannot play this sound": "не може відтворити цей звук"} },
  en: { wait: "Looking for receivers…", none: "No Luch receivers found", cast: "Send this page's video",
      auto: "Links: the TV itself when it can, else through the browser", browser: "Links: always through the browser",
      always: "Links: always through this computer", never: "Links: always the TV itself",
      site: "On this site: as everywhere", trust: "my TV: it may get my site logins (cookies)",
      access: "Luch cannot see the videos on web pages: it has no access to the sites.", allow: "Allow Luch on all sites",
      moveTo: "Move to:", moving: "Moving…", reasons: {} },
}[LuchCore.langOf(navigator.language)];
const $ = (id) => document.getElementById(id);
const send = (msg) => new Promise((res) => B.runtime.sendMessage(msg, (r) => res(r || { ok: false, error: "no answer" })));

// Whether the browser is dark, for the toolbar's mark (the background's service worker cannot ask).
send({ op: "scheme", dark: matchMedia("(prefers-color-scheme: dark)").matches });

let broken = false; // the app is missing or not running: only what to do about it shows

$("wait").textContent = T.wait;
$("cast").textContent = T.cast;
// How links travel, for every site, and for this one (a company's site behind the browser's VPN, say).
for (const k of ["auto", "browser", "always", "never"]) $("relay").add(new Option(T[k], k));
B.storage.local.get("relay").then(({ relay }) => ($("relay").value = relay || "auto"));
$("relay").onchange = () => B.storage.local.set({ relay: $("relay").value });
B.tabs.query({ active: true, currentWindow: true }).then(async ([tab]) => {
  let host = "";
  try {
    host = new URL(tab.url).hostname;
  } catch (e) {
    return;
  }
  if (!host) return;
  const site = $("site");
  site.hidden = broken;
  site.add(new Option(T.site, ""));
  for (const k of ["browser", "always", "never"]) site.add(new Option(`${host}: ${T[k].replace(/^[^:]*: /, "")}`, k));
  const { relaySites = {} } = await B.storage.local.get("relaySites");
  site.value = relaySites[host] || "";
  site.onchange = async () => {
    const { relaySites: now = {} } = await B.storage.local.get("relaySites");
    if (site.value) now[host] = site.value;
    else delete now[host];
    await B.storage.local.set({ relaySites: now });
  };
});

let chosen = null;
function load() {
  $("err").textContent = "";
  return send({ op: "receivers" }).then((r) => {
    const list = $("list");
    list.innerHTML = "";
    if (!r.ok) {
      if (r.problem) return showProblem(r.problem, r.why);
      $("err").textContent = r.error;
      return;
    }
    broken = false;
    $("cast").hidden = $("relay").hidden = false;
    $("site").hidden = !$("site").options.length;
    if (!r.list.length) {
      list.replaceChildren(small(T.none));
      return;
    }
    showReceivers(r);
    // The TVs' volume and battery: asked now, filled in as each answer comes; the list never waits for them.
    send({ op: "levels" });
  });
}

/**
 * The Luch app is missing, too old or not running: what to do about it in plain words, and where to get it, this
 * system's link first. The settings stay hidden: they mean nothing until the app is there.
 */
async function showProblem(problem, why) {
  broken = true;
  for (const id of ["cast", "relay", "site"]) $(id).hidden = true;
  const t = LuchCore.hostText(problem, navigator.language);
  let os = "";
  try {
    os = (await B.runtime.getPlatformInfo()).os;
  } catch (e) {
    // every system offered alike then
  }
  const box = $("list");
  box.innerHTML = "";
  box.className = "problem";
  const p = (text, tag) => {
    const el = document.createElement("p");
    if (tag) el.appendChild(document.createElement(tag)).textContent = text;
    else el.textContent = text;
    return box.appendChild(el);
  };
  p(t.title, "b");
  p(t.text);
  const link = (o, cls) => {
    const a = document.createElement("a");
    a.href = LuchCore.DOWNLOADS[o];
    a.textContent = cls ? t.download[o] : t.download[o].replace(/^.* /, "");
    if (cls) a.className = cls;
    a.onclick = (e) => {
      e.preventDefault();
      B.tabs.create({ url: a.href });
      window.close();
    };
    return a;
  };
  if (problem !== "stopped") {
    const [first, ...rest] = LuchCore.downloadsFor(os);
    box.appendChild(link(first, "big"));
    const others = p(t.others + " ");
    others.style.color = "#c4c6d0";
    rest.forEach((o, i) => others.append(i ? " · " : "", link(o)));
  }
  p(t.more).style.color = "#c4c6d0";
  if (why) box.title = why; // the browser's own words, for whoever helps
  const again = document.createElement("button");
  again.className = "plain";
  again.textContent = t.retry;
  again.onclick = () => {
    box.className = box.title = "";
    box.replaceChildren(small(T.wait));
    load();
  };
  box.appendChild(again);
}

function showReceivers(r) {
  const list = $("list");
  list.className = "";
  chosen = r.list.some((x) => x.id === r.receiver) ? r.receiver : r.list[0].id;
  const trusted = r.trusted || [];
  for (const rec of r.list) {
    const l = document.createElement("label");
    const i = document.createElement("input");
    i.type = "radio";
    i.name = "rx";
    i.checked = rec.id === chosen;
    i.onchange = () => {
      chosen = rec.id;
      send({ op: "choose", receiver: rec.id });
    };
    const text = document.createElement("span");
    // The TV's volume and battery next to its name (PROTOCOL.md 4e): what is known now, each answer as it comes.
    const lv = small(LuchCore.levelsText(rec.levels));
    lv.className = "levels";
    lv.dataset.receiver = rec.id;
    text.append(rec.name, " ", lv, document.createElement("br"), small(rec.model || ""));
    l.append(i, text);
    list.appendChild(l);
    // Cookies go to a TV only when the person says it is theirs; otherwise a link that needs a login is relayed.
    const t = document.createElement("label");
    t.style.paddingLeft = "28px";
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = trusted.includes(rec.id);
    box.onchange = () => send({ op: "trust", receiver: rec.id, on: box.checked });
    t.append(box, small(T.trust));
    list.appendChild(t);
    // What this computer plays there may go to another TV (PROTOCOL.md 4p): luchd's entries, a greyed one says why.
    const moves = LuchCore.moveTargets(rec.move, T.reasons);
    if (moves.length) {
      const box = document.createElement("div");
      box.className = "move";
      box.append(small(T.moveTo));
      for (const m of moves) {
        const b = document.createElement("button");
        b.className = "plain";
        b.textContent = m.label;
        b.disabled = !m.enabled;
        b.onclick = async () => {
          for (const other of box.querySelectorAll("button")) other.disabled = true;
          $("err").textContent = T.moving;
          const r = await send({ op: "move", receiver: rec.id, to: m.id });
          $("err").textContent = r.ok ? r.words : r.error;
          load().then(() => ($("err").textContent = r.ok ? r.words : r.error));
        };
        box.append(b);
      }
      list.appendChild(box);
    }
  }
  $("cast").disabled = false;
}

/**
 * Without access to the sites (Firefox may leave it off, Chrome lets the person take it back) the extension sees
 * no page's video: one button gives it back.
 */
async function checkAccess() {
  const all = { origins: ["<all_urls>"] };
  if (!B.permissions || (await B.permissions.contains(all).catch(() => true))) return;
  const box = $("access");
  box.hidden = false;
  box.className = "problem";
  const p = document.createElement("p");
  p.textContent = T.access;
  const b = document.createElement("button");
  b.textContent = T.allow;
  b.onclick = () => B.permissions.request(all).then((ok) => ok && (box.hidden = true));
  box.append(p, b);
}

B.runtime.onMessage.addListener((m) => {
  if (!m || m.luch !== "levels" || !Array.isArray(m.tvs)) return;
  for (const t of m.tvs) {
    for (const el of document.querySelectorAll("small.levels")) {
      if (el.dataset.receiver === t.id) el.textContent = LuchCore.levelsText(t.levels);
    }
  }
});

load();
checkAccess();

$("cast").onclick = async () => {
  const [tab] = await B.tabs.query({ active: true, currentWindow: true });
  await send({ op: "choose", receiver: chosen });
  // The background asks every frame of the page which video it has and casts from the right one.
  const r = await send({ op: "castPage", tabId: tab.id, receiver: chosen });
  if (!r.ok) return ($("err").textContent = r.error);
  window.close();
};

function small(text) {
  const el = document.createElement("small");
  el.textContent = text;
  return el;
}
