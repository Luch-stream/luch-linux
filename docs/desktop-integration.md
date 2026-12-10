# Desktop integration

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
all the time: what is shown with **Stop**, the TVs to show this screen on, **Open Luch**. *Show tray icon* in the
settings, `luchctl tray on|off|auto`, or `TrayIcon` over D-Bus; on `auto` (the default) it is off where Luch's GNOME
extension or KDE widget is on, so Luch is not in the panel twice, and on GNOME Shell, which shows tray icons only with
an extension such as AppIndicator.
