# How it works

Luch («ray» in Russian) mirrors a Linux desktop to an Android TV / projector with the latency of
game streaming, not of screen casting. It is a small, system-integrated take on the
Sunshine/Moonlight idea: a daemon that finds receivers on the LAN, exposes itself on D-Bus, and
streams the screen and sound in a few milliseconds.

The parts of this repository, the path a picture takes, and what keeps it fast.

## Measured latency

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
| `luch-recv` | The other way round: this computer as a receiver. Another sender's screen (a phone, a Mac, another `luchd`) in a window, with its sound; pairs with a code like a TV ([luch-recv/README.md](../luch-recv/README.md)). |
| `luch-latency` | The latency lab: the test pattern, and the analyser of a phone's 240 fps video of both screens ([latency-lab.md](latency-lab.md)). |
| `luch-integrations` | Luch in the desktops: finds GNOME Shell, KDE Plasma, Phosh, GNOME Files and Dolphin, installs their part for one person from Luch's own copies, keeps it up to date, leaves a system package's alone. |
| `gnome-extension/` | GNOME Shell Quick Settings toggle «Luch». |
| `packaging/plasmoid/` | The KDE Plasma widget. |
| `phosh-plugin/` | The same toggle in Phosh's quick settings (phones: PinePhone, Librem 5, postmarketOS, ALT Mobile). |
| [`docs/dbus.md`](dbus.md) | D-Bus API reference. |
| [`docs/network.md`](network.md) | What Luch marks for Wi-Fi's queues, and how to make a router honour it. |

![luchctl: receivers and live latency](img/luchctl.png)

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

The sender alone stands its picture upright; a receiver shows what comes, fitted to its window. When the screen
turns into the other shape (a phone or tablet from portrait to landscape and back), a receiver shown the screen's own
shape gets a new `start` in the same session at the new size (720x1440, then 1440x720), as for a rung of another
size; a turn within the same shape (upside down, or onto the other side) goes on as it is. A receiver of a size of
its own (Cast, AirPlay the old way, Miracast, DLNA) keeps its 16:9 and gets the picture boxed again in it: bars at
the sides for a portrait screen, above and below for a landscape one. On a phone with a Rockchip VPU (PinePhone Pro,
luch-hantro-enc) and a wlroots compositor (Phosh), luchd copies the screen itself into the VPU's buffers (wlroots
screencopy): the VPU turns a screen on its side as it reads it, and a portrait screen (upright or upside down) goes
as the panel is. The VPU has no scaler, so the `start` says the size it encodes; a receiver that cannot decode that,
or one of a size of its own, gets frames in memory, scaled and boxed (720p for a TV that scales what it gets). The
VPU's bitrate is capped at 8 Mbit/s (`LUCH_VPU_KBPS`): such a phone's Wi-Fi lost a datagram in a thousand at 8 and
far more at 20, and every loss is a pause until the next IDR.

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
