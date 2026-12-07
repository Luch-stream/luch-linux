#!/bin/bash
# The root side of Luch on a Steam Deck. It lives in /var/lib/luch, root's, as everything it installs does.
#
# Root never runs, copies or trusts a file from the Deck user's Flatpak (~/.local/share/flatpak, which any program
# running as that user may change; issue #26). What it installs comes from a luch.flatpak that root downloads itself,
# over HTTPS, checks against the release's SHA-256 and unpacks into a Flatpak installation of its own in a folder only
# root can open. The user's Flatpak is only looked at (its commit) as a sign that a new release may be out.
#
#   luch-deck-root.sh install SHARE SHA256 COMMIT   take the helper, the plugin and these scripts from SHARE, the
#                                                   share/luch of a release root unpacked (luch-setup, the plugin)
#   luch-deck-root.sh update [COMMIT]               a new release, when COMMIT (the user's Flatpak) is not the one
#                                                   installed: download, check, unpack, install. Exit 0 when it
#                                                   installed one, 3 when there was nothing new, else it failed
#   luch-deck-root.sh deploy USER                   root's copy of the plugin into Decky's plugin folder
#   luch-deck-root.sh setup USER MANAGE_DECKY NEED_DECKY SHARE SHA256 COMMIT
#                                                   what luch-setup's password is for; prints "decky" and "plugin"
#                                                   on stdout as it gets through those stages
#   luch-deck-root.sh remove USER                   take it all away
# SPDX-License-Identifier: GPL-3.0-or-later
set -u
umask 022
APP=toxblh.luch.Luch
STORE=/var/lib/luch
RELEASES="https://github.com/Luch-stream/luch-linux/releases/download/deck-latest
https://altlinux.space/Luch/luch-linux/releases/download/deck-latest"
UNITS=/etc/systemd/system
say() { echo "luch-deck-root: $*" >&2; }
die() { say "$*"; exit 1; }
[ "$(id -u)" = 0 ] || die "run as root"

# --- the store ------------------------------------------------------------------------------------------------------

# /var/lib/luch, root's and closed to others' writes. An older Luch left a copy of the plugin there that the user owned:
# whatever is not root's goes.
store() {
    if [ -L "$STORE" ] || { [ -e "$STORE" ] && [ ! -d "$STORE" ]; }; then rm -f "$STORE"; fi
    mkdir -p "$STORE" && chown root:root "$STORE" && chmod 755 "$STORE" || die "cannot make $STORE"
    local f
    for f in "$STORE"/* "$STORE"/.[!.]*; do
        [ -e "$f" ] || [ -L "$f" ] || continue
        all_root "$f" && [ ! -L "$f" ] || { say "not root's, removed: $f"; rm -rf "$f"; }
    done
}
# Every file and folder under $1 is root's and no one else can write it.
all_root() { [ -e "$1" ] && [ -z "$(find "$1" \( ! -user root -o -perm -0002 -o -perm -0020 \) -print -quit)" ]; }
# One install at a time (the heal timer and the Decky plugin may both get to it).
lock() { exec 9>"$STORE/.lock" && flock -w 600 9 || die "another install holds $STORE/.lock"; }
state() { sed -n "s/^$1=//p" "$STORE/release" 2>/dev/null | tail -n1; }

# Root's copy of the folder $1 at $2: root's files, the old one replaced in one rename (a running helper keeps its own).
put_dir() {
    local new="$2.new.$$" old="$2.old.$$"
    rm -rf "$new" && cp -R "$1" "$new" && chown -R root:root "$new" && chmod -R u+rwX,go+rX,go-w "$new" || return 1
    if [ -e "$2" ]; then mv "$2" "$old"; fi
    mv "$new" "$2" && rm -rf "$old"
}

install_from() { # SHARE SHA256 COMMIT
    local share=$1 sha=$2 commit=$3 f
    [ -f "$share/helper/luch-kms" ] && [ -f "$share/decky-plugin/main.py" ] || die "$share is not a Luch release"
    all_root "$share/" || die "$share is not root's: nothing is taken from it"
    store; lock
    put_dir "$share/helper" "$STORE/helper" && chmod 755 "$STORE/helper/luch-kms" || die "cannot install the helper"
    put_dir "$share/decky-plugin" "$STORE/plugin" || die "cannot keep the plugin"
    rm -rf "$STORE/plugin/helper"
    for f in luch-deck-root.sh luch-deckyheal.sh luch-decky-install.sh; do
        install -m755 -o root -g root "$share/deckyheal/$f" "$STORE/$f.new" && mv -f "$STORE/$f.new" "$STORE/$f" ||
            die "cannot install $f"
    done
    mkdir -p "$STORE/units"
    for f in luch-deckyheal.service luch-deckyheal.timer; do install -m644 "$share/deckyheal/$f" "$STORE/units/$f"; done
    # The timer's units follow the release, once luch-setup has put them in.
    if [ -f "$UNITS/luch-deckyheal.timer" ]; then
        install -m644 "$STORE/units/luch-deckyheal.service" "$STORE/units/luch-deckyheal.timer" "$UNITS/"
        systemctl daemon-reload 2>/dev/null
    fi
    printf 'sha256=%s\ncommit=%s\n' "$sha" "$commit" >"$STORE/release.new" && mv -f "$STORE/release.new" "$STORE/release"
    say "installed the release $commit (luch.flatpak $sha)"
}

# --- the release ----------------------------------------------------------------------------------------------------

# The first source whose luch.flatpak has the SHA-256 it publishes, into the folder $1. Prints the SHA-256.
download() {
    local base sha got
    for base in $RELEASES; do
        rm -f "$1/luch.flatpak" "$1/luch.flatpak.sha256"
        if curl -fsSL --proto =https -m 30 -o "$1/luch.flatpak.sha256" "$base/luch.flatpak.sha256" &&
            sha=$(cut -d' ' -f1 "$1/luch.flatpak.sha256") && [ ${#sha} = 64 ] &&
            curl -fsSL --proto =https -m 300 -o "$1/luch.flatpak" "$base/luch.flatpak"; then
            got=$(sha256sum <"$1/luch.flatpak" | cut -d' ' -f1)
            [ "$got" = "$sha" ] && { echo "$sha"; return 0; }
            say "$base: luch.flatpak does not match its SHA-256, trying the next source"
        else
            say "$base: no release, trying the next source"
        fi
    done
    return 1
}
# The SHA-256 the first source that answers publishes (a few bytes: whether there is anything new).
published() {
    local base t
    for base in $RELEASES; do
        t=$(curl -fsSL --proto =https -m 30 "$base/luch.flatpak.sha256" 2>/dev/null | cut -d' ' -f1)
        [ ${#t} = 64 ] && { echo "$t"; return 0; }
    done
    return 1
}
# luch.flatpak in $1 into a Flatpak installation of root's own in $1/fp (the runtime is not needed: nothing runs from
# there). Prints the commit.
unpack() {
    FLATPAK_USER_DIR="$1/fp" flatpak install --user --no-deps --noninteractive -y "$1/luch.flatpak" >&2 ||
        { say "flatpak could not unpack luch.flatpak"; return 1; }
    FLATPAK_USER_DIR="$1/fp" flatpak info --user -c "$APP"
}

update() { # [COMMIT of the user's Flatpak]
    local user=${1:-} sha commit tmp rc
    store
    if [ -n "$user" ] && [ "$user" = "$(state commit)" ]; then return 3; fi
    sha=$(published) || { say "no source answered; the helper stays as it is"; return 1; }
    if [ "$sha" = "$(state sha256)" ]; then
        # The user's Flatpak is another build (one from a developer, or an older one): nothing to take.
        if [ -n "$user" ] && [ "$user" != "$(state seen)" ]; then
            say "the installed Flatpak ($user) is not the published release; the helper stays at $(state commit)"
            printf 'seen=%s\n' "$user" >>"$STORE/release"
        fi
        return 3
    fi
    tmp=$(mktemp -d) || return 1
    sha=$(download "$tmp") && commit=$(unpack "$tmp") &&
        bash "$tmp/fp/app/$APP/current/active/files/share/luch/deckyheal/luch-deck-root.sh" install \
            "$tmp/fp/app/$APP/current/active/files/share/luch" "$sha" "$commit"
    rc=$?
    rm -rf "$tmp"
    return $rc
}

# --- Decky ----------------------------------------------------------------------------------------------------------

home_of() { getent passwd "$1" | cut -d: -f6; }
# Decky's folder of the Luch plugin (a store install may name it otherwise), else homebrew/plugins/Luch. Fails when
# the way there is not plain folders: ~/homebrew is the user's, and a link there would send root's writes elsewhere.
plugin_dir() {
    local hb d
    hb=$(home_of "$1")/homebrew
    for d in "$hb" "$hb/plugins"; do
        [ -d "$d" ] && [ ! -L "$d" ] || { say "$d is not a folder (or is a link): the plugin is left alone"; return 1; }
    done
    for d in "$hb"/plugins/*/; do
        d=${d%/}
        [ -L "$d" ] && continue
        grep -qs '"name": *"Luch' "$d/plugin.json" && { echo "$d"; return 0; }
    done
    echo "$hb/plugins/Luch"
}
deploy() { # USER
    local plug
    [ -f "$STORE/plugin/main.py" ] && all_root "$STORE/plugin" || die "no root's copy of the plugin in $STORE"
    plug=$(plugin_dir "$1") || return 1
    rm -rf "$plug" && mkdir -p "$plug" && cp -R "$STORE/plugin/." "$plug/" && chown -R root:root "$plug" &&
        chmod -R u+rwX,go+rX,go-w "$plug" || die "cannot put the plugin into $plug"
    say "the plugin is in $plug"
}
# Whether Decky's plugin is root's copy, whole and root's own.
deployed() { # USER
    local plug f
    [ -f "$STORE/plugin/main.py" ] && all_root "$STORE/plugin" || return 0   # no copy to put there
    plug=$(plugin_dir "$1") || return 0          # nothing to do there
    for f in main.py dist/index.js plugin.json; do cmp -s "$STORE/plugin/$f" "$plug/$f" || return 1; done
    all_root "$plug"
}

# The Luch plugin 0.4.0 from the Decky store made these folders root's; the user's widget needs them back. Only plain
# folders are touched: each step is opened without following a link, so a link the user put there changes nothing.
fix_home() { # USER
    local uid gid
    uid=$(id -u "$1") gid=$(id -g "$1")
    python3 - "$(home_of "$1")" "$uid" "$gid" <<'EOF' || say "could not check the plasma folders"
import os, shutil, sys
home, uid, gid = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW

def walk(rel):
    fd = os.open(home, FLAGS)
    try:
        for part in rel.split("/"):
            nfd = os.open(part, FLAGS, dir_fd=fd)
            os.close(fd)
            fd = nfd
        return fd
    except OSError:
        os.close(fd)
        return None

for rel in (".local/share/plasma", ".local/share/plasma/plasmoids", ".local/share/icons/hicolor/scalable/apps"):
    fd = walk(rel)
    if fd is not None:
        if os.fstat(fd).st_uid == 0:
            os.fchown(fd, uid, gid)
        os.close(fd)
fd = walk(".local/share/plasma/plasmoids")
if fd is not None:
    try:
        st = os.stat("toxblh.luch.panel", dir_fd=fd, follow_symlinks=False)
        if st.st_uid == 0 and (st.st_mode & 0o170000) == 0o040000:
            shutil.rmtree("toxblh.luch.panel", dir_fd=fd)   # the user's setup links the Flatpak's widget there again
    except OSError:
        pass
    os.close(fd)
EOF
}

setup() { # USER MANAGE_DECKY NEED_DECKY SHARE SHA256 COMMIT
    local user=$1 manage=$2 need=$3
    exec 3>&1 1>&2                                   # stdout is luch-setup's progress: only the stage names go there
    install_from "$4" "$5" "$6"
    if [ "$need" = 1 ]; then LUCH_USER=$user "$STORE/luch-decky-install.sh" || die "Decky Loader did not install"; fi
    echo decky >&3
    deploy "$user" || die "the plugin was not installed"
    mkdir -p /etc/luch
    printf 'LUCH_USER=%s\nLUCH_MANAGE_DECKY=%s\n' "$user" "$manage" >/etc/luch/heal.conf
    install -m644 "$STORE/units/luch-deckyheal.service" "$STORE/units/luch-deckyheal.timer" "$UNITS/"
    systemctl daemon-reload; systemctl enable --now luch-deckyheal.timer
    fix_home "$user"
    if grep -qsE '^disable-(user-service-)?publishing=yes' /etc/avahi/avahi-daemon.conf; then
        sed -i -E 's/^(disable-(user-service-)?publishing)=yes/\1=no/' /etc/avahi/avahi-daemon.conf
        systemctl restart avahi-daemon
    fi
    systemctl restart plugin_loader
    echo plugin >&3
}

remove() { # USER
    local plug
    systemctl disable --now luch-deckyheal.timer 2>/dev/null
    rm -f "$UNITS/luch-deckyheal.service" "$UNITS/luch-deckyheal.timer"; rm -rf /etc/luch
    systemctl daemon-reload
    if plug=$(plugin_dir "$1"); then rm -rf "$plug"; fi
    pkill -x luch-kms
    rm -rf "$STORE"
    systemctl restart plugin_loader
}

case ${1:-} in
    install) [ $# = 4 ] || die "install SHARE SHA256 COMMIT"; install_from "$2" "$3" "$4" ;;
    update) update "${2:-}" ;;
    deploy) [ $# = 2 ] || die "deploy USER"; store; deploy "$2" ;;
    deployed) [ $# = 2 ] || die "deployed USER"; deployed "$2" ;;
    setup) [ $# = 7 ] || die "setup USER MANAGE_DECKY NEED_DECKY SHARE SHA256 COMMIT"; shift; setup "$@" ;;
    remove) [ $# = 2 ] || die "remove USER"; remove "$2" ;;
    *) sed -n '2,/^# SPDX/p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
esac
