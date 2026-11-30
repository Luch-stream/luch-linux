#!/bin/bash
# Luch Decky self-heal, run as root by luch-deckyheal.timer (boot, then every 15 minutes). It puts back what a SteamOS or
# Steam update took away: Decky Loader itself (unit, binary, a loader that does not answer) and the Luch plugin.
# Everything it does goes to the journal: journalctl -u luch-deckyheal
set -u
. /etc/luch/heal.conf                      # LUCH_USER=<the Deck user>, LUCH_MANAGE_DECKY=0|1
LUCH_MANAGE_DECKY=${LUCH_MANAGE_DECKY:-0}
HOME_DIR=$(getent passwd "$LUCH_USER" | cut -d: -f6)
HB=$HOME_DIR/homebrew
# The folder that holds the Luch plugin (a store install may name it otherwise), else Luch.
PLUG=$HB/plugins/Luch
for d in "$HB"/plugins/*/; do
    if grep -qs '"name": *"Luch' "${d}plugin.json"; then PLUG=${d%/}; break; fi
done
BACKUP=/var/lib/luch/plugin
STAMP=/var/lib/luch/decky-reinstall
say() { echo "luch-deckyheal: $*"; }

# Healthy: the binary is there, the unit is active, and the loader answers on its port (it needs a few seconds after a start).
loader_ok() {
    local i
    [ -x "$HB/services/PluginLoader" ] || return 1
    for i in 1 2 3 4 5 6; do
        systemctl is-active --quiet plugin_loader && curl -s -m 3 -o /dev/null http://127.0.0.1:1337/ && return 0
        sleep 2
    done
    return 1
}

# 1. Decky's unit file vanished from /etc: Decky keeps a copy of it next to the binary.
UNIT=/etc/systemd/system/plugin_loader.service
if [ ! -f "$UNIT" ] && [ -f "$HB/services/.systemd/plugin_loader-release.service" ]; then
    say "plugin_loader.service was missing, restoring it"
    sed "s|\${HOMEBREW_FOLDER}|$HB|" "$HB/services/.systemd/plugin_loader-release.service" > "$UNIT"
    systemctl daemon-reload; systemctl enable --now plugin_loader
fi

# 2. The plugin: put it back from the copy luch-setup keeps, if a file it needs is gone.
need=0
for f in main.py dist/index.js plugin.json helper/luch-kms; do [ -e "$PLUG/$f" ] || need=1; done
if [ "$need" = 1 ] && [ -f "$BACKUP/main.py" ] && [ -d "$HB/plugins" ]; then
    say "the Luch plugin was damaged or removed, restoring it"
    rm -rf "$PLUG"; mkdir -p "$PLUG"; cp -a "$BACKUP/." "$PLUG/"
    systemctl restart plugin_loader
fi

# 2b. The plugin and its fast-mode helper must be the ones that ship with the installed Flatpak: luch-setup copies them
#     at install only, and a Flatpak update brings a new panel and fixes to the helper. Not while a show runs (the
#     restart of Decky Loader would end it): the next run does it.
showing() {
    local uid; uid=$(id -u "$LUCH_USER")
    runuser -u "$LUCH_USER" -- env XDG_RUNTIME_DIR=/run/user/$uid DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus \
        busctl --user --json=short call dev.luch.Luch1 /dev/luch/Luch1 dev.luch.Luch1 Receivers 2>/dev/null |
        python3 -c 'import json, sys; sys.exit(0 if any(r[7] for r in json.load(sys.stdin)["data"][0]) else 1)' 2>/dev/null
}
LOC=$(runuser -u "$LUCH_USER" -- flatpak info --show-location toxblh.luch.Luch 2>/dev/null || true)
NEW=$LOC/files/share/luch
stale=
if [ -n "$LOC" ] && [ -f "$NEW/helper/luch-kms" ] && [ -d "$PLUG/helper" ]; then
    cmp -s "$NEW/helper/luch-kms" "$PLUG/helper/luch-kms" || stale="the helper"
    for f in main.py dist/index.js plugin.json; do
        [ -f "$NEW/decky-plugin/$f" ] && ! cmp -s "$NEW/decky-plugin/$f" "$PLUG/$f" && stale="${stale:+$stale and }the plugin" && break
    done
fi
if [ -n "$stale" ] && showing; then
    say "$stale in Decky differ from the Flatpak; a show is running, updating at the next check"
elif [ -n "$stale" ]; then
    say "$stale in Decky differ from the Flatpak, updating"
    systemctl stop plugin_loader; pkill -x luch-kms || true; sleep 1
    [ -d "$NEW/decky-plugin" ] && cp -a "$NEW/decky-plugin/." "$PLUG/"
    cp -a "$NEW/helper/." "$PLUG/helper/" && chmod 755 "$PLUG/helper/luch-kms"
    rm -rf "$BACKUP"; cp -a "$PLUG" "$BACKUP"
    systemctl start plugin_loader
fi

# 2d. luchd runs the Flatpak it started from until it restarts: after an update, restart it (not during a show).
uid=$(id -u "$LUCH_USER")
as_user() { runuser -u "$LUCH_USER" -- env XDG_RUNTIME_DIR=/run/user/$uid DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus "$@"; }
installed=$(as_user flatpak info -c toxblh.luch.Luch 2>/dev/null || true)
running=$(as_user flatpak ps --columns=child-pid,commit 2>/dev/null | while read -r pid commit; do
    tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -q -- '-- luchd' && echo "$commit"; done | head -n1)
if [ -n "$installed" ] && [ -n "$running" ] && [ "${installed#"$running"}" = "$installed" ]; then
    if showing; then say "luchd runs an older Flatpak; a show is running, restarting it at the next check"
    else say "luchd runs an older Flatpak, restarting it"; as_user systemctl --user restart luchd-flatpak.service || true; fi
fi

# 2c. SteamOS ships Avahi with publishing off, so luchd cannot announce this Deck as a sender; switch it on again after an update.
if grep -qsE '^disable-(user-service-)?publishing=yes' /etc/avahi/avahi-daemon.conf; then
    say "Avahi publishing was switched off, turning it on so that receivers see this Deck"
    sed -i -E 's/^(disable-(user-service-)?publishing)=yes/\1=no/' /etc/avahi/avahi-daemon.conf
    systemctl restart avahi-daemon
    runuser -u "$LUCH_USER" -- systemctl --user restart luchd-flatpak.service 2>/dev/null || true
fi

# 3. Decky Loader does not run or does not answer: restart it. It is reinstalled only when there is no Loader at all, or
#    with LUCH_MANAGE_DECKY=1 (a modified Loader, such as the Russian build, must not be replaced by the official one).
if ! loader_ok; then
    say "Decky Loader is not healthy, restarting it"
    systemctl restart plugin_loader 2>/dev/null; sleep 20
    if ! loader_ok && { [ "$LUCH_MANAGE_DECKY" = 1 ] || [ ! -x "$HB/services/PluginLoader" ]; }; then
        last=$(cat "$STAMP" 2>/dev/null || echo 0)
        if [ $(( $(date +%s) - last )) -lt 43200 ]; then
            say "Decky Loader is still down; it was reinstalled less than 12 hours ago, waiting"
        else
            date +%s > "$STAMP"
            LUCH_USER=$LUCH_USER /var/lib/luch/luch-decky-install.sh && loader_ok && say "Decky Loader is back" ||
                say "Decky Loader is still not answering"
        fi
    fi
fi

# 4. This script follows the Flatpak too (luch-setup installed it once): the new one runs from the next check.
if [ -n "$LOC" ] && [ -f "$NEW/deckyheal/luch-deckyheal.sh" ] && ! cmp -s "$NEW/deckyheal/luch-deckyheal.sh" "$0"; then
    say "a newer self-heal script came with the Flatpak, taking it"
    install -m755 "$NEW/deckyheal/luch-deckyheal.sh" /var/lib/luch/luch-deckyheal.sh
    install -m755 "$NEW/deckyheal/luch-decky-install.sh" /var/lib/luch/luch-decky-install.sh
fi
