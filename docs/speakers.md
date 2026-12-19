# TVs and speakers as this computer's sound outputs

With **TVs and speakers as sound outputs** on (Luch's settings, `luchctl speakers on`, or D-Bus `Speakers`), every
receiver that can play this computer's sound by itself shows up in the desktop's sound settings as an output, under
its own name. Pick it as the output (or move one program to it in pavucontrol, Helvum, GNOME's or KDE's sound
settings), and that sound plays on the TV or speaker. Nothing to start by hand: playing into the output starts the
show, and the show stops 15 s after the program goes quiet.

| Receiver | As an output | How the sound gets there |
|---|---|---|
| Luch receiver (TV, phone, computer) with sound alone (`modes` has `audio`) | yes | Luch's own stream, about the delay of a show |
| Google Cast TV or speaker | yes | Cast Streaming's audio app; a speaker group, or a speaker without it, fetches a live stream (seconds behind) |
| AirPlay TV or speaker | yes | AirPlay audio (about 2 s behind, as AirPlay always is) |
| DLNA renderer | yes | a live HTTP stream it fetches, seconds behind |
| Miracast | **no** | a Miracast sink always takes a picture, and a TV switches to its Miracast input to show it: it would be no speaker |

A TV with several of these ways is one output; the way it plays the sound is the one `Mirror(id, "audio")` takes
(`tv::RANKING`). A browser tab (web receiver) and a Luch receiver too old to play sound alone are left out.

## What happens

- Each output is a null sink made with `pactl load-module module-null-sink`, as `luch_cast` is for a show: 48 kHz,
  stereo, 16-bit, its monitor taken before its volume (`monitor.channel-volumes=false`), never suspended. Its node is
  `luch_spk_<kind>_<hash>` (from the receiver's stable id: the same after a restart), its description the receiver's
  name, `device.icon_name=network-wireless`, `device.form_factor` `tv` or `speaker`, `luch.receiver=1`.
- A receiver that is not heard on the network for 90 s loses its output (one missed mDNS answer does not make it
  flap); one that gains or loses a way (its Luch app found beside its Cast) keeps the same output. While its show
  plays the output stays whatever discovery says.
- A program plays into the output (a stream on it that is not paused, `Corked: no`): luchd starts a show of sound
  only to that receiver, as `Mirror(id, "audio")`, recording **that output's monitor** and nothing else. The default
  output is not touched: no `luch_cast`, nothing moved, other programs play where they did.
- Nothing has played into it for 15 s: the show stops. A pause between songs keeps it.
- Another show already runs to that receiver (its screen, or sound started by hand): the output does not fight it;
  the sound played into it goes nowhere until that show ends.
- The receiver ended the show (stopped on the TV, another phone took it), or it would not start: it is not started
  again under the person; the next time the program stops and plays again it is, or after 30 s.
- The output's volume moves the receiver's volume **by steps**, as the volume keys do in a show (volume.rs): never
  the level itself, so a slider at 100 % does not make the TV loud. The output starts at 50 % so it can go both ways;
  the sound is recorded before its volume and not turned down twice. A receiver that takes no volume says so in the
  log.
- The volume keys of a screen's show (`luch_cast`) leave a speaker's show alone.
- If the default output is one of these, a screen's show started meanwhile records it as it is (no `luch_cast`).
- Off: every output goes, a show it started stops. Outputs a luchd before left behind (a crash) are unloaded at the
  next start.

## D-Bus and luchctl

- `Speakers` (`b`, read/write, default `false`), saved in `~/.config/luch/speakers`.
- `SpeakerSinks() → s`: `[{"id", "name", "sink", "made", "playing", "show"}]`, `show` one of `idle`, `starting`,
  `playing`, `other` (another show runs there), `resting` (it would not start or the receiver ended it).
- `luchctl speakers [on|off]`; with no argument it prints the setting and each output.

## Needs

`pactl` (PipeWire's PulseAudio server or PulseAudio) and GStreamer's `pulsesrc`, as every show's sound does.
`LUCH_AUDIO_CAPTURE=pipewire` records the output with `pipewiresrc` instead, as it does for a show (docs/audio.md).

## Tested

- Unit tests (`luchd/src/speakers.rs`): node names, quoting of names, outputs coming and going late, a TV that gains
  a way, the start/stop steps, a show another started, a show the receiver ended, paused streams, leftovers, the
  capture of that sink only, the claims, volume by steps.
- `tools/speakers-test.sh`: on a computer with PipeWire, a luchd of its own (its own config, no other receiver) and
  a `luch-recv` on 127.0.0.1 as the receiver: the output appears, a tone played into it is heard by the receiver, the
  default output is unchanged, the show stops after the quiet, the output goes when it is turned off.
