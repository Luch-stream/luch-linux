# Install, update, remove

How Luch gets onto a Linux computer, how it keeps itself up to date and how to take it away. Building it yourself: [building.md](building.md).

## Install

1. Open a terminal, paste this line and press Enter. It asks for your password once.

   ```sh
   curl -fsSL https://github.com/Luch-stream/luch-linux/releases/latest/download/install.sh | sh
   ```

2. Open **Luch** on the TV, then **Luch** in the applications menu of this computer, and pick the TV.

Luch does not care which Linux or desktop it runs on: the same window (the receivers, showing the screen, the
settings; English, Ukrainian, Russian), an icon in the system tray (what is shown, the TVs, *Open Luch*) and `luchctl`
in a terminal work everywhere. Luch in your desktop's own places is your choice, from the window's **Settings →
Desktop integration** ([desktop-integration.md](desktop-integration.md)): the menu in GNOME's top-right corner, KDE Plasma's widget, Phosh's tile, *Show on TV*
in GNOME Files and Dolphin.

<img src="img/menu.png" width="420" alt="The top-right menu: Luch, with Living room TV and Bedroom projector">

On the TV, Luch comes from [luch-android](https://github.com/Luch-stream/luch-android). When a new version is out, the
window and the menu say **Update to …**: one click, and it does not interrupt a show. Steam Deck: the **Install Luch** shortcut from the site, with a panel for Game Mode (see [Steam Deck](#steam-deck) below, and [luch-deck](https://github.com/Luch-stream/luch-deck)). The password is
for what only the system can do: missing system packages, the fast mode's permission to read the screen, network
discovery and the firewall; say no and Luch still installs, without the fast mode.

## Updates

Once a day luchd asks GitHub which release is the latest; nothing about this computer goes with the question. When a
new one is out, one notification says so, the menu shows **Update to …** and `luchctl` prints a line.

<img src="img/update.png" width="420" alt="The Luch menu with Update to 0.5.1">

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
