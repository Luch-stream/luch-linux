# Luch for the browser

Sends a video from any web page to a TV with Luch. The TV plays the video itself, in the quality the site offers up
to what its screen can show. The page gets the TV's controls along the top of its own player (the site's own controls stay usable below and drive the TV too): play/pause, position, speed, quality,
sound track and subtitles. The TV's remote works too, and both stay in step. The speed chosen on a site (on the page's
player, these controls or the TV's remote) is that site's next cast's too; the TV shows the tab's icon and title
next to the video's name.

## Setup

1. Install the Luch app on this computer: [Windows](https://github.com/Luch-stream/luch-win/releases/latest),
   [Mac](https://github.com/Luch-stream/luch-mac/releases/latest) or Linux (luchd from this repository,
   `luchctl list` shows the TV). It lets the browsers reach it by itself each time it starts (`luchctl browser
   install` on Linux and macOS, `luch-win browser install` on Windows, does the same by hand): a native messaging
   host manifest for every browser it finds.
2. Add the extension:
   - **From the Chrome Web Store** (Chrome, Edge, Brave, Opera, Vivaldi, Yandex):

     <a href="https://chromewebstore.google.com/detail/luch-%E2%80%94-send-videos-to-a-t/ekjbcgaelnobmdedabnbedpflgphhdfk"><img src="https://img.shields.io/chrome-web-store/v/ekjbcgaelnobmdedabnbedpflgphhdfk?style=for-the-badge&logo=googlechrome&logoColor=white&label=Add%20to%20Chrome&color=4285F4" height="28" alt="Luch for Chrome: send a page's video to a TV (Chrome Web Store)"></a>

     **From Firefox Add-ons**: [addons.mozilla.org](https://addons.mozilla.org/firefox/addon/luch-send-videos-to-a-tv/). `store/README.md` says how it gets to the stores.
   - **Chrome, Chromium, Brave, Edge** by hand: unzip a release's `luch-browser-extension-chrome-vX.zip` (or take
     this folder), `chrome://extensions` → *Developer mode* → *Load unpacked* → that folder. The `key` in the
     manifest keeps the extension's id (`enoggfebgncdlpimolmheljkneecempd`), which the host manifest allows.
   - **Firefox** by hand: a release's signed `.xpi` opens in Firefox as it is. Unsigned (`make-firefox.sh` builds
     `dist/firefox`, as Firefox needs its own manifest; a release's `-firefox-unsigned-` zip is the same), release
     Firefox takes it only for the session: `about:debugging` → *This Firefox* → *Load Temporary Add-on…* →
     `dist/firefox/manifest.json`.
   - **A browser installed as a Flatpak** (Chrome, Chromium, Brave, Edge, Firefox or Zen from Flathub): `luchctl
     browser install` (luchd runs it on each start) puts a copy of `luchctl` and a small script that starts it into
     the browser's data, and lets the browser talk to luchd, and to nothing more, with
     `flatpak override --user --talk-name=dev.luch.Luch1 <app>`. Restart the browser once after that. A copy that
     cannot run in the browser's runtime (built on a newer system) gives way to `luchctl` outside the sandbox through
     `flatpak-spawn --host`, which works only once you allow the browser to run programs outside its sandbox in
     general: `flatpak override --user --talk-name=org.freedesktop.Flatpak com.google.Chrome`.
     A Flatpak browser also sees only some folders: load the extension from a copy in *Downloads*.

When the app is missing, too old for this copy of the extension or not running, the toolbar popup says so in plain
words, with the download link for this system first. Without access to the sites (Firefox lets it be taken away),
it offers a button to give it back.

`node browser-extension/package.js [--tag vX.Y.Z]` builds the release's and stores' packages into `dist/`.

## Use

Move the pointer over a video: a **To TV** button appears in its corner. The toolbar button picks the TV and sends
the page's biggest video.

How the video gets to the TV:

- **Direct.** The TV fetches the video itself, with the page's address as `Referer`. This needs nothing from this
  computer, which may even go to sleep.
- **Through the browser.** The browser fetches the video, the way it fetched the page, and the Luch app on this
  computer passes the bytes on to the TV. Whatever lets the browser reach the site works for the TV too: a VPN or
  proxy extension (a company's site reachable only through it), the site's login, the browser's certificates. This
  happens by itself for local and company addresses, and again whenever a direct cast fails. The browser has to stay
  open while the TV plays.
- **Through this computer** (*relay*). The Luch app fetches the video with this computer's own network and passes it
  on. That is for a computer that is on the VPN itself; it is also tried when the browser's way fails.
- The toolbar popup can force one way for every site, and another for the site in the open tab.
- **Cookies** (the site's login) never leave this computer, unless you mark a TV as your own in the popup: then they
  go to that TV for direct fetching. Through the browser they never even leave the browser.

## What works

- A `<video>` with its own link: MP4, WebM and the like.
- Players that stream with HLS: the playlist the page loaded is cast, so the TV picks its own quality.
- Players in an iframe (Kodik, Playerjs and the like on film and anime sites): what that frame loaded is cast,
  not the teaser or ad playing in another one. Most of them load nothing before their first click: start the video
  on the page, then send it.
- Players built as web components (VK Video): their video is found inside the component.
- YouTube, on its own pages and embedded in others: the TV's own YouTube app opens the video, from the same moment.
- DASH (`.mpd`: VK Video, ok.ru, Dzen, CNN, BBC) plays on a Luch receiver whose welcome lists it (built with
  Media3) and on a Chromecast; an older Luch receiver says so instead. The same receivers play HLS in fragmented MP4
  (PeerTube) and with separate sound tracks. Relayed, a manifest's pieces come through this computer too.
- Sites with DRM (Netflix and the like) cannot be cast this way.
- **Previous and next episode** on the TV (its buttons under the controls, the remote's previous/next keys, "next
  episode in N…" near the end) where the page says which episode plays: Kodik (not in a site's one-episode iframe),
  YummyAnime (the site's own list, the same dubbing and player), Playerjs (its playlist, never into another dubbing),
  Collaps, JW Player and Video.js playlists, Jut.su, AniLiberty, Animevost, HDRezka, Jellyfin and Emby, else a page's
  MediaSession next/previous, schema.org `TVEpisode`, `rel=next` or a "next episode" link one episode on.
  `episodes.js` reads the frame; `session.js` keeps a page's MediaSession handlers from the start, and `main.js`,
  put into the page's own world when the background asks (`scripting`), reads the players only their JS API knows.
  What comes from the page's world is the page's to make up: it is cleaned to plain one-line text, ranked by the
  extension itself and kept apart from its own adapters. The other episode, a new source of the same `<video>`, a new
  iframe or a new page, goes to the same TV from its start; a player that waits for a click is started without sound.

## The host's messages

The extension talks to the Luch app on this computer through a native messaging host: `luchctl` on Linux
(luchctl/src/native.rs, passing requests to luchd) and on macOS (luch-mac `NativeHost.swift`, passing them to
Luch.app), `luch-win.exe` on Windows (`src/browser.rs`, the sender itself). All three speak the same messages, each a
4-byte native-endian length and then JSON.

Requests and their answers:

| Extension → host | Host → extension |
|---|---|
| `{"id":1,"op":"receivers"}` | `{"id":1,"ok":[{"id","name","model","connected","media","media_types",…}]}` |
| `{"id":2,"op":"cast","receiver":R,"items":[link],"options":{…}}` | `{"id":2,"ok":"media"}` |
| `{"id":3,"op":"cmd","receiver":R,"cmd":{"do":"pause"}}` | `{"id":3,"ok":true}` |
| `{"id":4,"op":"state","receiver":R}` | `{"id":4,"ok":{media_state, or {}}}` |
| `{"id":5,"op":"stop","receiver":R}` | `{"id":5,"ok":true}` |
| `{"id":6,"op":"version"}` | `{"id":6,"ok":"0.4.0"}` |
| `{"id":7,"op":"levels"}` | `{"id":7,"ok":[{"id":R,"levels":{…}}]}`, then `{"event":"levels","tvs":[…]}` for 2.5 s (below) |
| `{"id":8,"op":"nav","receiver":R,"nav":{…}\|null}` | `{"id":8,"ok":true}`: the TV gets `media_nav` |
| `{"id":9,"op":"nav","receiver":R,"failed":"why"}` | `{"id":9,"ok":true}`: the TV gets `nav_failed` for its `media_go` |
| `{"id":10,"op":"move","receiver":R,"to":T}` | `{"id":10,"ok":{"to":T,"words":"Moved to Bedroom TV"}}` once the move is over (below) |

A failure answers `{"id":n,"error":"<reason>"}`; `bad_link` in it means the TV refused the link at once (a host it
cannot resolve), and the extension tries the next way. Unasked, the host sends `{"event":"state","receiver":R,
"state":{…}}` as the TV's playback changes, and `{"state":"stopped"}` at the end. A TV that could not open its player
(PROTOCOL.md 4, "When the screen does not come up") does not fail the cast: the host sends
`{"state":"waiting","reason":"screen_not_shown"}` while the show waits on the TV for a minute, then the TV's own states
once someone opens Luch there, or `{"state":"stopped","reason":"screen_not_shown"}`. The extension says so over the page,
and says the same to an older TV that shows no state within 10 s of the cast. `options` are luchd's `Cast` options
(docs/dbus.md) with `via`: `direct`, `sender` or `browser`.

**The TV's volume and battery** (PROTOCOL.md 4e). Each row of the `receivers` answer carries `"levels"`:
`{"text":"🔊 35% · 🔋 80%","volume":35,"muted":false,"battery":80,"charging":false}`, the fields not known left out
(`{}` when nothing is: no `volume` from a TV that keeps its volume in its amplifier, no `battery` without one). `text`
is what the popup shows next to the TV's name. When the popup has listed the TVs it asks
`{"id":7,"op":"levels"}`; the host answers at once `{"id":7,"ok":[{"id":R,"levels":{…}}, …]}` with what it knows,
then asks every TV again (luchd's `RefreshLevels`: a Luch TV with the probe hello, a Cast TV for its status, a DLNA
renderer over RenderingControl) and for 2.5 s sends `{"event":"levels","tvs":[{"id":R,"levels":{…}}]}` for each TV
whose levels changed, `R` the row's id. Nothing waits for the TVs; one that does not answer keeps its values. A host
that knows nothing of levels answers `levels` with an error, and the popup shows none.

**Moving the show to another TV** (PROTOCOL.md 4p). A row of `receivers` where this computer's own show plays carries
`"move"`: luchd's `Devices` entries `[{"id":T,"label":"Bedroom TV","enabled":true}, {"id":…,"label":"Kitchen TV —
cannot show this screen","enabled":false,"reason":"cannot show this screen"}]`, `[]` when there is none. The popup
lists them under the row as "Move to:", a greyed one not to be picked. `{"op":"move"}` runs luchd's `MoveShow` and
answers when it is over: the new TV plays and the old one is stopped, or a refusal (or 30 s) left the old one as it
was and the answer is an error with the words luchd told the person (`Could not move to Bedroom TV: … Still on Living
room TV.`). While it runs the background sends the page the new TV's states under the old TV's id and none of the old
one's (its stop is the move's); after it, what this browser cast belongs to `T`, its episodes too, and the page hears
`{"luch":"moved","from":R,"to":T,"name":…}` and drives `T`. A move made elsewhere (GNOME, luch-gui, `luchctl move`)
reaches the extension as the host's `{"event":"moved","from":R,"to":T}` (luchd's `ShowMoved`, for a receiver this
browser cast to) and does the same; the old TV's `stopped` with `"reason":"moved"` before it does not end the page's
cast (it ends after 15 s if no `moved` comes). Another cast of this browser on `T` is set aside while it runs and given back when
the move did not happen. The popup's greyed reasons are in its language where it has words for them.

**Episodes** (luch-android PROTOCOL.md 4b, "Episodes"). `options.nav` of a `cast` is the episode playing and its
neighbours; the host puts it into the TV's `media` (a TV other than Luch ignores it). When the TV asks for the other
episode the host sends `{"event":"go","receiver":R,"to":"next"|"prev"}`; the extension answers with a new `cast` of that
episode, or `op:"nav"` with `failed`. A host that heard neither within 30 s tells the TV `nav_failed` itself.

**Through the browser** (`via: browser`) the host shares a link with the TV as for a relayed one, but every request
the TV makes for it, a playlist's pieces included, becomes a fetch the extension makes:

1. host → extension `{"t":"fetch","id":F,"url":U,"method":"GET","range":"bytes=…","referer":P}`: `range` is the
   TV's, when it asked for one; `referer` the page's.
2. extension → host `{"t":"head","id":F,"status":206,"url":U2,"headers":{…}}`: the origin's status (an error too,
   which the TV then gets: a 410 fails the TV's player instead of playing nothing), where the link ended up after
   redirects, and its `content-type`, `content-length`, `content-range`, `accept-ranges`, `last-modified`, `etag`
   (without the length when the browser unpacked a gzipped body).
3. extension → host `{"t":"body","id":F,"data":"<base64>"}`, at most 256 KB of bytes each, as they come.
4. extension → host `{"t":"end","id":F}`, or `{"t":"fail","id":F,"why":"…"}` when the fetch failed (before the head:
   the TV gets 502; after it, a body cut short).

Flow: the extension may send 8 MB of body ahead of the host; for every 4 MB the host has passed on to the TV it sends
`{"t":"more","id":F}`, which lets the extension send 4 MB more. A slow or paused TV so holds the browser back instead
of the whole film piling up in memory. When the TV lets go (a seek, a stop) the host sends `{"t":"cancel","id":F}` and
the extension stops fetching. Host messages stay small (a browser takes at most 1 MB from a host at once).

The open native port keeps Chrome's service worker (Manifest V3) alive while a cast plays, so the extension is there
to fetch. When the port closes (the browser quits) the host fails what is waiting and stops serving: the TV gets an
error, not a video that ends early. On macOS and Linux the host is a separate process from the app that serves the TV,
so it opens a gateway on the loopback (`127.0.0.1`, a random port and a secret path) and gives it to the app as the
cast's `through`; the app's relay asks the gateway instead of the origin and rewrites HLS playlists and DASH manifests
as it does for any relayed link, so their pieces come through the browser too.

## Languages

Every word the extension shows is in `_locales/<lang>/messages.json`, one file per language, in the format Chrome and
Firefox use for the name and description. The extension picks the language by `navigator.language` (Firefox's is the
first of the person's web page languages, not always its interface's) and reads that file itself (`core.js`
`words()`), so it is not `chrome.i18n`'s choice; a word a language lacks, or a language with no folder, is English.
The popup reads the file itself; a page's script asks the background for its words (`{op:"words"}`). To add a
language, add its folder with every key of `en/messages.json` (`test/locales.test.js` checks the keys match).

## Tests

`node --test browser-extension/test/*.test.js` checks the decisions (`core.js`), the two manifests and that every language has the same words;
`test/sites.test.js` holds the player structures met on real sites (which frame loaded what, shadow roots, segment
names), as small made-up fixtures.
`browser-extension/test/host_e2e.py <receiver id>` runs the native host the way a browser does, against a running
luchd and a real TV. Each host tests its side of the browser's way with a fake extension (luchd's luchctl, the Mac's
`BrowserWayTests`, luch-win's `browser.rs`).
