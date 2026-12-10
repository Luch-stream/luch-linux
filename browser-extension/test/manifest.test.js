// SPDX-License-Identifier: GPL-3.0-or-later
// Each browser loads only its own manifest: Chrome refuses background scripts in Manifest V3, Firefox does not run
// a service worker. Both must list the same files and permissions.
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const dir = path.join(__dirname, "..");
const chrome = JSON.parse(fs.readFileSync(path.join(dir, "manifest.json"), "utf8"));
const firefox = JSON.parse(fs.readFileSync(path.join(dir, "manifest.firefox.json"), "utf8"));
const pkg = require("../package.js");

test("Chrome: a service worker, no background scripts, the key that fixes its id", () => {
  assert.deepEqual(chrome.background, { service_worker: "background.js" });
  assert.ok(chrome.key && chrome.key.length > 300);
  assert.equal(chrome.browser_specific_settings, undefined);
});

test("Firefox: background scripts with core.js first, and the id the host manifest allows", () => {
  assert.deepEqual(firefox.background, { scripts: ["core.js", "episodes.js", "background.js"] });
  assert.equal(firefox.browser_specific_settings.gecko.id, "luch@toxblh.github.io");
});

test("both ask for the same and ship the same scripts", () => {
  assert.ok(!chrome.permissions.includes("activeTab"), "the host permissions already cover the open tab");
  assert.deepEqual(chrome.permissions, firefox.permissions);
  assert.deepEqual(chrome.host_permissions, firefox.host_permissions);
  // Chrome's match_origin_as_fallback aside (Firefox goes by match_about_blank), the same scripts in the same frames.
  const plain = (list) => list.map(({ match_origin_as_fallback, ...c }) => c);
  assert.deepEqual(plain(chrome.content_scripts), plain(firefox.content_scripts));
  assert.equal(chrome.version, firefox.version);
  for (const f of pkg.FILES) assert.ok(fs.existsSync(path.join(dir, f)), f);
  // What the manifests and the popup load is all packed.
  const used = [...chrome.content_scripts.flatMap((c) => c.js), ...firefox.background.scripts, chrome.background.service_worker,
    chrome.action.default_popup, ...Object.values(chrome.icons), "popup.js"];
  for (const f of used) assert.ok(pkg.FILES.includes(f), f);
  for (const src of fs.readFileSync(path.join(dir, "popup.html"), "utf8").matchAll(/src="([^"]+)"/g)) {
    assert.ok(pkg.FILES.includes(src[1]), src[1]);
  }
  const sh = fs.readFileSync(path.join(dir, "make-firefox.sh"), "utf8");
  for (const f of pkg.FILES) assert.ok(sh.includes(f), `make-firefox.sh copies ${f}`);
});

test("only session.js runs in the page's own world from the start; main.js goes in when the background asks", () => {
  for (const m of [chrome, firefox]) {
    const main = m.content_scripts.find((c) => c.world === "MAIN");
    assert.deepEqual(main.js, ["session.js"]);
    assert.equal(main.run_at, "document_start", "before the page sets its MediaSession handlers");
    assert.equal(main.all_frames, true);
    const own = m.content_scripts.find((c) => c.world !== "MAIN");
    assert.deepEqual(own.js, ["core.js", "episodes.js", "content.js"]);
    assert.ok(!m.content_scripts.some((c) => c.js.includes("main.js")), "main.js is not on every page");
    assert.ok(m.permissions.includes("scripting"), "scripting.executeScript into the page's world");
    // A player in an about:blank or srcdoc frame (built by the page's script) is a frame like any other.
    for (const c of m.content_scripts) assert.equal(c.match_about_blank, true);
  }
  for (const c of chrome.content_scripts) assert.equal(c.match_origin_as_fallback, true);
  assert.ok(pkg.FILES.includes("session.js") && pkg.FILES.includes("main.js"));
  // content_scripts "world" and scripting's world "MAIN": Chrome 111 (102), Firefox 128.
  assert.ok(Number(chrome.minimum_chrome_version) >= 111);
  assert.ok(parseFloat(firefox.browser_specific_settings.gecko.strict_min_version) >= 128);
});

test("the stores' limits: name, description in every language, Firefox's data consent", () => {
  for (const m of [chrome, firefox]) {
    assert.equal(m.name, "__MSG_appName__");
    assert.equal(m.description, "__MSG_appDesc__");
    assert.equal(m.default_locale, "en");
  }
  for (const lang of fs.readdirSync(path.join(dir, "_locales"))) {
    const msg = JSON.parse(fs.readFileSync(path.join(dir, "_locales", lang, "messages.json"), "utf8"));
    assert.ok(msg.appName.message.length <= 45, `${lang} name`); // 75 in Chrome; short enough for a toolbar tip
    assert.ok(msg.appDesc.message.length <= 132, `${lang} description: the Chrome Web Store takes 132`);
  }
  const gecko = firefox.browser_specific_settings.gecko;
  assert.ok(parseFloat(gecko.strict_min_version) >= 142, "data_collection_permissions needs Firefox 140, and Firefox for Android 142");
  assert.deepEqual(gecko.data_collection_permissions.required, ["browsingActivity", "websiteContent"]);
});

test("ids: the key gives the unpacked id the hosts allow; the store's copy drops a key that is not its own", () => {
  assert.equal(pkg.idFromKey(chrome.key), pkg.CHROME_UNPACKED);
  assert.equal(pkg.storeManifest(chrome, "").key, undefined);
  assert.equal(pkg.storeManifest(chrome, "a".repeat(32)).key, undefined);
  assert.equal(pkg.storeManifest(chrome, pkg.CHROME_UNPACKED).key, chrome.key);
  assert.equal(chrome.key.length > 300, true, "the manifest itself keeps it");
});

test("a release tag must match both manifests' version", () => {
  assert.equal(pkg.versionProblem(chrome, firefox, `v${chrome.version}`), null);
  assert.match(pkg.versionProblem(chrome, firefox, "v99.0.0"), /does not match/);
  assert.match(pkg.versionProblem({ version: "1.0" }, { version: "1.1" }), /manifest.firefox.json 1.1/);
  assert.match(pkg.versionProblem({ version: "1.0-rc1" }, { version: "1.0-rc1" }), /not a version Chrome takes/);
  assert.ok(pkg.chromeVersion("0.5.0") && pkg.chromeVersion("1.2.3.4") && !pkg.chromeVersion("1.02") && !pkg.chromeVersion("70000"));
});

test("luchctl's host lets in the copy loaded unpacked", () => {
  const native = fs.readFileSync(path.join(dir, "..", "luchctl", "src", "native.rs"), "utf8");
  const ids = native.match(/CHROME_IDS: &\[&str\] = &\[([^\]]*)\]/);
  assert.ok(ids, "CHROME_IDS in luchctl/src/native.rs");
  assert.ok(ids[1].includes(`"${pkg.CHROME_UNPACKED}"`));
  assert.match(native, new RegExp(`"${firefox.browser_specific_settings.gecko.id.replace(/\./g, "\\.")}"`));
});

test("the toolbar shows Luch's tray mark, every size there, the store icons stay the app's", () => {
  const fs2 = require("node:fs");
  for (const m of [chrome, firefox]) {
    assert.deepEqual(m.action.default_icon, { 16: "icons/tray-idle-template-16.png", 32: "icons/tray-idle-template-32.png" });
    assert.deepEqual(m.icons, { 48: "icon-48.png", 128: "icon-128.png" });
  }
  // Firefox swaps by the toolbar's theme itself.
  assert.deepEqual(firefox.action.theme_icons, [
    { light: "icons/tray-idle-white-16.png", dark: "icons/tray-idle-template-16.png", size: 16 },
    { light: "icons/tray-idle-white-32.png", dark: "icons/tray-idle-template-32.png", size: 32 },
  ]);
  for (const s of ["idle", "showing", "paused"])
    for (const ink of ["template", "white"])
      for (const z of [16, 32]) assert.ok(fs2.existsSync(path.join(dir, "icons", `tray-${s}-${ink}-${z}.png`)), `${s} ${ink} ${z}`);
  assert.ok(pkg.FILES.includes("icons"));
});
