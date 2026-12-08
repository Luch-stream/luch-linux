// SPDX-License-Identifier: GPL-3.0-or-later
// In the page's own world from the start (content_scripts "world": "MAIN", document_start, every frame): only the
// page's MediaSession next/previous handlers, kept as the page sets them, so main.js (put in when the extension asks)
// can call them later. Nothing here answers anyone; the page can see and change what is kept, as it can its own
// handlers: what main.js reads from this world is not trusted.
(function () {
  "use strict";
  const KEY = Symbol.for("luch.mediasession");

  function install(win) {
    const proto = win.MediaSession && win.MediaSession.prototype;
    if (!proto || typeof proto.setActionHandler !== "function" || win[KEY]) return;
    const kept = { nexttrack: null, previoustrack: null };
    Object.defineProperty(win, KEY, { value: kept });
    // A Proxy of the page's own function: the page sees it as before (its toString says native code).
    proto.setActionHandler = new Proxy(proto.setActionHandler, {
      apply(target, self, args) {
        // By index, not destructuring (the page's own Array iterator could be changed); kept only once the page's
        // own call went through, as it would have without us.
        const out = Reflect.apply(target, self, args);
        const action = args[0], handler = args[1];
        if (action === "nexttrack" || action === "previoustrack") kept[action] = typeof handler === "function" ? handler : null;
        return out;
      },
    });
  }

  // In a page `module` may be the site's own: only where there is no window (the tests, in Node) is it ours.
  if (typeof window === "undefined") module.exports = { install, KEY };
  else install(window);
})();
