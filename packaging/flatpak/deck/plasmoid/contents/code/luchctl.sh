#!/bin/sh
# luchctl for the Luch widget, however Luch was installed: install.sh (~/.local/bin, or ~/.cargo/bin for a build), a
# package (PATH), or the Flatpak. Also what the widget's buttons do when there is no luchd to talk to:
#   --start     start luchd's user service (install.sh's luchd.service, or the Flatpak's luchd-flatpak.service)
#   --install   open a terminal with the usual install (install.sh: no Flatpak), as the README says
# "luch-widget: no-luch" on stderr and exit 127: Luch is not installed.
URL=https://github.com/Luch-stream/luch-linux/releases/latest/download/install.sh

case "${1:-}" in
--start)
    systemctl --user start luchd.service 2>/dev/null || systemctl --user start luchd-flatpak.service
    exit
    ;;
--install)
    cmd="(curl -fsSL $URL || wget -qO- $URL) | sh; echo; printf '%s' 'Enter: '; read x"
    for t in konsole kgx gnome-terminal xfce4-terminal xterm; do
        command -v "$t" >/dev/null 2>&1 || continue
        case $t in
        konsole | xfce4-terminal | xterm) exec "$t" -e sh -c "$cmd" ;;
        *) exec "$t" -- sh -c "$cmd" ;;
        esac
    done
    echo "luch-widget: no terminal to install in; run: curl -fsSL $URL | sh" >&2
    exit 1
    ;;
esac

for c in "$HOME/.local/bin/luchctl" "$HOME/.cargo/bin/luchctl"; do
    [ -x "$c" ] && exec "$c" "$@"
done
c=$(command -v luchctl 2>/dev/null) && exec "$c" "$@"
if command -v flatpak >/dev/null 2>&1 && flatpak info toxblh.luch.Luch >/dev/null 2>&1; then
    exec flatpak run --command=luchctl toxblh.luch.Luch "$@"
fi
echo "luch-widget: no-luch" >&2
exit 127
