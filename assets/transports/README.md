# Luch's symbolic icons: ways, badges, the tray, kinds of devices, states

The one source of every monochrome icon Luch's apps draw. Besides the ways and badges below, `icons.json` names the
tray and menu-bar mark in each state (`tray-*`), the kind of a device in a list (`kind-*`) and a row's state
(`state-*`); every app maps the same state to the same id (luch-parity `spec/icons.md`).

![Tray, kinds, states](sheet-icons.png)

| Id | When |
|---|---|
| `tray-idle` | nothing shown: Luch's way mark itself, as the Mac's menu bar has always drawn it |
| `tray-showing` | this computer or phone shows on a TV (the mark with a dot) |
| `tray-receiving` | this device shows another's screen (an arrow into it) |
| `tray-busy` | a show is starting, connecting (an open ring) |
| `tray-attention` | a pairing code, a failure, a permission wants the person (`!`) |
| `tray-paused` | the show is paused (two bars) |
| `kind-tv`, `kind-projector`, `kind-speaker`, `kind-group` | a receiver: with a screen, a projector, no screen (`screen: false`, the speaker badge's drawing), several at once |
| `kind-computer`, `kind-phone`, `kind-console` | a sender or a computer receiving: a laptop or desktop, a phone or tablet, a Steam Deck |
| `state-showing`, `state-paused`, `state-asleep` | a row showing now, paused, off on the network (a click turns it on) |

When several tray states hold, the first of attention, busy, paused, showing, receiving wins; idle when none.

Outputs besides those of the ways (`build.py` says which): `png/<id>-{template,white}-<size>.png` (black and white),
`ico/tray-*-{light,dark}.ico` (Windows: black mark for a light taskbar, white for a dark one), `android/ic_tray_*.xml`
untinted (status bar, quick-settings tile), `SHA256SUMS` of every output.

### How an app keeps its copies

Each app's repository has `icons.copies` at its root: which output goes where, its SHA-256, and the luch-linux commit
it came from. `python3 assets/transports/sync.py ../<app>` (after `build.py` and a commit here) copies them and
rewrites that list, and puts `check-icons.py` beside it. The app's CI runs `python3 check-icons.py` (no copy changed)
and, with luch-linux fetched at the commit named, `python3 check-icons.py --against <that>/assets/transports` (the
list is that commit's, and its outputs are what its `SHA256SUMS` says). luch-linux runs
`python3 assets/transports/check-copies.py --against assets/transports` for its own copies (GNOME, the KDE widget,
the browser extension, luch-gui, luchd's tray).

# Transport icons and words

How Luch reaches a TV ("the way"), drawn and named the same in every app: the GNOME extension and `luchctl` here,
the Mac and iOS apps (luch-mac), the Windows tray (luch-win) and the Android phone sender (luch-android). A person
picking a TV sees the way that will be used and what it can do, and in "Other ways…" every way to that TV with one
line on what it is and why to choose it.

![All icons](sheet.png)

## What is here

| Path | What |
|---|---|
| `src/*.svg` | the drawings, 16×16, with strokes: edit these; every way's screen is the same rectangle (x 1.75–14.25, y 2.75–12.25, corners 2) |
| `src/luch-beams.py` | draws Luch's mark into `src/luch.svg` (one ink) and `src/color/luch.svg` (its own pastel colours) |
| `ways.json` | the words, English, Russian and Ukrainian: each way's name, one line on what and why, the screen's delay, what it can do; the badges; why something is greyed out |
| `build.py` | makes everything below from `src/` and `ways.json` (needs `pip install picosvg` and `rsvg-convert`) |
| `symbolic/*-symbolic.svg` | fills only, `#222`: GNOME recolours them; macOS template images come from these |
| `color/*.svg` | the same in each way's colour |
| `android/ic_*.xml` | VectorDrawables, white, tinted by `textColorSecondary` |
| `png/*-{16,20,24,32,48}.png`, `png/*-template-{16,32}.png` | coloured PNGs (Windows menu), black ones for macOS templates |
| `sheet.png` | all of them at 16 px and large, ink, colour and on dark |

Ways, best first (`docs/other-tvs.md`): `luch`, `cast`, `miracast`, `mice`, `airplay`, `browser`, `dlna`. Badges:
`fast` (low delay), `mirror` (shows the screen), `media` (plays videos), `audio` (sound only), `speaker` (no screen).

## Which way a row is

luchd's `Devices` gives each row's `kind` and every way as `transports`, each with its own `can` and `control_ms`.
The front-ends map that to a way here:

- an id starting `web-` is a browser showing Luch's web receiver: `browser`;
- kind `miracast` with `"via":"mice"` or an id starting `mice:` is Miracast over the network: `mice`;
- any other kind is the way of that name; an unknown kind is shown with no icon, by its name.

Badges of a row come from what its way can: `fast` when the way's screen shows within 50 ms (`screen_ms`: Luch),
`mirror` with `mirror`, `media` with `media` or `photo`, `audio` when sound is all it takes, `speaker` when the row says
`"screen": false`. A way whose `can` lacks `mirror` but has a `line_no_mirror` shows that line instead. luchd mirrors
over Cast and AirPlay, so it only does for an AirPlay speaker or a TV whose AirPlay is version 1 (its screen only by
Apple's FairPlay, its sound plain RAOP: an Apple TV 3, a receiver app on an Android TV or a projector); Cast's line
without the screen is for a sender that does not mirror over Cast (the Mac app).

### Devices with no screen (HomePod, AirPlay speakers)

luchd's `Devices` row may carry `"screen": false`; without it, a row has a screen. Every app reads it the same way
(GNOME `ways.js` `badgesOf`, luchctl `ways.rs` `badges`, Mac `LuchWays`, Windows `src/ways.rs`, Android `Ways.java`):
`false` adds the `speaker` badge at the end, and nothing else changes. luchd sends it for a device that has no
screen (a HomePod, an AirPlay speaker or receiver: an AirPlay `features` without video, or `model`
`AudioAccessory*`/`AirPort*`), and on that row:

- `"screen": false`;
- in each of its `transports`, a `can` without `mirror`, `media` and `photo` (e.g. `["audio", "volume"]`). The
  badges come from `can`, not from `screen`: a row with `"screen": false` and a `can` with `mirror` would show
  `mirror`, `media` and `speaker` together.

Such a row then shows `audio` and `speaker` (`fast` never: AirPlay's `screen_ms` is above 50), and the way's
`line_no_mirror` ("HomePod, AirPlay speakers, TVs with AirPlay 1: this computer's sound") in place of its line. An
Apple TV, which has a screen, sends no `screen` and keeps AirPlay's `can` as luchd gives it. A TV whose AirPlay is
version 1 has a screen too, and sends no `screen`; its AirPlay way's `can` is `["audio", "volume"]`, so that way
shows `audio` (no `speaker`) and the same `line_no_mirror`.

## Where the pictures come from, and the brands

Every drawing here is new, made for Luch, and licensed like the rest of Luch: **GPL-3.0-or-later**. No logo, glyph
or file of another company is copied. The protocol's name is written next to its icon, which is the plain naming of
what the app talks to.

- **Luch**: our own mark, the screen lit through by a fan of beams with dust in the light, the beams going on
  under it (`src/luch-beams.py`).
- **Google Cast**: Google asks apps that use its Cast SDK to show the Cast button, and ships that icon with the SDK.
  Luch does not use the SDK (luchd speaks CASTV2 itself), and "Google Cast" and "Chromecast" are Google's marks for
  certified products. So the icon is our own drawing of the common convention (a screen with waves from its lower-left
  corner, as people know it from casting), in our colours, never Google's four, and the name only says which
  protocol it is.
- **AirPlay**: Apple's AirPlay glyph (a screen over a triangle, and the audio one, rings over a triangle) is for
  products under Apple's licence ("Works with Apple AirPlay"); the SF Symbols `airplayvideo`/`airplayaudio` may be
  used only to refer to Apple's AirPlay, in apps on Apple's platforms. Luch is cross-platform and not licensed, so it
  draws its own: the same closed screen every way has, with a solid triangle standing inside it on its lower edge (in
  Apple's glyph the triangle breaks through an open frame), on every platform, the Mac and iPhone included, and
  writes "AirPlay" beside it.
- **Miracast**: a Wi-Fi Alliance mark with a certification logo; not used. Ours is the screen with "WiFi Direct" written in it.
- **Miracast over the network** (Microsoft's MS-MICE): no logo exists; the screen with "MIRA" written in it.
- **DLNA**: the DLNA logo is a certification mark; not used. Ours is the screen with "DLNA" written in it.
- **TV browser**: a screen with a globe.
- Badges: generic signs (a flash, two windows, a play mark, a note, a speaker), drawn here.

## The copies

| App | Where | How |
|---|---|---|
| GNOME extension | `gnome-extension/luch@toxblh.github.io/icons/` | `symbolic/`; the words in `ways.js` (a test keeps them equal to `ways.json`) |
| luchctl | `luchctl/src/ways.rs` | the words, `include_str!` of `ways.json` |
| Mac, iOS (luch-mac) | `Sources/LuchWays/WaysData.swift` | `Tools/gen-ways.py` writes `ways.json` and the symbolic paths into Swift; drawn as template images (no resource bundle) |
| Windows (luch-win) | `assets/ways/`, `src/ways.rs` | coloured PNGs, the same `ways.json` (`include_str!`) |
| Android (luch-android) | `res/drawable/ic_way_*.xml`, `ic_badge_*.xml`, `res/values*/ways.xml` | VectorDrawables, the words as string resources |

After a change here: run `build.py`, then copy to each app (each repository's README of its copy says the paths) and
run its tests, which compare the copy with the words here.
