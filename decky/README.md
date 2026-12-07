# Decky Luch

A [Decky Loader](https://decky.xyz) plugin for [Luch](https://altlinux.space/toxblh/luch-linux): mirror the Steam Deck's
screen to a TV or projector from the Quick Access menu. Pick a receiver, a mode and a size; start and stop; choose
whether the Deck keeps playing sound.

It talks to the `luchd` daemon over the session bus (`dev.luch.Luch1`) with `busctl`, so `luchd` has to run: the Luch
Flatpak (`toxblh.luch.Luch`) or a native install.

Build: `pnpm install && pnpm build`, then copy the folder to `~/homebrew/plugins/Luch`.

## Requirements

`luchd` with `MirrorSized`, `Sources` and `LocalAudio` (D-Bus, see `docs/dbus.md`) gives the full panel; an older
`luchd` works with a fixed 1080p and the modes it has. The fast mode on a sandboxed `luchd` (Flatpak) needs the
helper this plugin starts (`luch-kms --serve`): root's copy in `/var/lib/luch/helper`, which this plugin (or
`luch-setup`) fetches from the release, checked against its SHA-256. It never starts or copies a file from the user's
Flatpak (packaging/flatpak/README.md, *What runs as root*). Tests: `python3 -m unittest discover -s decky/tests`.
