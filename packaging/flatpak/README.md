# Luch Flatpak and the Steam Deck setup

`toxblh.luch.Luch.yml` builds `luchd`, `luchctl` and `luch-kms` with a minimal FFmpeg (VA-API encoders only).
Besides the daemon it carries what a Steam Deck needs, so one file is the whole install:

- `deck/luch-setup`: puts the Decky Loader plugin (and Decky Loader itself, if it is missing, after a
  confirmation) and a user service for `luchd` on the host. What needs root runs through `pkexec`.
  `luch-setup --list` / `--dry-run` / `--remove`.
- `deck/decky-plugin`: the built plugin from `../../decky` (`pnpm build`, copy `dist/index.js`).
- the fast-mode helper (`luch-kms` and the two FFmpeg libraries it needs) under `/app/share/luch/helper`:
  Decky starts root's copy of it (`/var/lib/luch/helper`, below) as root, `luchd` in the sandbox talks to it through
  `$XDG_RUNTIME_DIR/luch/kms.sock`.
- `deck/deckyheal/luch-deck-root.sh`: the root side (below).

Build (crates are vendored offline):

    cargo vendor --locked packaging/flatpak/vendor      # at the repo root
    cd packaging/flatpak
    flatpak-builder --user --install-deps-from=flathub --force-clean --repo=repo build toxblh.luch.Luch.yml
    flatpak build-bundle repo luch.flatpak toxblh.luch.Luch

## Steam Deck: how a user installs it

1. On the Deck, in Desktop Mode, open the Luch site and download **Install Luch** (`deck/Install-Luch.desktop`, a shortcut).
2. Double-click it: it runs `deck/install.sh`, which downloads `luch.flatpak` from GitHub (ALS if GitHub does not answer),
   checks its checksum, installs the Flatpak (`toxblh.luch.Luch`) and starts `luch-setup`.
3. `luch-setup` asks for the password once and installs (a window with the progress): Decky Loader (installed or updated, from ALS,
   then GitHub), the Luch plugin, `luch-deckyheal` (a root timer that puts the plugin back and restarts or reinstalls Decky Loader if a
   SteamOS update broke them, and takes a new release when the Flatpak was updated), the Luch widget for the system tray
   (`deck/plasmoid`), and `luchd` as a service of the session.
4. Open the widget in the tray (Desktop Mode) or the Decky tab in Game Mode.

`luch-setup --remove` takes it all away. Release files (`luch.flatpak`, `luch.flatpak.sha256`, `install.sh`) are published
as the `deck-latest` release.

## What runs as root, and where it comes from

The Flatpak is installed for the user (`~/.local/share/flatpak`), so any program running as that user can change its
files. Root therefore never runs, copies or trusts a file from it (issue #26). Three things run as root on a Deck: the
password step of `luch-setup`, the Decky plugin (Decky runs it as root, and it starts `luch-kms --serve`), and
`luch-deckyheal` every 15 minutes. All of them take what they install from a `luch.flatpak` that root downloads
itself:

1. root downloads `luch.flatpak` and `luch.flatpak.sha256` from the `deck-latest` release over HTTPS (GitHub, then
   ALS) and refuses a file whose SHA-256 does not match;
2. it unpacks it into a Flatpak installation of its own (`FLATPAK_USER_DIR` in a `mktemp -d` folder only root can
   open; `--no-deps`, nothing runs from there);
3. `deckyheal/luch-deck-root.sh install` from that copy puts, as root's files, the helper into `/var/lib/luch/helper`,
   a copy of the plugin into `/var/lib/luch/plugin`, the self-heal scripts into `/var/lib/luch`, and records the
   release (`/var/lib/luch/release`: its SHA-256 and commit);
4. the plugin in Decky's folder is copied from `/var/lib/luch/plugin` as root's files; the Decky plugin starts only
   `/var/lib/luch/helper/luch-kms`, and only when it, every library next to it and every folder above them are root's,
   none is a link and no one else can write them.

The user's Flatpak is only a sign: when its commit is not the one recorded, `luch-deckyheal` asks the release for its
SHA-256 (a few bytes) and, when that changed, does 1-3 again (not during a show, though at most 6 hours later: what
says a show runs is the user's own luchd). A release that fails to download or install is tried again later, each
time twice as late (15 minutes up to a day). Everywhere root downloads a release (luch-setup, the heal, the plugin)
it takes the SHA-256 the first source that answers publishes (GitHub; ALS only when GitHub cannot be reached) and
then only the luch.flatpak with that SHA-256: a source still serving another one (ALS not yet updated) is skipped,
and a release root installed before and replaced since is never installed again. A Flatpak that is not the published
release (a developer's build) leaves root's copy as it is, with a line in `journalctl -u luch-deckyheal`. A plugin from
the Decky store does 1-3 itself when `/var/lib/luch/helper` is missing. A Deck set up by an older Luch (no
root's `luch-deck-root.sh` yet) is moved over by `luch-deckyheal` on its next run: it does 1-3 itself.

Root follows no path the user controls in the home folder. Decky Loader's binary, version file, unit copy and
`~/.steam/steam/.cef-enable-remote-debugging` are written (and an old `~/homebrew/services` removed) as the user. The
plugin folder is reached from the home folder with every step opened without following a link (`~/homebrew`,
`~/homebrew/plugins` and the plugin's own folder), and root's copy is made, given its owner and modes, and renamed
into place relative to those opened folders: a link the user puts there, before or while root works, is refused or
replaced, never followed. Only a folder named with letters, digits, spaces and `._-` is taken as the plugin's. Decky's
settings file is reached the same way and written as a new file renamed over the old one, so a link or another file
there is replaced, not written through or cut short. The plasma folders an older store plugin made root's are given
back without following links. Decky's own unit is written from a template, never downloaded nor taken from the copy in
`~/homebrew/services/.systemd`. Decky Loader's binary comes only from Decky's release on GitHub (there is no mirror
for it), only from that release's download URL, with a tag of Decky's shape and only when it matches the SHA-256
GitHub publishes for it in the same answer (GitHub's latest release). A Loader there that is newer (a prerelease
the user chose) is kept. What root reads
in the home folder it opens without blocking (a FIFO there hangs nothing) and only
as a plain file, at most a set size. Installs take root's lock (`/var/lib/luch/.lock`, 0600), and a deploy that
stopped half-way leaves nothing Decky would load. The helper starts with root's `HOME`, no `XDG_*` and no Mesa shader cache, so Mesa
reads nothing from the user's home. Of the user's Flatpak only a commit (64 hex digits) is ever read.

What this does not change: Decky Loader itself lives in `~/homebrew`, which Decky's installer gives to the user, and
runs `~/homebrew/services/PluginLoader` and every plugin's `main.py` as root. A program running as the user can replace
those (rename `~/homebrew` and put another one there). That is Decky Loader's design, for every Decky plugin; Luch adds
no way to root of its own. The setup's password step itself is started from the user's Flatpak (`luch-setup`), as any
program that asks for the password is: a program that can change it could also just show its own password dialog.

## Releasing deck-latest

No CI publishes the Deck release: it is uploaded by hand, to GitHub (`Luch-stream/luch-linux`, release `deck-latest`)
and to ALS (`altlinux.space/Luch/luch-linux`, release `deck-latest`). Every Deck asks for `luch.flatpak.sha256` first
and takes only a `luch.flatpak` with that SHA-256, so the order matters:

1. build `luch.flatpak` from the commit to release; `sha256sum luch.flatpak > luch.flatpak.sha256`;
2. GitHub: upload `luch.flatpak`, then `luch.flatpak.sha256` (`gh release upload deck-latest luch.flatpak --clobber`,
   then the same for `luch.flatpak.sha256`);
3. ALS, right after: `luch.flatpak`, then `luch.flatpak.sha256`. Until ALS has both, a Deck that cannot reach GitHub
   keeps the release it has (an older one on ALS is never taken for the new one); keep this window short;
4. then `install.sh` and `Install-Luch.desktop`, when they changed;
5. last, the Decky plugin store entry, once both sources serve the new pair.

Going back to an earlier release needs a new build of it (a new SHA-256): a Deck never installs again a luch.flatpak
it installed before and replaced since.

Tests: `packaging/flatpak/deck/tests/deck-root-test.sh` (root, in a throwaway container) and
`python3 -m unittest discover -s decky/tests`.
