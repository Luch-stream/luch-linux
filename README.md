<p align="center"><img src="assets/luch.svg" width="128" alt="Luch"></p>

# Luch — Linux sender

[Русская версия](README.ru.md) · Receiver: [luch-android](https://github.com/Toxblh/luch-android) · Windows sender: [luch-win](https://github.com/Luch-stream/luch-win) · macOS and iOS: [luch-mac](https://github.com/Luch-stream/luch-mac)

Luch («ray» in Russian) mirrors a Linux desktop to an Android TV / projector with the latency of
game streaming, not of screen casting. It is a small, system-integrated take on the
Sunshine/Moonlight idea: a daemon that finds receivers on the LAN, exposes itself on D-Bus, and
streams the screen and sound in a few milliseconds.

**A *To TV* button on every web video:** the Luch extension for Chrome, Edge, Brave and other Chromium browsers (Luch must be installed here too).

<a href="https://chromewebstore.google.com/detail/luch-%E2%80%94-send-videos-to-a-t/ekjbcgaelnobmdedabnbedpflgphhdfk"><img src="https://img.shields.io/chrome-web-store/v/ekjbcgaelnobmdedabnbedpflgphhdfk?style=for-the-badge&logo=googlechrome&logoColor=white&label=Add%20to%20Chrome&color=4285F4" height="28" alt="Luch for Chrome: send a page's video to a TV (Chrome Web Store)"></a>

## Install

1. Open a terminal, paste this line and press Enter. It asks for your password once.

   ```sh
   curl -fsSL https://github.com/Luch-stream/luch-linux/releases/latest/download/install.sh | sh
   ```

2. Open **Luch** on the TV, then **Luch** in the applications menu of this computer, and pick the TV.

Luch does not care which Linux or desktop it runs on: the same window (the receivers, showing the screen, the
settings; English, Ukrainian, Russian), an icon in the system tray (what is shown, the TVs, *Open Luch*) and `luchctl`
in a terminal work everywhere. Luch in your desktop's own places is your choice, from the window's **Settings →
Desktop integration** (below): the menu in GNOME's top-right corner, KDE Plasma's widget, Phosh's tile, *Show on TV*
in GNOME Files and Dolphin.

<img src="docs/img/menu.png" width="420" alt="The top-right menu: Luch, with Living room TV and Bedroom projector">

On the TV, Luch comes from [luch-android](https://github.com/Toxblh/luch-android). When a new version is out, the
window and the menu say **Update to …**: one click, and it does not interrupt a show. Steam Deck: the **Install Luch** shortcut from the site, with a panel for Game Mode (see [Steam Deck](#steam-deck)). The password is
for what only the system can do: missing system packages, the fast mode's permission to read the screen, network
discovery and the firewall; say no and Luch still installs, without the fast mode.

Measured on an Intel Arrow Lake laptop → XGIMI MoGo 4 Laser over Wi‑Fi, full screen, `fast` mode:

| capture + encode (sender) | network (one way) | decode (receiver) | **total, display excluded** |
|---|---|---|---|
| ≈ 5.5 ms | ≈ 2 ms | ≈ 5.5 ms (HEVC) | **≈ 13 ms** |

## What is in this repository

| Part | What it does |
|------|--------------|
| `luchd` | User daemon. Finds receivers (`_luch._tcp` via Avahi), announces this machine (`_luchsrc._tcp`), keeps control channels, captures and streams, serves the D-Bus API `dev.luch.Luch1`. |
| `luch-kms` | Small helper for the lowest-latency mode: reads the scanout framebuffer straight from KMS, converts it to NV12 with EGL shaders, encodes with VA-API or software H.264. The only part that needs a capability (`CAP_SYS_ADMIN`). |
| `luchctl` | CLI and interactive terminal screen. |
| `luch-gui` | A window for any desktop: the receivers, showing the screen, the settings. A front-end of the D-Bus API. |
| `luch-recv` | The other way round: this computer as a receiver. Another sender's screen (a phone, a Mac, another `luchd`) in a window, with its sound; pairs with a code like a TV ([luch-recv/README.md](luch-recv/README.md)). |
| `luch-latency` | The latency lab: the test pattern, and the analyser of a phone's 240 fps video of both screens ([docs/latency-lab.md](docs/latency-lab.md)). |
| `luch-integrations` | Luch in the desktops: finds GNOME Shell, KDE Plasma, Phosh, GNOME Files and Dolphin, installs their part for one person from Luch's own copies, keeps it up to date, leaves a system package's alone. |
| `gnome-extension/` | GNOME Shell Quick Settings toggle «Luch». |
| `packaging/plasmoid/` | The KDE Plasma widget. |
| `phosh-plugin/` | The same toggle in Phosh's quick settings (phones: PinePhone, Librem 5, postmarketOS, ALT Mobile). |
| `docs/dbus.md` | D-Bus API reference. |
| `docs/network.md` | What Luch marks for Wi-Fi's queues, and how to make a router honour it. |

![luchctl: receivers and live latency](docs/img/luchctl.png)

## Mirroring modes

| Mode | How | Sender latency |
|------|-----|----------------|
| `fast` | whole primary monitor from KMS scanout, cursor composited, EGL → NV12 → VA-API (AV1, HEVC or H.264) or software H.264 | ≈ 5–6 ms with VA-API |
| `monitor` | screencast portal (PipeWire, DMA-BUF, zero copy) | ≈ 15–25 ms |
| `window` | one window through the portal | as `monitor` |
| `virtual` | extend the desktop: GNOME creates a monitor at the receiver’s display resolution, to the right | as `monitor` |

On X11 desktops whose portal has no screen sharing (Cinnamon, MATE, Xfce, i3), `monitor` and `window` are recorded
from the X server itself (`ximagesrc`, frames in memory, then the same encoders); Luch's window and `luchctl` ask
which monitor or window, as there is no dialog (`luchctl screens`, [docs/dbus.md](docs/dbus.md) `Screens`).

**Codecs.** The picture goes as AV1 where both ends have it in hardware and the receiver decodes it about as fast as
the others (its own benchmark: within 1 ms, no worse stutters), else HEVC, else H.264: AV1 carries the same picture in
the least data. luchd finds what the GPU encodes by opening each encoder once: AV1 on Intel Arc and Core Ultra
(Meteor Lake and later) with `iHD`, and on AMD RDNA 3 and later with `radeonsi`, through FFmpeg's `av1_vaapi`. `fast`
encodes all three; the portal modes AV1 and H.264. Without VA-API, `fast` automatically falls back to software H.264
through `libx264` or `libopenh264`. In a group the picture takes the best codec every TV that shows it decodes well.
`SetCodec` (D-Bus) forces one per receiver.

Sound (Opus, 5 ms frames) is captured from the default output in every mode ([docs/audio.md](docs/audio.md):
the capture, the receivers' playout and the test that proves it plays without a crackle). Any browser with WebCodecs
(including compatible TV browsers) is also a receiver: open the HTTPS `WebUrl` the daemon serves
(see `docs/dbus.md`), accept the local certificate and press Watch — handy where no Android receiver
can be installed. Certificate trust support depends on the TV browser. Videos, sounds and photos can also be *cast*:
the receiver plays them itself in their own quality, like Chromecast (see **Use**). TVs without the Luch app (a hotel
TV) are in the same list and play cast media too: Chromecasts and Google TVs over Google Cast, other smart TVs over
DLNA; luchd picks the best way by itself (`docs/other-tvs.md`). A TV with Google Cast also mirrors the screen, as
Chrome's tab casting does (Cast Streaming, about 100 ms plus the TV's own delay; `luchctl delay` tries less). Miracast
TVs and adapters mirror the screen too (`docs/miracast.md`): over Wi-Fi Direct, as most TVs do it (Samsung, LG; found
with `luchctl find miracast`, the TV asks "Allow?" the first time), or over the network (MS-MICE: Windows' Wireless
Display, some TVs and adapters). AirPlay speakers, TVs, Apple TVs and Macs are listed too and play this computer's
sound (`luchctl mirror <r> audio`), alone or several in step; an Apple TV or an AirPlay 2 TV (LG, Samsung, Sony,
Vizio) also shows this screen (`luchctl mirror <r>`) and plays cast videos and links; devices that mirror only with
Apple's FairPlay are told so (`docs/airplay.md`). Planned: presentation mode with a presenter view.

**Control from the receiver.** A tablet or phone running the receiver can drive this desktop: real multitouch
where you see it, or a touchpad mode. A stylus works with pressure where uinput is allowed. A keyboard, mouse or
gamepad plugged into the TV goes to the computer. The computer asks first ("May Living room TV control this
computer?"). Input goes through the RemoteDesktop portal, combined with the screencast so one dialog approves both;
X11 desktops through XTest; gamepads, the stylus and desktops without that portal (niri, wlroots) use uinput. See
[docs/input.md](docs/input.md).

## How it works

```
KMS scanout ─▶ luch-kms ─(EGL: scale + RGB→NV12)─▶ VA-API or libx264/libopenh264 ───────────┐
portal/PipeWire ─▶ vapostproc ─▶ DMA-BUF ─▶ av1/h264_vaapi ───────────────────────────────┤
PulseAudio/PipeWire monitor ─▶ Opus 5 ms ─────────────────────────────────────────────────┤
                                                                                         ▼
                          luchd: UDP shards (24-byte header), sent from the encoder thread
                          control: TCP JSON lines (hello/welcome, start/ready, keyframe, stats)
```

Latency techniques come from Sunshine, Moonlight and ALVR: no frame copies on the hardware path, `async_depth=1`,
no B-frames, one reference frame, infinite GOP with IDR on request, a one-frame VBV, the fastest
encoder preset, and packets leave the moment the encoder returns them. Sockets are bound to the LAN
interface, so a full-tunnel VPN never carries the stream. IPv4 and IPv6 alike: a receiver on an IPv6-only
network is found and reached at its global or link-local IPv6 address, and what luchd listens on takes both.

An encoder the probe opened may still refuse when the show starts (at its real size, with vapostproc's buffers, in
luch-kms, at its first frames). The show then starts again on the next rung of its ladder: the codec picked first,
the GPU's other codecs the receiver shows (AV1, HEVC, H.264), and only when all of them refused, H.264 on the CPU.
The receiver gets a new `start` in that codec, as for a new size; the refusal is said in the log, reported, and not
tried again until luchd restarts.

An encoder that started may still break later (a GPU reset, a VA-API error on every picture, no picture out of it for
120 pictures in). The show then goes on with the next rung below it in the same way: another codec takes a new
`start` (`[luchd] start again with video/avc 1920x1080: av1_vaapi broke mid-show` in the log), the same codec on
another encoder only its first keyframe (`[luchd] video/avc goes on with x264enc: no new start, a keyframe first`).
The rung that broke is not tried again in that session; when none is left the show ends, naming each. A group ends
instead, as its timeline is the capture's. `LUCH_ENCODER=fail-after:N` (luchd and luch-kms) breaks every encoder after
N pictures, to watch the ladder on a computer whose encoders all work.

An encoder that makes no first picture (parameter sets alone do not count) within 3 s while the screen is on and
pictures go in is asked for a keyframe (luch-kms to grab again) every 2 s; after 3 such nudges it is broken and the
next rung goes, as above (the break comes at about 9 s). Whether pictures go in is measured: wire's encoders count
them, a probe sees the first on GStreamer's, which a nudge asks for its keyframe directly. While the screen is off or
locked (the screen saver's `GetActive`; KDE's says so only while its locker runs) that time counts for nothing, and the receiver is told so in `sender_stats` (`capture` `screen_off`, PROTOCOL.md 4, "When sound comes and
no picture"). A shared window that is minimized cannot be told from a still one on the portal's path, so luchd never
says `app_hidden`.

## Requirements

- Linux with Mesa EGL and a VA-API encoder (Intel iHD tested; AMD radeonsi should work), or software `libx264` or `libopenh264` for `fast` mode.
- GNOME or KDE Plasma on Wayland for the portal modes (Plasma: tested on the Steam Deck's desktop); on X11 without the
  portal (Cinnamon, MATE, Xfce, i3) GStreamer's `ximagesrc` (good plugins) instead; `fast` works under any
  compositor that scans out through KMS.
- `avahi-daemon`, PipeWire (with the Pulse server), GStreamer ≥ 1.24 with the `va`, `pipewire`,
  `pulse` and `opus` plugins, FFmpeg ≥ 6.1 libraries.
- Rust ≥ 1.96 to build.

Build dependencies:

```sh
# Ubuntu / Debian
sudo apt install build-essential pkg-config libavformat-dev libavcodec-dev libswscale-dev libswresample-dev libavutil-dev libva-dev libdrm-dev \
  libegl-dev libgles-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
# Fedora
sudo dnf install gcc pkgconf-pkg-config ffmpeg-free-devel libva-devel libdrm-devel mesa-libEGL-devel \
  mesa-libGLES-devel gstreamer1-devel gstreamer1-plugins-base-devel
# Arch
sudo pacman -S base-devel ffmpeg libva libdrm mesa gstreamer gst-plugins-base
# ALT Linux
sudo apt-get install libavformat-devel libavcodec-devel libswscale-devel libswresample-devel libavutil-devel libva-devel libdrm-devel libglvnd-devel \
  gstreamer1.0-devel gst-plugins1.0-devel
```

Runtime plugins (names vary): `gst-plugins-bad` (va), `gst-plugin-pipewire`, `gst-plugins-good`
(pulse), `gst-plugins-base` (opus).

## Build from source

```sh
git clone https://github.com/Luch-stream/luch-linux && cd luch-linux
./install.sh
```

In a checkout, `install.sh` builds and installs `luchd`, `luchctl`, `luch-kms`, `luch-recv` and `luch-gui` into `~/.cargo/bin`, grants
a root-owned copy of `luch-kms` `CAP_SYS_ADMIN` (asks for sudo), installs and starts the `luchd` user service,
adds the window to the applications menu and keeps the desktops' parts in `~/.local/share/luch/integrations` for
the window to install (Desktop integration, below).

Manual steps, if you prefer:

```sh
cargo install --path luchd && cargo install --path luchctl && cargo install --path luch-kms
sudo install -D -o root -g root -m 0755 ~/.cargo/bin/luch-kms /usr/local/libexec/luch/luch-kms  # again after every
sudo setcap cap_sys_admin+ep /usr/local/libexec/luch/luch-kms                                # rebuild of luch-kms
install -Dm644 contrib/luchd.service ~/.config/systemd/user/luchd.service
printf '[Service]\nEnvironment=LUCH_KMS=/usr/local/libexec/luch/luch-kms\n' >>~/.config/systemd/user/luchd.service
systemctl --user daemon-reload && systemctl --user enable --now luchd
make install-integrations DESTDIR= PREFIX=$HOME/.local   # the desktops' parts, for the window to install
```

Why `CAP_SYS_ADMIN`: the kernel only hands out framebuffer handles of other clients to privileged
processes (Sunshine's KMS capture needs the same). It is given to the tiny `luch-kms` binary only;
`luchd` runs unprivileged. Without it, use the portal modes. The capability goes only on a copy root owns, in a folder
root owns (`/usr/local/libexec/luch`, or `/var/lib/luch-kms` where `/usr` is read-only): never `setcap` a `luch-kms` in
your home folder. The owner of a file can rewrite it in place (through a shared mapping) and the kernel keeps the
capability, so on your own copy any program running as you would get `CAP_SYS_ADMIN`. Luch up to 0.6.2 did exactly
that; its next update moves the capability to root's copy (the menu asks for the password once). Root's copy is made
from your copy as it is at the moment you give the password (install.sh, an update, or *Allow the fast mode again*):
only from a plain file of yours (not a link), only into one of those two folders, so give the password only to a Luch
you installed yourself.

## Use

Install and open **Luch** on the receiver (see [luch-android](https://github.com/Toxblh/luch-android)).
It appears on the LAN by itself.

**Pairing.** The first time this computer connects to a TV, the TV shows a six-digit code in a corner of its screen
(if something is playing, it asks "Allow?" first); type it in the GNOME dialog that opens, or in the terminal
(`luchctl pair`, or any command that connects asks for it). From then on both know each other: the control channel is
TLS with pinned certificates, the picture and sound are encrypted, and nothing is asked again. `luchctl forget <tv>`
pairs again; a receiver with another certificate under a paired TV's id is refused.

**GNOME:** Quick Settings → **Luch**. A tap mirrors the whole screen in `fast` mode to the last or
only receiver; the arrow opens the list with all modes. While mirroring, the toggle shows the
estimated latency, and the list starts with **Stop mirroring to …**; do not disturb, the sound format (Auto, Opus or
raw PCM) and the web receiver's address are under **More**. A refusal is told in plain words with what to do (`plain.js`). **Show on several TVs…**
(with two receivers or more) offers *This screen on all TVs*, *Music in every room* and *Screen here, sound there*
with every TV ticked, AirPlay speakers too (they play the sound, in step, with a Luch receiver leading, or by
themselves with this computer as "Music in every room"); while it plays, its item lists the TVs with **Remove …**, says how far behind the screen they
are, and has **Add …** for the others (`luchctl group add|remove` too). **This computer plays in step** (on by
default, `luchctl in-step on|off`) plays this computer's own sound as late as the TVs play it, instead of ahead of
them; only the sound can wait, the picture on this screen is the source (docs/dbus.md, `LocalInStep`). On the TV,
press OK on the remote to show the statistics overlay.

**Phosh** (phones and tablets, Phosh 0.43 or newer): the package `luch-phosh` on ALT (the window's Desktop
integration asks the system to install it, through PackageKit, and switches the tile on), or from source with
`meson setup build phosh-plugin && meson compile -C build && sudo meson install -C build` (needs GTK 3, json-glib,
meson; no Rust). Phosh loads plugins only from its own folder (`<libdir>/phosh/plugins`), so the tile cannot be
installed for one person. Then turn it on in *Mobile Settings → Quick Settings* (`phosh-mobile-settings`), or with
`gsettings set sm.puri.phosh.plugins quick-settings "['luch-quick-setting']"` (from Phosh 0.59 on:
`mobi.phosh.shell.plugins`; keep the tiles already listed there). The **Luch** tile is on while the screen is shown, with the TV's name under it; a tap stops
the show, or shows the screen on the TV shown last (else the first Luch receiver, else the first TV that mirrors) the
first way the phone can capture; the arrow or a long press lists the TVs, each with **Show**, **Play sound** or
**Stop**, and **Open Luch** for the rest. A TV that asks for its code opens Luch's window to type it. With luchd not
running, a tap starts it. On the lock screen the tile only stops a show. The tile and the GNOME one decide alike: both are tested against
`phosh-plugin/tests/tile-cases.json`.

**Terminal:**

```sh
luchctl                                   # interactive: list, f<N> fast, m<N> screen, w<N> window, e<N> extend, s<N> stop
luchctl list
luchctl refresh                           # rescan now; updates arrive asynchronously in TUI/watch
luchctl find                              # mDNS gets nowhere: every LAN address, Bluetooth, the TV's sound, its QR code
luchctl add 192.168.1.20                  # a receiver by its address ([2001:db8::20]:47800 for IPv6) or QR link
luchctl direct "Living room TV"           # no common network: join the TV's own Wi-Fi (asked on the TV), back after
luchctl wifi-direct                       # can this computer reach Miracast TVs over Wi-Fi Direct, and if not, why
luchctl find miracast                     # Miracast TVs over Wi-Fi Direct (screen mirroring open on the TV)
luchctl mirror                            # fast mode; the receiver name is optional when there is only one
luchctl mirror "XGIMI MoGo 4 Laser" window # or monitor | window | virtual
luchctl mirror "Living room TV" --way airplay # another way than the automatic one (`luchctl ways <r>` lists them)
luchctl stats                             # live latency, fps, bitrate
luchctl delay "Living room TV" 60         # a TV with Cast (no Luch app): its playout delay, in ms (default 100)
luchctl stop
luchctl info                              # the receiver's Android and what works worse on it
luchctl audio sync                        # sound: auto | on | off | sync (per receiver, remembered)
luchctl audio format pcm                  # the sound as raw PCM (or opus | auto); `audio format pcm <r>`: one receiver
luchctl pair                              # type the code the TV shows; luchctl paired, luchctl forget <tv>
luchctl web                               # browsers allowed to watch through the web receiver
luchctl reports                           # crash and error reports the receivers handed over
luchctl report 1 open                     # file one as an issue (or: report 1, report 1 dismiss)
luchctl report "HEVC stutters"            # a problem: one file in Downloads with every log, to hand over
luchctl report --send "HEVC stutters"     # the same, also sent to the developers (no account): says its number
luchctl known                             # every receiver luchd has talked to, on or off, and how to wake it
luchctl wake                              # turn a receiver on from standby and wait for it
luchctl wake "XGIMI MoGo 4 Laser" learn   # pick up its remote's power signal over Bluetooth (receiver off)
luchctl sleep                             # standby, as the remote's power key (needs Luch on in its accessibility settings)
luchctl cast film.mkv film.en.srt         # the receiver plays it itself, in the file's own quality
luchctl cast ~/Pictures/*.jpg             # photos: left and right on the remote go through them
luchctl cast https://example.com/v.m3u8   # the receiver fetches the link; add --relay to fetch it through this computer
luchctl media                             # what plays: position, speed, sound tracks, subtitles
luchctl media pause                       # play | pause | toggle | seek 1:30 | skip -10 | rate 1.5 | audio a2 | sub s0 | sub off
luchctl media watch                       # follow it, also changes made with the TV's remote
luchctl latency on                        # latency lab: a page to film with the TV at 240 fps (docs/latency-lab.md)
luchctl latency analyze clip.mov          # photon-to-photon latency from that video, as a report for an issue
```

**Casting.** A cast file is not mirrored: the receiver plays the original, picking the best version its screen can
show, so a 4K file plays in 4K on a 4K TV even from a laptop with a 1080p screen, and the laptop can be closed (for
a link) or stay free. The TV's remote controls it (OK pauses, left/right skip, down opens speed, sound track and
subtitles); luchctl and the D-Bus API see the same state. Local files are served by luchd on TCP port 47810 to that
receiver only; `--relay` passes a link through luchd too, for links only this computer can open (a company VPN, a
site that needs your login). Android receivers play MP4, MKV, WebM, MPEG-TS, HLS (fragmented MP4 too, with separate
sound tracks) and DASH (with Media3; older receivers: no DASH, no fragmented HLS). A relayed DASH manifest's pieces go
through luchd as well.

**Presenting.** `luchctl present talk.odp` (or *Present…* in the GNOME menu) shows the slides sharp on the TV and
opens a presenter view here: the next slide, your speaker notes, a timer; the mouse is a laser pointer drawn by the
TV, dragging draws, a clicker turns the slides, notifications stay hidden. See [docs/presenting.md](docs/presenting.md).

**From the file manager.** Right-click photos, videos, music, a PDF or an office file: *Show on Living room TV*
(with several receivers, *Show on TV* and their names), and for a PDF or a presentation also *Present on …*, which
opens the presenter view. Several photos are one slideshow. In GNOME Files the menu lists the receivers luchd sees
(the `nautilus-python` package, then `nautilus -q`; [contrib/file-managers/nautilus/luch.py](contrib/file-managers/nautilus/luch.py));
in Dolphin *Show on TV with Luch* and *Present on TV with Luch…* ask which receiver in a dialog; anywhere else
*Open With → Show on TV* does the same. They all run `luchctl --pick cast …` or `luchctl --pick present …`: with no
terminal, luchctl asks which receiver, a pairing code and says what went wrong through zenity or kdialog. The
*Show on TV* launcher asks for the files first.

**From the browser.** The extension ([Chrome Web Store](https://chromewebstore.google.com/detail/luch-%E2%80%94-send-videos-to-a-t/ekjbcgaelnobmdedabnbedpflgphhdfk); source in [browser-extension/](browser-extension/README.md)) puts a *To TV* button on
every web video and the TV's controls over the page's player. Each release has it as `luch-browser-extension-*`
files; luchd connects it to itself when it starts (`luchctl browser install` by hand).

**Sound on older receivers.** Android 5 and 6 cannot make the receiver's sound short: it trails the picture by
its audio buffer (`luchctl info` says how much). `auto`, the default, then holds the picture back to match
(`sync`); `on` keeps the picture fastest and lets the sound lag; `off` sends the picture only. On Android 7 and
later `auto` plays the sound as it comes, about 20 ms behind.

**Crash reports.** A receiver keeps short reports of its crashes and errors (no logs, addresses or names) and hands
them to luchd, which keeps them in `~/.config/luch/reports` and shows a notification: click it to open a filled-in
issue for the receiver's project. Nothing is sent anywhere unless you file it.

**Sending a problem report.** After **Report a problem…** has made the file, **Send to the developers** (or
`luchctl report --send`) sends it, with no account, to the developers' GlitchTip and shows its number (LUCH-…) to
tell in a chat. Only when you press it; the button is there only in a build given an address: `LUCH_REPORT_DSN=<DSN>`
when building luchd, or in its environment (docs/dbus.md, `SendReport`).

**Automatic crash reports.** In a build with that address, luchd, luchctl and luch-recv also send their crashes
and the failures that end a session (the encoder did not start, a decoder failed) by themselves: what failed, where
in the code, the program's version, the OS, its version and the CPU architecture, an anonymous random id of this
computer's Luch, and from luchd its desktop, GPU, versions and last log lines. Never files, user, computer or TV
names, home directories or addresses (taken out of the log lines too), at most once an hour for the same failure and
30 a day.
`luchctl reports auto off` turns it off ([docs/crash-reports.md](docs/crash-reports.md)).

**Turning a receiver on.** luchd remembers every receiver it has connected to, so it can turn one on that is off
(Quick Settings: **Turn on …**, or `luchctl wake`). Nothing goes through the internet; there are two ways, and luchd
tries every one it knows for that receiver:

- *Wake-on-LAN*, for TVs that stay on the network in standby (Sony "Remote start", TCL "Network standby", LG,
  Samsung): luchd notes the TV's MAC address while it is on. Turn that setting on in the TV.
- *The remote's Bluetooth signal*, for projectors and TVs that leave the network in standby (XGIMI and other
  MediaTek-based Google TVs): with the receiver off, run `luchctl wake <r> learn` and press the power key on its
  remote near the computer. luchd then sends that signal itself (through BlueZ; the computer's Bluetooth must be
  on and in range), as the remote does it: a HID keyboard's advertisement for about 2 s. The values can also be set
  by hand: `luchctl wake <r> mac <address>`, `luchctl wake <r> ble <hex>`.

**Receive on this computer.** This computer can be the receiver too: another computer's or a phone's screen in a
window here, with its sound. Turn on *Receive on this computer* in the menu's *More* (or `luchctl receive on`):
it starts `luch-recv` as the user service `luch-recv.service`, now and at every login, and senders list this
computer as "<host> · Luch". The first time a sender connects, a notification shows the six-digit code to type on
it. Details in [luch-recv/README.md](luch-recv/README.md).

**Your own front-end:** everything is on the session bus, see [docs/dbus.md](docs/dbus.md) (also `Info`,
`SetAudio`/`GetAudio`, `Reports`, `ReportUrl`, `DismissReport`, `Report`, `SendReport`, `Known`, `Wake`,
`LearnWake`, `SetWake`).

## Desktop integration

None of these is needed; each is offered in the window's **Settings → Desktop integration** only where its desktop is
on the computer, with its state (installed for you, installed by the system's package, switched off, an update ready),
and **Install**, **Update**, **Turn on** or **Remove**. `luchctl desktop` lists the same, `luchctl desktop install
plasma` installs one.

| Integration | Installed for one person into | System package (ALT) |
|---|---|---|
| GNOME Shell's menu (Quick Settings) | `~/.local/share/gnome-shell/extensions/luch@toxblh.github.io`, switched on with `gnome-extensions enable` (on Wayland GNOME Shell loads it at the next login: the window says so) | `gnome-shell-extension-luch` |
| KDE Plasma's widget | `~/.local/share/plasma/plasmoids/toxblh.luch.panel` with `kpackagetool6`; it shows in the system tray, and in a panel by *Add Widgets… → Luch* | `plasma-applet-luch` |
| Phosh's tile | only the system's package: asked of PackageKit, then switched on in `mobi.phosh.shell.plugins` (`sm.puri.phosh.plugins` before Phosh 0.59) | `luch-phosh` |
| *Show on TV* in GNOME Files | `~/.local/share/nautilus-python/extensions/luch.py` (needs `nautilus-python`) | `luch-nautilus` |
| *Show on TV* in Dolphin | `~/.local/share/kio/servicemenus` | `luch-dolphin` |

They are installed offline from the copies Luch carries (`share/luch/integrations`, next to its programs), and never
over a system package's copy ("installed by the system package"). When Luch is updated, luchd brings the copies
installed for you up to date at its next start, switched on or off as you left them.

**The tray icon** (StatusNotifierItem: KDE, Xfce, Cinnamon, MATE, Budgie, LXQt, Sway's and Hyprland's bars…) is there
all the time: what is shown with **Stop**, the TVs to show this screen on, **Open Luch** and **Settings**, **Start at
login** and **Quit Luch**. *Show tray icon* in the settings, `luchctl tray on|off|auto`, or `TrayIcon` over D-Bus; on
`auto` (the default) it is off where Luch's GNOME extension or KDE widget is on, so Luch is not in the panel twice, and
on GNOME Shell, which shows tray icons only with an extension such as AppIndicator.

**Quit Luch** stops what is shown, closes the window, stops receiving on this computer and ends `luchd`. Opening Luch
again starts the service by itself (and receiving, where it is switched on). **Start at login** is `systemctl --user
enable|disable luchd.service`, kept off through updates; it is not offered where a package switched the service on for
everyone.

## For packagers

Luch builds as one source package with parts no desktop needs to share:

| Package | Holds | Requires |
|---|---|---|
| `luch` | `luchd`, `luchctl`, `luch-kms`, `luch-recv`, `luch-gui`, the user services, `share/luch/integrations` | Avahi, PipeWire, GStreamer's plugins; nothing of GNOME or KDE |
| `gnome-shell-extension-luch` (noarch) | `share/gnome-shell/extensions/luch@toxblh.github.io` | `luch`, `gnome-shell` ≥ the oldest `shell-version` in its `metadata.json` |
| `plasma-applet-luch` (noarch) | `share/plasma/plasmoids/toxblh.luch.panel` | `luch`, Plasma 6 |
| `luch-nautilus` (noarch) | `share/nautilus-python/extensions/luch.py` | `luch`, `nautilus-python` |
| `luch-dolphin` (noarch) | `share/kio/servicemenus/luch-*.desktop` | `luch` |
| `luch-phosh` | `<libdir>/phosh/plugins/libphosh-plugin-luch-quick-setting.so` and `.plugin` | `luch`, `phosh` |

None of the desktops' parts needs Rust: `make install-gnome-extension`, `install-plasmoid`, `install-nautilus`,
`install-dolphin` and `install-phosh` (meson: GTK 3, json-glib) with `DESTDIR=` and `PREFIX=/usr` install each alone,
`make install-integrations` Luch's own copies into `share/luch/integrations` (for the main package), `make
check-integrations` checks them all. The extension has no settings schema or translations of its own yet; the target
compiles them once it has. [build-aux/altlinux/luch.spec.in](build-aux/altlinux/luch.spec.in) is ALT's spec for all of
them.

Before 0.7.0 the `luch` package carried the file managers' menus itself. A package that splits them out can keep them
for people who had them: when it replaces such a `luch`, its `%pre` writes the ids of the menus that were there
(`nautilus`, `dolphin`, one per line) to `/var/lib/luch/menus-before-upgrade`, and luchd installs those for each person
once at their next login, where the file manager is there and neither `luch-nautilus` nor `luch-dolphin` brings them,
with a notification saying so.

## Updates

Once a day luchd asks GitHub which release is the latest; nothing about this computer goes with the question. When a
new one is out, one notification says so, the menu shows **Update to …** and `luchctl` prints a line.

<img src="docs/img/update.png" width="420" alt="The Luch menu with Update to 0.5.1">

Luch installed with the one line updates itself: it downloads the release, checks its SHA-256, installs it into the
same place and restarts once nothing is shown on a TV, so a show is never cut. If the update brought a new fast-mode
helper, the menu asks for the password once more (`luchctl update now` does the same in a terminal). Luch from ALT's
package updates with the system (on ALT Atomic, with the next image); a build from source with `git pull &&
./install.sh`. *More → Look for updates* or `luchctl update off` turns the check off. To remove Luch:
`sh ~/.local/share/luch/install.sh --uninstall` (your settings in `~/.config/luch` stay).

## Steam Deck

A Steam Deck's user has no password until one is set, and the setup needs it once: in Desktop Mode, type `passwd` in
Konsole first. Then download **Install Luch** from the site (a shortcut) and open it. It installs the Luch Flatpak and,
after the password, the Decky Loader plugin (and Decky Loader itself when there is none), a Luch widget in the system
tray, and a timer that puts the plugin back when a SteamOS update took it away. Show the screen from Game Mode (`···` →
Decky → Luch) or from the widget in Desktop Mode; the first show to a TV pairs (the TV shows a code, typed in the panel).
A Flatpak update brings the new panel and fast-mode helper along by itself: the self-heal timer, as root, downloads
that release itself, checks its SHA-256 and installs them from there (root never takes a file from your Flatpak, which
any program running as you could change). What goes where: `luch-setup --list`, and
[luch-deck](https://github.com/Luch-stream/luch-deck) (the Decky plugin, the Flatpak and the Deck's setup live there).

The line from **Install** works on a Deck too: Luch then goes into the home folder, without the Game Mode panel; pick
the TV with `luchctl` or *Show on TV* in Dolphin. SteamOS has every library it needs except GStreamer's VA plugin, so
there the whole screen (`fast`) works and the single-window modes do not.

## Troubleshooting

- `luchctl list` is empty: the receiver app must be running, `avahi-daemon` active, and both devices
  on the same LAN segment (mDNS does not cross routers). luchd also asks every address of the subnet and listens
  over Bluetooth by itself; `luchctl find` goes further (on the TV choose "Say the address by sound", or hold the
  laptop's camera up to the TV's QR code) and says what it tries. Client isolation (many hotels) keeps devices
  apart altogether: then `luchctl direct` (or "Connect directly" in the menu) asks the TV over Bluetooth for its own
  Wi-Fi Direct network and joins it while showing; the laptop leaves its Wi-Fi meanwhile (Ethernet stays) and comes
  back when the session ends or on `luchctl direct off`. It needs NetworkManager and a receiver that offers it.
- Miracast TVs are not found (`luchctl find miracast`): `luchctl wifi-direct` says what is missing in plain words
  (a driver without Wi-Fi Direct, iwd, wpa_supplicant's D-Bus policy, a firewall); the checklist is in
  [docs/wifi-direct.md](docs/wifi-direct.md). Mirroring to one: `luchctl mirror <TV>` says each step (Asking the TV…,
  Waiting for Allow on the TV, Connecting…); one TV at a time that way, and the laptop's Wi-Fi keeps its network
  where the card allows it.
- `fast` fails with «needs CAP_SYS_ADMIN»: *Allow the fast mode again* in the menu, `luchctl update now`, or the
  install again with the password (a new `luch-kms` has no capability until root's copy is made from it).
- Logs: `journalctl --user -u luchd -f`. `LUCH_PROBE=1` in the service environment prints
  per-stage latency.
- The receiver cannot control the computer: answer the notification, or check `LUCH_INPUT` is not `off`.
  Gamepads and stylus pressure need write access to `/dev/uinput` (`input` group, or the `steam-devices` udev
  rules).

## License

GPL-3.0-or-later. Latency techniques follow [Sunshine](https://github.com/LizardByte/Sunshine),
[Moonlight](https://github.com/moonlight-stream) and [ALVR](https://github.com/alvr-org/ALVR).
