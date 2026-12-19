# A phone as this computer's webcam and microphone

A phone or tablet with Luch can give its camera and its microphone to a computer it is paired with
([PROTOCOL.md](https://github.com/Luch-stream/luch-android/blob/main/PROTOCOL.md), section 4q). On Linux `luchd` shows
them to every program as a webcam and a microphone, through PipeWire alone: no kernel module, no `v4l2loopback`.

```sh
luchctl connect "Pixel"            # once: pair with the phone (Luch open on it)
luchctl camera                     # the phones that offer a camera, and what is enabled
luchctl camera enable Pixel        # its camera and its microphone appear in programs' lists as "Pixel (Luch)"
luchctl camera enable Pixel mic    # the microphone alone (or: camera)
luchctl camera enable Pixel 1920x1080 60fps front
luchctl camera set Pixel back torch=on zoom=2   # on the running camera; also: next, lens=<id>
luchctl camera set Pixel 1280x720 30fps         # another size: the nodes are made anew
luchctl camera state Pixel
luchctl camera start Pixel         # on now, whether a program uses it or not; stop: off now
luchctl camera disable Pixel
```

## In Luch's window

The window (`luch-gui`) has a page for it: **Phone camera** under the receivers once a phone offers its camera, and
**Phone as a webcam** in the settings. For each phone it shows where its camera is (on, with its size, rate and lens;
waiting for a yes on the phone; or off, and why), and:

- not enabled: *Camera and microphone*, *Camera only*, *Microphone only*: which nodes to make;
- enabled: *Turn on now* / *Turn off* (`Start`, `Stop`), what the computer gets, the lens (as on the phone, or one of
  its lenses), the picture size and the frame rate, and *Remove from this computer*;
- while the camera is on: its picture, ten times a second (`Preview`), the torch where the lens has one, and the zoom
  up to the lens's largest (sent when the slider is let go).

Whether the phone asks its person each time is the phone's own setting for this computer (PROTOCOL.md 4q, 6: Ask,
Start at once, Never); the computer cannot change it. The window says when the phone started without asking
(`remembered`), and while it asks, that *Always allow* there makes it the last time.

The preview costs nothing while nobody looks: `luchd` makes a small copy of the pictures (480 pixels wide at most,
RGBA) only for three seconds after each `Preview`.

## What happens

- **Enabled**, a phone has two PipeWire nodes, there whether the phone is in reach or not (after a restart of
  `luchd` too: `~/.config/luch/cameras.json`), so that a program keeps its choice of them:
  `luch.camera.<phone id>` (`media.class = Video/Source`, `media.role = Camera`) and `luch.microphone.<phone id>`
  (`Audio/Source`), both described as `<phone's name> (Luch)`, with `node.network = true`,
  `device.icon-name = phone` and `device.form-factor` `webcam` and `microphone`. They are not marked
  `node.virtual`: the lists that leave virtual devices out would leave a real camera out.
- **Nothing is asked of the phone until a program opens a node.** PipeWire then takes the node from paused to
  streaming; `luchd` connects to the phone if it is not connected, opens its UDP ports, makes the key and sends
  `camera_start`. A program that opens the camera and the microphone together (a call) asks for both in one message
  (150 ms are waited for the second); the microphone's node alone asks for the microphone alone, and the phone opens
  no camera.
- **The phone's person agrees there** the first time (a notification: Allow, Always allow, Deny); `State` says
  `asking` meanwhile. A no is a no: `luchd` asks nobody again while the same program holds the node. It asks anew
  when the node was left and is opened again, or on `luchctl camera start`.
- **The media** is section 4's, sealed with AES-128-GCM, from the phone's address only. H.264 or HEVC (the first of
  what GStreamer decodes here that the phone encodes: a hardware decoder first, then H.264) is decoded, turned
  upright (the phone says how far its frames are to be turned, and says so again when it is turned) and fitted into
  the node's frame with borders, never stretched. The newest picture replaces one not taken yet. The sound (PCM in
  5 ms packets, or Opus) goes through the receiver's playout (`luch-recv`'s: its jitter buffer and concealment) into
  the microphone's node.
- **Five seconds after the last program left** (the node goes back to paused, and `luchd` waits that long for a
  program that opens it again), `camera_stop`. When the camera's program leaves and the microphone's stays, the camera
  goes off after the same five seconds and the microphone stays on.

The camera's node has one format: I420 at the size and rate it was enabled with (1280x720 at 30 by default). A phone
held upright gives an upright picture inside that frame, with borders left and right.

## State

`luchctl camera state` and `State(id)` give `state`: `off` (with `reason`), `connecting`, `asking` or `on` (with
`video` and `audio` as the phone said them in `camera_state`). The reasons of `off`:

| `reason` | Meaning |
|----------|---------|
| `idle` | nobody uses the nodes |
| `stopped` | stopped here (`Stop`) |
| `stopped_here`, `denied`, `dismissed`, `timeout`, `never`, `busy`, `no_permission`, `no_camera`, `background`, `failed` | the phone's, as PROTOCOL.md 4q lists them; `detail` has its words |
| `unreachable` | no connection to the phone (tried three more times, 3 s apart) |
| `disconnected` | the connection went while it was on |
| `no_answer` | the phone said nothing for 10 s after `camera_start` (90 s once it said `asking`) |
| `unsupported` | the Luch on the phone is older than section 4q |
| `disabled` | its nodes were taken away |

## D-Bus

`dev.luch.Camera1` on luchd's object: [dbus.md](dbus.md#phones-cameras-devluchcamera1).

## Requirements

- PipeWire with a session manager (WirePlumber) for the user's session; `libpipewire-0.3.so.0` is opened at run
  time, so `luchd` builds and runs the same without it (`Available` is then false). 0.3.48 (Ubuntu 22.04) and later:
  the structures used are the same since 0.3.
- An H.264 or HEVC decoder in GStreamer (`gstreamer1.0-libav`, or a VA-API or V4L2 one) for the camera; none for
  the microphone.
- A phone with Luch that has section 4q, paired with this computer (the camera is offered over TLS only).

## What is not there yet

- One format on the camera's node (I420, one size); programs that want another convert it themselves, as PipeWire's
  clients do.
- PipeWire restarted while `luchd` runs: the nodes are gone until `luchd` is restarted.
- A phone not connected since `luchd` started is not listed by `luchctl camera` unless it was enabled before:
  `luchctl connect` it once.
- Programs that read `/dev/video*` directly, without PipeWire, do not see the camera.

## Testing

`cargo test -p luchd camera` runs a fake phone against the camera's code: it answers with the protocol's examples,
checks every line `luchd` sends against the schemas, and sends sealed media. Where PipeWire with WirePlumber,
`gst-launch-1.0` with `pipewiresrc`, `pw-record`, `x264enc` and an H.264 decoder are installed and a PipeWire
session runs, the same tests also make the real nodes and read them with those programs; elsewhere (CI's image
included) those two say `skipped` and pass. Nothing here is a test with a real phone.

To look by hand: `gst-launch-1.0 pipewiresrc target-object=luch.camera.<phone id> ! video/x-raw ! videoconvert !
autovideosink` (the caps matter: without them `pipewiresrc` is not a video stream and the session manager finds it
no target), `pw-record --target luch.microphone.<phone id> take.wav`.
