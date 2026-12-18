# Notes for contributors and coding agents

Luch for Linux: the sender (`luchd`, a user service in Rust, and `luchctl`), the fast-mode capture helper
(`luch-kms`), a receiver (`luch-recv`), Luch's window (`luch-gui`) and the desktops' parts. The wire protocol is
[PROTOCOL.md](https://github.com/Luch-stream/luch-android/blob/main/PROTOCOL.md) in luch-android, with its JSON
Schemas: a change to the protocol goes there first, then here, then to luch-mac and luch-win. User documentation:
https://luch-stream.github.io/ (and `/llms.txt` there).

## Layout

- A Cargo workspace: `luch-proto` (the protocol's types, shared), `luchd` (the service; its D-Bus API `dev.luch.Luch1`
  is [docs/dbus.md](docs/dbus.md)), `luchctl` (the CLI), `luch-kms` (KMS capture, the only part with a capability),
  `luch-recv` (the receiver, GStreamer), `luch-latency` (the latency lab's analyser), `luch-gui`,
  `luch-integrations`.
- `gnome-extension/`, `browser-extension/`, `phosh-plugin/`, `packaging/` (RPM, the Plasma widget, Wi-Fi Direct's
  D-Bus policy), `contrib/` (the service file, file managers' menus, install and root tests).
- `docs/`: how each part works, and what each transport to TVs without Luch does ([airplay.md](docs/airplay.md),
  [miracast.md](docs/miracast.md), [wifi-direct.md](docs/wifi-direct.md), [other-tvs.md](docs/other-tvs.md),
  [audio.md](docs/audio.md), [latency-lab.md](docs/latency-lab.md)), a phone's camera as this computer's
  ([camera.md](docs/camera.md): `luchd/src/camera/`, PipeWire nodes through libpipewire opened at run time), and a
  phone's calls on the computer ([calls.md](docs/calls.md): `luchd/src/calls/`, D-Bus `dev.luch.Calls1`,
  `luchctl call`; a number or a name never goes into a log). Read the one for the part you change.

## Build and test

- Requirements and build dependencies: [docs/building.md](docs/building.md). `./install.sh` in a checkout builds and
  installs everything for your user.
- What CI runs (`.github/workflows/ci.yml`): `cargo fmt --check`, `cargo test --release --locked`, `cargo test
  --locked -p luch-recv` (also with `--no-default-features --features testing`), the Node tests of the extensions
  (`node --test browser-extension/test/*.test.js`, `gnome-extension/tests/*.mjs`, `luchd/tests/*.mjs`),
  `make check-integrations`, and the Phosh plugin's meson tests.
- Tests first: a failing test that shows the bug or the feature, then the code. TVs without Luch are tested against
  fakes in this repository that speak their real protocols (a fake Chromecast, Apple TV, Miracast sink); every
  feature also gets a [parity scenario](https://luch-stream.github.io/integrate/parity/).

## Things that are easy to get wrong

- A test against a fake is not a test on the device: say which one you ran.
- Never put real host names, IP addresses or user names in docs, tests or logs you post: use `Living room TV`,
  `Linux Laptop`, `192.168.1.x`.
- Crash reports are sent automatically: never log a pairing key, a token or a password.

## Parked work that needs hardware

Some Luch work is parked until someone with the device does it and verifies it live: game consoles as a source on a
receiver (Xbox, PlayStation, Switch), and features built but never checked on real TVs, GPUs and phones. See
https://luch-stream.github.io/integrate/needs-hardware/. Don't start it unless the person you work for has the
device; never claim it works without the live checks listed there.
