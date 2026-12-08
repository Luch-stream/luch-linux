#!/bin/bash
# Luch Decky self-heal, run as root by luch-deckyheal.timer (boot, then every 15 minutes). It puts back what a SteamOS or
# Steam update took away: Decky Loader itself (unit, binary, a loader that does not answer) and the Luch plugin.
# Everything it does goes to the journal: journalctl -u luch-deckyheal
# It takes nothing from the user's Flatpak or home folder (any program of the user's may change them): the plugin and
# the helper come from root's own copies in /var/lib/luch, which luch-deck-root.sh fills from a release it downloads
# and checks itself.
set -u
. /etc/luch/heal.conf                      # LUCH_USER=<the Deck user>, LUCH_MANAGE_DECKY=0|1
LUCH_MANAGE_DECKY=${LUCH_MANAGE_DECKY:-0}
HOME_DIR=$(getent passwd "$LUCH_USER" | cut -d: -f6)
HB=$HOME_DIR/homebrew
ROOT=/var/lib/luch/luch-deck-root.sh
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

# 1. Decky's unit file vanished from /etc: written again as Decky's release unit is (the copy Decky keeps next to its
#    binary is in the user's folder, and this unit runs as root).
UNIT=/etc/systemd/system/plugin_loader.service
if [ ! -f "$UNIT" ] && [ -x "$HB/services/PluginLoader" ]; then
    say "plugin_loader.service was missing, restoring it"
    cat > "$UNIT" <<UNIT
[Unit]
Description=SteamDeck Plugin Loader
After=network.target
[Service]
Type=simple
User=root
Restart=always
KillMode=process
TimeoutStopSec=15
ExecStart=$HB/services/PluginLoader
WorkingDirectory=$HB/services
Environment=UNPRIVILEGED_PATH=$HB
Environment=PRIVILEGED_PATH=$HB
Environment=LOG_LEVEL=INFO
[Install]
WantedBy=multi-user.target
UNIT
    systemctl daemon-reload; systemctl enable --now plugin_loader
fi

uid=$(id -u "$LUCH_USER")
as_user() { runuser -u "$LUCH_USER" -- env XDG_RUNTIME_DIR=/run/user/$uid DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus "$@"; }
showing() {
    as_user busctl --user --json=short --timeout=10 call dev.luch.Luch1 /dev/luch/Luch1 dev.luch.Luch1 Receivers 2>/dev/null |
        head -c 1048576 |
        python3 -I -c 'import json, sys; sys.exit(0 if any(r[7] for r in json.load(sys.stdin)["data"][0]) else 1)' 2>/dev/null
}
# A show postpones a new release or a new plugin, at most 6 hours: what says a show runs is the user's own luchd.
# $POSTPONED holds when it began to say so; it goes only when no show runs, so past 6 hours nothing waits any longer
# until luchd says no show runs. Decided once per run: every step of this run sees the same answer.
POSTPONED=/var/lib/luch/postponed
POSTPONE=
postpone() {
    local since
    if [ -z "$POSTPONE" ]; then
        POSTPONE=1
        if ! showing; then rm -f "$POSTPONED"
        else
            since=$(head -c 32 "$POSTPONED" 2>/dev/null)
            case $since in '' | *[!0-9]*) since=$(date +%s); echo "$since" >"$POSTPONED" 2>/dev/null ;; esac
            if [ $(($(date +%s) - since)) -ge 21600 ]; then
                say "a show has been said to run since $(date -d "@$since" 2>/dev/null || echo "$since"): not waiting for it any longer"
            else POSTPONE=0; fi
        fi
    fi
    return "$POSTPONE"
}
installed=$(as_user flatpak info -c toxblh.luch.Luch 2>/dev/null || true)
# Only a commit (64 hex digits) is passed on from the user's Flatpak; anything else is no sign of a release.
commit=$installed
case $commit in *[!0-9a-f]*) commit= ;; *) [ ${#commit} = 64 ] || commit= ;; esac

# 1b. An install made by an older Luch: its heal put this script here, but there is no root's luch-deck-root.sh yet
#     (and the plugin and helper there are copies the user owns). The release is downloaded, checked and installed from
#     here, as luch-setup's password step does: no need to run luch-setup again.
RELEASES="https://github.com/Luch-stream/luch-linux/releases/download/deck-latest https://altlinux.space/Luch/luch-linux/releases/download/deck-latest"
hex64() { case $1 in *[!0-9a-f]*) return 1 ;; esac; [ ${#1} = 64 ]; }
bootstrap() {
    local T base want got sha='' rel S rc=1
    T=$(mktemp -d) || return 1
    # The SHA-256 published by the first source that answers (GitHub, ALS only when GitHub cannot be reached), then
    # only the luch.flatpak with that SHA-256, from whichever source has it: a source behind is never taken.
    want=
    for base in $RELEASES; do
        want=$(curl -fsSL --proto =https --proto-redir =https --max-filesize 4096 -m 30 "$base/luch.flatpak.sha256" 2>/dev/null |
            head -c 4096 | cut -d' ' -f1)
        hex64 "$want" && break
        want=
    done
    for base in $RELEASES; do
        [ -n "$want" ] || break
        rm -f "$T/luch.flatpak"
        if curl -fsSL --proto =https --proto-redir =https --max-filesize 268435456 -m 300 -o "$T/luch.flatpak" "$base/luch.flatpak"; then
            got=$(sha256sum <"$T/luch.flatpak" | cut -d' ' -f1)
            if [ "$got" = "$want" ]; then sha=$got; break; fi
            say "$base: luch.flatpak is not the published release"
        fi
    done
    if [ -z "$sha" ]; then
        say "no source gave the published luch.flatpak"
    elif FLATPAK_USER_DIR="$T/fp" flatpak install --user --no-deps --noninteractive -y "$T/luch.flatpak" 2>&1 &&
        rel=$(FLATPAK_USER_DIR="$T/fp" flatpak info --user -c toxblh.luch.Luch) && hex64 "$rel"; then
        S=$T/fp/app/toxblh.luch.Luch/current/active/files/share/luch
        bash "$S/deckyheal/luch-deck-root.sh" install "$S" "$sha" "$rel"; rc=$?
    else
        say "flatpak could not unpack luch.flatpak"
    fi
    rm -rf "$T"
    return $rc
}
# After a failure it is tried again later, each time twice as late (15 minutes, 30, an hour... at most a day).
BFAIL=/var/lib/luch/failed-bootstrap
if [ -n "$installed" ] && { [ ! -x "$ROOT" ] || [ "$(stat -c %u "$ROOT")" != 0 ]; }; then
    n=0 next=0
    read -r n next <"$BFAIL" 2>/dev/null
    case $n$next in '' | *[!0-9]*) n=0 next=0 ;; esac
    if [ "$(date +%s)" -lt "$next" ]; then
        say "no root's luch-deck-root.sh; the release failed $n time(s), tried again after $(date -d "@$next" 2>/dev/null || echo "$next")"
    else
        say "no root's luch-deck-root.sh (an install by an older Luch): taking the release"
        if bootstrap; then
            say "the release is installed"; rm -f "$BFAIL"
        else
            n=$((n + 1)); d=86400; [ "$n" -le 7 ] && d=$((900 << (n - 1)))
            mkdir -p /var/lib/luch && printf '%s %s\n' "$n" "$(($(date +%s) + d))" >"$BFAIL"
            say "the release was not installed; tried again in $((d / 60)) minutes"
        fi
    fi
fi

# 2. A new release: the user's Flatpak is not the commit root installed last (the user's Flatpak is only a sign here).
#    luch-deck-root.sh downloads the release, checks its SHA-256 and takes the helper, the plugin and these scripts from
#    it. Not while a show runs (the helper and Decky Loader restart): the next run does it.
restart=0
if [ -n "$installed" ] && [ -x "$ROOT" ]; then
    if postpone; then
        say "a show is running: a new release is looked for at the next check"
    else
        "$ROOT" update "$commit"
        case $? in
            0) say "a new release is installed"; restart=1 ;;
            3) ;;
            *) say "the new release was not installed; the helper stays as it is" ;;
        esac
    fi
fi

# 2b. The plugin in Decky must be root's copy, whole and root's own (an older Luch copied the user's files there): put
#     back at once when a file is missing, else not during a show.
if [ -x "$ROOT" ] && ! "$ROOT" deployed "$LUCH_USER"; then
    # Whether a file of it is missing, looked at by root's script without following a link or opening a FIFO there.
    missing=0; "$ROOT" missing "$LUCH_USER" && missing=1
    if [ "$missing" = 1 ] || ! postpone; then restart=1
    else say "the plugin in Decky is not root's copy; a show is running, at the next check"; fi
fi
if [ "$restart" = 1 ]; then
    say "putting root's copy of the Luch plugin into Decky"
    systemctl stop plugin_loader; pkill -x luch-kms || true; sleep 1
    "$ROOT" deploy "$LUCH_USER"
    systemctl start plugin_loader
fi

# 2d. luchd runs the Flatpak it started from until it restarts: after an update, restart it (not during a show).
running=$(as_user flatpak ps --columns=child-pid,commit 2>/dev/null | while read -r pid commit; do
    tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -q -- '-- luchd' && echo "$commit"; done | head -n1)
if [ -n "$installed" ] && [ -n "$running" ] && [ "${installed#"$running"}" = "$installed" ]; then
    if postpone; then say "luchd runs an older Flatpak; a show is running, restarting it at the next check"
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
