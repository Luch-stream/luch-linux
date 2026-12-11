// SPDX-License-Identifier: GPL-3.0-or-later
// The store's screenshots (1280×800) and promo tile (440×280), from the real popup and page controls in a
// throwaway Chromium profile, with fake-host.py's made-up receivers ("Living room TV"…) instead of anyone's own.
//
//   node browser-extension/package.js
//   PUPPETEER=/path/to/node_modules/puppeteer node browser-extension/store/tools/shots.js
//
// Needs puppeteer (with its Chrome for Testing: branded Chrome no longer loads unpacked extensions from the command
// line), python3 and ffmpeg (a made-up clip for the page's player). Writes browser-extension/store/screenshots/.
"use strict";
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const http = require("node:http");
const { execFileSync } = require("node:child_process");
const puppeteer = require(process.env.PUPPETEER || "puppeteer");

const EXT = path.resolve(__dirname, "../../dist/chrome");
const OUT = path.resolve(__dirname, "../screenshots");
const ID = "enoggfebgncdlpimolmheljkneecempd";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const WORDS = {
  en: {
    page: { title: "Northern lights over the fjord", by: "A timelapse · 4K · 12 min", site: "Your favourite video site" },
    button: ["One button on every video", "Point at a video, press To TV: the TV plays it itself, in full quality."],
    controls: ["The TV's controls on the page", "Pause, seek, speed, quality, sound and subtitles; the TV's remote works too."],
    pick: ["Your TVs, on your own network", "No account, no ads, no tracking: nothing goes to the developers."],
    setup: ["It says what is missing", "Without the Luch app the popup gives one link for your system."],
    promo: "Web videos on your TV",
  },
  ru: {
    page: { title: "Северное сияние над фьордом", by: "Таймлапс · 4K · 12 мин", site: "Ваш любимый видеосайт" },
    button: ["Одна кнопка на каждом видео", "Наведите на видео и нажмите «На ТВ»: телевизор сам играет его в полном качестве."],
    controls: ["Управление ТВ прямо на странице", "Пауза, перемотка, скорость, качество, звук и субтитры; пульт ТВ тоже работает."],
    pick: ["Ваши ТВ в вашей сети", "Ни учётной записи, ни рекламы, ни слежки: разработчикам ничего не уходит."],
    setup: ["Подскажет, чего не хватает", "Без программы Luch окно даёт одну ссылку для вашей системы."],
    promo: "Видео из браузера — на ТВ",
  },
  uk: {
    page: { title: "Північне сяйво над фіордом", by: "Таймлапс · 4K · 12 хв", site: "Ваш улюблений відеосайт" },
    button: ["Одна кнопка на кожному відео", "Наведіть на відео й натисніть «На ТБ»: телевізор сам відтворює його в повній якості."],
    controls: ["Керування телевізором прямо на сторінці", "Пауза, перемотування, швидкість, якість, звук і субтитри; пульт ТБ теж працює."],
    pick: ["Ваші ТБ у вашій мережі", "Ні облікового запису, ні реклами, ні стеження: розробникам нічого не надходить."],
    setup: ["Підкаже, чого бракує", "Без програми Luch вікно дає одне посилання для вашої системи."],
    promo: "Відео з браузера — на ТБ",
  },
};
const LOCALES = { en: "en-US", ru: "ru-RU", uk: "uk-UA" };

function demoPage(w) {
  return `<!doctype html><html lang="${Object.keys(WORDS).find((k) => WORDS[k] === w)}"><head><meta charset="utf-8"><title>${w.page.title}</title><style>
    body{margin:0;background:#0f1115;color:#e8e8ec;font:15px/1.5 system-ui,sans-serif}
    header{display:flex;align-items:center;gap:12px;padding:14px 32px;background:#171a21;border-bottom:1px solid #252a33}
    header b{font-size:18px;color:#8ab4f8} header span{color:#9aa0aa}
    main{max-width:960px;margin:24px auto;padding:0 16px}
    video{width:100%;aspect-ratio:16/9;background:#000;border-radius:10px;display:block}
    h1{font-size:22px;margin:16px 0 4px} p{margin:0;color:#9aa0aa}
  </style></head><body><header><b>▶ ${w.page.site}</b></header><main>
  <video src="/clip.mp4" muted loop playsinline autoplay></video>
  <h1>${w.page.title}</h1><p>${w.page.by}</p></main></body></html>`;
}

async function main() {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "luch-shots-"));
  const clip = path.join(tmp, "clip.mp4");
  execFileSync("ffmpeg", ["-loglevel", "error", "-f", "lavfi", "-i",
    "gradients=s=1280x720:c0=0x0b1d3a:c1=0x1f8a70:c2=0x7b3fa0:c3=0x0b1d3a:n=4:speed=0.03:d=12",
    "-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "+faststart", clip]);
  let lang = "en";
  const server = http.createServer((req, res) => {
    if (req.url === "/clip.mp4") {
      res.writeHead(200, { "content-type": "video/mp4" });
      return fs.createReadStream(clip).pipe(res);
    }
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(demoPage(WORDS[lang]));
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const port = server.address().port;
  fs.mkdirSync(OUT, { recursive: true });

  for (lang of Object.keys(WORDS)) {
    const w = WORDS[lang];
    const shot = async (host, fn) => {
      const udd = fs.mkdtempSync(path.join(tmp, "profile-"));
      if (host) {
        fs.mkdirSync(path.join(udd, "NativeMessagingHosts"));
        fs.writeFileSync(path.join(udd, "NativeMessagingHosts", "dev.luch.host.json"), JSON.stringify({
          name: "dev.luch.host", description: "screenshots", path: host, type: "stdio",
          allowed_origins: [`chrome-extension://${ID}/`],
        }));
      }
      const browser = await puppeteer.launch({ headless: true, userDataDir: udd, pipe: true, enableExtensions: [EXT],
        // --lang alone leaves a Mac's Chrome in the system's language: AppleLanguages is what it reads there.
        args: [`--lang=${lang}`, "-AppleLanguages", `(${lang})`, "--autoplay-policy=no-user-gesture-required"] });
      const local = async (page) => {
        const cdp = await page.createCDPSession();
        await cdp.send("Emulation.setLocaleOverride", { locale: LOCALES[lang] });
      };
      try {
        return await fn(browser, local);
      } finally {
        await browser.close();
      }
    };
    const popupShot = async (browser, local) => {
      const p = await browser.newPage();
      await local(p);
      await p.setViewport({ width: 328, height: 600, deviceScaleFactor: 2 });
      await p.goto(`chrome-extension://${ID}/popup.html`);
      await sleep(1500);
      // The popup in a tab shows its own extension page as "this site": the toolbar's popup over a page would not.
      await p.evaluate(() => (document.getElementById("site").hidden = true));
      const png = await (await p.$("body")).screenshot({ encoding: "base64" });
      await p.close();
      return png;
    };
    const fake = path.join(__dirname, "fake-host.py");

    // 1 and 2: the page with the button and the popup; then the TV's controls over the player.
    const [button, popup, controls] = await shot(fake, async (browser, local) => {
      const popup = await popupShot(browser, local);
      const p = await browser.newPage();
      await local(p);
      await p.setViewport({ width: 1280, height: 720 });
      await p.goto(`http://127.0.0.1:${port}/`);
      await sleep(2500);
      const box = await (await p.$("video")).boundingBox();
      await p.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      await sleep(600);
      const button = await p.screenshot({ encoding: "base64" });
      // Cast to the first receiver, as the popup chose it: the button's spot is the video's top right.
      const sw = await browser.waitForTarget((t) => t.type() === "service_worker");
      const worker = await sw.worker();
      await worker.evaluate(() => chrome.storage.local.set({ receiver: "living-room" }));
      await p.mouse.click(box.x + box.width - 50, box.y + 26);
      await sleep(3500);
      await p.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      await sleep(600);
      const controls = await p.screenshot({ encoding: "base64" });
      return [button, popup, controls];
    });
    // 4: no Luch app on this computer.
    const setup = await shot(null, popupShot);

    const compose = async (file, [title, text], page, pop, size = [1280, 800]) => {
      const browser = await puppeteer.launch({ headless: true, pipe: true });
      const p = await browser.newPage();
      await p.setViewport({ width: size[0], height: size[1] });
      const img = (b) => `data:image/png;base64,${b}`;
      await p.setContent(`<!doctype html><meta charset="utf-8"><style>
        body{margin:0;width:${size[0]}px;height:${size[1]}px;overflow:hidden;background:linear-gradient(135deg,#1b1d26,#2a1f10);
          font-family:system-ui,sans-serif;color:#f2f0ea;position:relative}
        .cap{position:absolute;left:56px;top:40px;width:${page ? 1168 : 560}px}
        h1{margin:0;font-size:38px;color:#ffba5f} p{margin:10px 0 0;font-size:21px;color:#d8d4cc;line-height:1.35}
        .page{position:absolute;left:56px;top:170px;width:1168px;border-radius:12px;box-shadow:0 18px 50px #0009}
        .pop{position:absolute;border-radius:12px;box-shadow:0 18px 50px #000c;width:328px}
      </style><div class="cap"><h1>${title}</h1><p>${text}</p></div>
      ${page ? `<img class="page" src="${img(page)}">` : ""}
      ${pop && !page ? `<img class="pop" style="left:700px;top:50%;width:460px;transform:translateY(-50%)" src="${img(pop)}">` : ""}`);
      await sleep(300);
      await p.screenshot({ path: path.join(OUT, file) });
      await browser.close();
    };
    const sfx = lang === "en" ? "" : `-${lang}`;
    await compose(`1-button${sfx}.png`, w.button, button, null);
    await compose(`2-controls${sfx}.png`, w.controls, controls, null);
    await compose(`3-receivers${sfx}.png`, w.pick, null, popup);
    await compose(`4-setup${sfx}.png`, w.setup, null, setup);
    if (lang === "en") {
      const browser = await puppeteer.launch({ headless: true, pipe: true });
      const p = await browser.newPage();
      await p.setViewport({ width: 440, height: 280 });
      const icon = fs.readFileSync(path.resolve(__dirname, "../../icon-128.png")).toString("base64");
      await p.setContent(`<!doctype html><meta charset="utf-8"><body style="margin:0;width:440px;height:280px;
        display:flex;flex-direction:column;align-items:center;justify-content:center;gap:14px;
        background:linear-gradient(135deg,#1b1d26,#2a1f10);font-family:system-ui,sans-serif">
        <img src="data:image/png;base64,${icon}" width="112" height="112">
        <div style="font-size:30px;font-weight:700;color:#ffba5f">Luch</div>
        <div style="font-size:19px;color:#f2f0ea">${w.promo}</div></body>`);
      await p.screenshot({ path: path.join(OUT, "promo-440x280.png") });
      await browser.close();
    }
  }
  server.close();
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(OUT);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
