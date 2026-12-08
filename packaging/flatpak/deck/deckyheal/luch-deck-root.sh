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
#   luch-deck-root.sh deployed USER                 0 when Decky's plugin is root's copy, whole and alone
#   luch-deck-root.sh missing USER                  0 when a file of the plugin is missing in Decky's folder
#   luch-deck-root.sh setup USER MANAGE_DECKY NEED_DECKY SHARE SHA256 COMMIT
#                                                   what luch-setup's password is for; prints "decky" and "plugin"
#                                                   on stdout as it gets through those stages
#   luch-deck-root.sh remove USER                   take it all away
# SPDX-License-Identifier: GPL-3.0-or-later
set -u
umask 022
LOCKED=                                          # this process's own: never taken from the environment
APP=toxblh.luch.Luch
STORE=/var/lib/luch
RELEASES="https://github.com/Luch-stream/luch-linux/releases/download/deck-latest
https://altlinux.space/Luch/luch-linux/releases/download/deck-latest"
UNITS=/etc/systemd/system
say() { echo "luch-deck-root: $*" >&2; }
die() { say "$*"; exit 1; }
# A SHA-256 or a Flatpak commit: 64 hex digits, nothing else.
hex64() { case $1 in *[!0-9a-f]*) return 1 ;; esac; [ ${#1} = 64 ]; }
[ "$(id -u)" = 0 ] || die "run as root"
# The lock's descriptor (9) is not handed to what this starts: a program that stays (a service, a helper flatpak
# starts) would else hold the lock after this script ended.
systemctl() { command systemctl "$@" 9>&-; }
flatpak() { command flatpak "$@" 9>&-; }

# --- the store ------------------------------------------------------------------------------------------------------

# /var/lib/luch, root's and closed to others' writes. An older Luch left a copy of the plugin there that the user owned:
# whatever is not root's goes.
store_dir() {
    if [ -L "$STORE" ] || { [ -e "$STORE" ] && [ ! -d "$STORE" ]; }; then rm -f "$STORE"; fi
    mkdir -p "$STORE" && chown root:root "$STORE" && chmod 755 "$STORE" || die "cannot make $STORE"
}
store() {
    lock
    local f
    for f in "$STORE"/* "$STORE"/.[!.]*; do
        [ -e "$f" ] || [ -L "$f" ] || continue
        all_root "$f" && [ ! -L "$f" ] || { say "not root's, removed: $f"; rm -rf "$f"; }
    done
}
# Every file and folder under $1 is root's and no one else can write it; no link either (a release has none).
all_root() { [ -e "$1" ] && [ -z "$(find "$1" \( -type l -o ! -user root -o -perm -0002 -o -perm -0020 \) -print -quit)" ]; }
# One install at a time (the heal timer, the Decky plugin and luch-setup may all get to it), and the store is looked
# at only under the lock. The lock file is root's alone (0600): flock needs only a file one can open, and a user
# holding it would stop every install. It is opened for appending, made if missing and never removed (two runs that
# both found none would else each lock a file of their own); /var/lib/luch is root's, so no one else puts one there.
lock() {
    [ -n "$LOCKED" ] && return 0
    store_dir
    [ -L "$STORE/.lock" ] && rm -f "$STORE/.lock"     # an older Luch's store, not yet cleaned: root's own link
    (umask 077; exec 9>>"$STORE/.lock") && exec 9>>"$STORE/.lock" && [ -f "$STORE/.lock" ] && chmod 600 "$STORE/.lock" &&
        flock -w 600 9 || die "another install holds $STORE/.lock"
    LOCKED=1
}
unlock() { [ -n "$LOCKED" ] && exec 9>&-; LOCKED=; }
state() { sed -n "s/^$1=//p" "$STORE/release" 2>/dev/null | tail -n1; }

# After a failed download or install the same release is tried again later, each time twice as late (15 minutes, 30,
# an hour... at most a day), not every 15 minutes. $STORE/failed: the release's SHA-256, how often, when again.
FAILED=$STORE/failed
backoff_wait() { # SHA256: 0 when it may be tried now
    local key n next
    read -r key n next <"$FAILED" 2>/dev/null || return 0
    [ "$key" = "$1" ] || return 0
    case $n$next in '' | *[!0-9]*) return 0 ;; esac
    [ "$(date +%s)" -ge "$next" ] && return 0
    say "the release $1 failed $n time(s); tried again after $(date -d "@$next" 2>/dev/null || echo "$next")"
    return 1
}
backoff_fail() { # SHA256
    local key='' n=0 next d
    read -r key n next <"$FAILED" 2>/dev/null
    { [ "$key" = "$1" ] && case $n in '' | *[!0-9]*) false ;; esac; } || n=0
    n=$((n + 1)); d=86400
    [ "$n" -le 7 ] && d=$((900 << (n - 1)))
    printf '%s %s %s\n' "$1" "$n" "$(($(date +%s) + d))" >"$FAILED.new" && mv -f "$FAILED.new" "$FAILED"
}

# Root's copy of the folder $1 at $2: root's files, the old one replaced in one rename (a running helper keeps its own).
put_dir() {
    local new="$2.new.$$" old="$2.old.$$"
    rm -rf "$2".new.* "$2".old.*                    # what an install that stopped half-way left
    cp -R "$1" "$new" && chown -R root:root "$new" && chmod -R u+rwX,go+rX,go-w "$new" || return 1
    if [ -e "$2" ]; then mv "$2" "$old"; fi
    mv "$new" "$2" && rm -rf "$old"
}

install_from() { # SHARE SHA256 COMMIT
    local share=$1 sha=$2 commit=$3 f
    [ -f "$share/helper/luch-kms" ] && [ -f "$share/decky-plugin/main.py" ] || die "$share is not a Luch release"
    hex64 "$sha" && hex64 "$commit" || die "not a SHA-256 and a commit: $sha $commit"
    all_root "$share/" || die "$share is not root's: nothing is taken from it"
    store
    # A release root installed before and replaced since is not installed again: a source still serving it is behind.
    # (Going back to an earlier build needs a new build: a new SHA-256.)
    if sed -n 's/^old=//p' "$STORE/release" 2>/dev/null | grep -qx "$sha"; then
        die "luch.flatpak $sha is an older release than the one installed ($(state sha256)): not installed"
    fi
    put_dir "$share/helper" "$STORE/helper" && chmod 755 "$STORE/helper/luch-kms" || die "cannot install the helper"
    put_dir "$share/decky-plugin" "$STORE/plugin" || die "cannot keep the plugin"
    rm -rf "$STORE/plugin/helper"
    for f in luch-deck-root.sh luch-deckyheal.sh luch-decky-install.sh; do
        install -m755 -o root -g root "$share/deckyheal/$f" "$STORE/$f.new" && mv -f "$STORE/$f.new" "$STORE/$f" ||
            die "cannot install $f"
    done
    mkdir -p "$STORE/units"
    for f in luch-deckyheal.service luch-deckyheal.timer; do
        install -m644 "$share/deckyheal/$f" "$STORE/units/$f" || die "cannot install $f"
    done
    # The timer's units follow the release, once luch-setup has put them in.
    if [ -f "$UNITS/luch-deckyheal.timer" ]; then
        install -m644 "$STORE/units/luch-deckyheal.service" "$STORE/units/luch-deckyheal.timer" "$UNITS/" ||
            die "cannot install the self-heal's units"
        systemctl daemon-reload 2>/dev/null
    fi
    # The releases installed before, newest first: a source still serving one of them is behind, not new.
    { printf 'sha256=%s\ncommit=%s\n' "$sha" "$commit"
      { state sha256; sed -n 's/^old=//p' "$STORE/release" 2>/dev/null; } | grep -vx "$sha" | grep -x '[0-9a-f]\{64\}' |
          head -n 20 | sed 's/^/old=/'; } >"$STORE/release.new" && mv -f "$STORE/release.new" "$STORE/release"
    say "installed the release $commit (luch.flatpak $sha)"
}

# --- the release ----------------------------------------------------------------------------------------------------

CURL="curl -fsSL --proto =https --proto-redir =https"
FLATPAK_MAX=268435456                              # luch.flatpak is a few MB: no source fills the disk
# luch.flatpak with the SHA-256 $2 (the one published), from the first source that has it, into the folder $1. A source
# that serves another one (a mirror not yet updated) is skipped: an older release is never taken for the new one.
download() {
    local base got
    for base in $RELEASES; do
        rm -f "$1/luch.flatpak"
        if $CURL --max-filesize $FLATPAK_MAX -m 300 -o "$1/luch.flatpak" "$base/luch.flatpak"; then
            got=$(sha256sum <"$1/luch.flatpak" | cut -d' ' -f1)
            [ "$got" = "$2" ] && return 0
            say "$base: luch.flatpak is not the published release ($got), trying the next source"
        else
            say "$base: no luch.flatpak, trying the next source"
        fi
    done
    return 1
}
# The SHA-256 the first source that answers publishes (a few bytes: whether there is anything new).
published() {
    local base t
    for base in $RELEASES; do
        t=$($CURL --max-filesize 4096 -m 30 "$base/luch.flatpak.sha256" 2>/dev/null | head -c 4096 | cut -d' ' -f1)
        hex64 "$t" && { echo "$t"; return 0; }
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
    hex64 "$user" || user=        # only a commit is taken from the user's Flatpak, nothing else goes into release
    store
    if [ -n "$user" ] && [ "$user" = "$(state commit)" ]; then return 3; fi
    sha=$(published) || { say "no source answered; the helper stays as it is"; return 1; }
    if [ "$sha" = "$(state sha256)" ]; then
        # The user's Flatpak is another build (one from a developer, or an older one): nothing to take.
        if [ -n "$user" ] && [ "$user" != "$(state seen)" ]; then
            say "the installed Flatpak ($user) is not the published release; the helper stays at $(state commit)"
            { grep -v '^seen=' "$STORE/release"; printf 'seen=%s\n' "$user"; } >"$STORE/release.new" &&
                mv -f "$STORE/release.new" "$STORE/release"
        fi
        return 3
    fi
    if sed -n 's/^old=//p' "$STORE/release" 2>/dev/null | grep -qx "$sha"; then
        say "the source that answered serves an older release ($sha); the helper stays at $(state commit)"
        return 1
    fi
    backoff_wait "$sha" || return 1
    tmp=$(mktemp -d) || return 1
    download "$tmp" "$sha" && commit=$(unpack "$tmp") && {
        unlock          # the release's own script takes the lock to install
        bash "$tmp/fp/app/$APP/current/active/files/share/luch/deckyheal/luch-deck-root.sh" install \
            "$tmp/fp/app/$APP/current/active/files/share/luch" "$sha" "$commit"; }
    rc=$?
    rm -rf "$tmp"
    lock
    if [ $rc = 0 ]; then rm -f "$FAILED"; else backoff_fail "$sha"; fi
    return $rc
}

# --- Decky ----------------------------------------------------------------------------------------------------------

home_of() { getent passwd "$1" | cut -d: -f6; }

# Decky's plugin folder. ~/homebrew is the user's, so no path through it is ever used twice: the home folder is opened
# through root's own folders, every step under it with O_NOFOLLOW, and all root does there (remove, create, copy,
# owner, mode, rename) is relative to the folders it opened. A link the user puts in the way, before or during, is
# not followed. The plugin's folder is the one whose plugin.json names Luch (a store install may name it otherwise),
# of plain letters, digits, spaces and ._- only, else Luch.
#   plugin_py deploy|deployed|remove HOME UID STORE_PLUGIN
plugin_py() {
    python3 -I - "$@" <<'EOF'
import os, re, shutil, stat, sys

DIR = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
# O_NONBLOCK: a FIFO the user put there opens at once (and is then refused as no plain file) instead of hanging root.
FILE = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9 ._-]{0,63}\Z")
# What a deploy that stopped half-way leaves next to the plugin's folder. Decky loads every folder with a plugin.json,
# hidden ones too, so they are removed, whichever deploy made them.
LEFT = re.compile(r"\..+\.luch-(new|old)\.[0-9]+\Z")
# What a leftover too deep to remove was renamed to (see rm): no plugin.json, tried again at each deploy and remove.
GONE = re.compile(r"\.luch-gone\.[0-9]+\.[0-9]+\Z")
FILES = ("main.py", "dist/index.js", "plugin.json")
cmd, home, uid, src = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]


def say(msg):
    print("luch-deck-root: " + msg, file=sys.stderr)


def open_home():
    """The home folder, reached through folders that are root's alone (so the way there is root's to decide)."""
    real = os.path.realpath(home)
    fd = os.open("/", DIR)
    try:
        for part in [p for p in real.split("/") if p]:
            st = os.fstat(fd)
            if st.st_uid != 0 or st.st_mode & 0o022:
                raise OSError(f"a folder above {real} is not root's alone")
            nfd = os.open(part, DIR, dir_fd=fd)
            os.close(fd)
            fd = nfd
        if os.fstat(fd).st_uid not in (0, uid):
            raise OSError(f"{real} is not the user's")
        return fd
    except BaseException:
        os.close(fd)
        raise


def plugins():
    """~/homebrew/plugins, opened; None when it is not there as plain folders."""
    h = open_home()
    try:
        hb = os.open("homebrew", DIR, dir_fd=h)
    except OSError:
        return None
    finally:
        os.close(h)
    try:
        return os.open("plugins", DIR, dir_fd=hb)
    except OSError:
        return None
    finally:
        os.close(hb)


def read(fd, rel, limit=1 << 24):
    """The file rel under the folder fd, not through a link, at most limit bytes; None when it is not a plain file."""
    parts = rel.split("/")
    fds = []
    try:
        cur = fd
        for part in parts[:-1]:
            cur = os.open(part, DIR, dir_fd=cur)
            fds.append(cur)
        f = os.open(parts[-1], FILE, dir_fd=cur)
        with os.fdopen(f, "rb") as fh:
            if not stat.S_ISREG(os.fstat(fh.fileno()).st_mode):
                return None
            return fh.read(limit)
    except OSError:
        return None
    finally:
        for f in fds:
            os.close(f)


def is_luch(pl, name):
    try:
        fd = os.open(name, DIR, dir_fd=pl)
    except OSError:
        return False
    try:
        text = read(fd, "plugin.json", 1 << 16)
    finally:
        os.close(fd)
    return text is not None and re.search(rb'"name": *"Luch', text) is not None


def find(pl):
    for name in sorted(os.listdir(pl)):
        if NAME.match(name) and is_luch(pl, name):
            return name
    return "Luch"


def rm(pl, name):
    try:
        st = os.stat(name, dir_fd=pl, follow_symlinks=False)
    except FileNotFoundError:
        return
    if stat.S_ISDIR(st.st_mode):
        try:
            shutil.rmtree(name, dir_fd=pl)      # the fd-based walk: it follows no link
        except (OSError, RecursionError):
            # That walk keeps a descriptor open per level (and before Python 3.13 recurses): a tree the user made deep
            # enough stops it. Then its plugin.json goes, so that Decky does not load the folder, and it is renamed to
            # .luch-gone.<pid>.<n>, a name neither Decky's plugin nor a leftover has; each deploy and remove tries to
            # remove those again.
            try:
                fd = os.open(name, DIR, dir_fd=pl)
                try:
                    rm_quiet(fd, "plugin.json")
                finally:
                    os.close(fd)
                for n in range(1000):
                    gone = f".luch-gone.{os.getpid()}.{n}"
                    try:
                        os.stat(gone, dir_fd=pl, follow_symlinks=False)
                    except FileNotFoundError:
                        os.rename(name, gone, src_dir_fd=pl, dst_dir_fd=pl)
                        break
            except OSError as e:
                say(f"cannot clear {name}: {e}")
    else:
        os.unlink(name, dir_fd=pl)


def rm_quiet(pl, name):
    """name in pl removed as far as it can be, whatever it is (a file, a folder, a folder too deep to remove)."""
    try:
        st = os.stat(name, dir_fd=pl, follow_symlinks=False)
        if stat.S_ISDIR(st.st_mode):
            shutil.rmtree(name, dir_fd=pl)
        else:
            os.unlink(name, dir_fd=pl)
    except (OSError, RecursionError):
        pass


def copy(s, d):
    """root's store folder s into the new folder d: root's files, created here, modes set on them by descriptor."""
    for e in os.scandir(s):
        st = e.stat(follow_symlinks=False)
        if stat.S_ISDIR(st.st_mode):
            os.mkdir(e.name, 0o755, dir_fd=d)
            sd = os.open(e.name, DIR, dir_fd=s)
            dd = os.open(e.name, DIR, dir_fd=d)
            try:
                os.fchmod(dd, 0o755)
                copy(sd, dd)
            finally:
                os.close(sd)
                os.close(dd)
        elif stat.S_ISREG(st.st_mode):
            mode = 0o755 if st.st_mode & 0o111 else 0o644
            sf = os.open(e.name, FILE, dir_fd=s)
            df = os.open(e.name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, mode, dir_fd=d)
            with os.fdopen(sf, "rb") as a, os.fdopen(df, "wb") as b:
                shutil.copyfileobj(a, b)
                os.fchmod(b.fileno(), mode)


def all_root(fd):
    st = os.fstat(fd)
    if st.st_uid != 0 or st.st_mode & 0o022:
        return False
    for e in os.scandir(fd):
        st = e.stat(follow_symlinks=False)
        if stat.S_ISLNK(st.st_mode) or st.st_uid != 0 or st.st_mode & 0o022:
            return False
        if stat.S_ISDIR(st.st_mode):
            sub = os.open(e.name, DIR, dir_fd=fd)
            try:
                if not all_root(sub):
                    return False
            finally:
                os.close(sub)
    return True


pl = plugins()
if pl is None:
    if cmd == "deploy":
        say(f"{home}/homebrew/plugins is not a plain folder (or is a link): the plugin is left alone")
        sys.exit(1)
    sys.exit(0)                                  # nothing there to check, take away or miss
name = find(pl)
left = [n for n in os.listdir(pl) if LEFT.match(n)]
gone = [n for n in os.listdir(pl) if GONE.match(n)]
if cmd == "deploy":
    for n in left:
        rm(pl, n)
    for n in gone:
        rm_quiet(pl, n)
    tmp, old = f".{name}.luch-new.{os.getpid()}", f".{name}.luch-old.{os.getpid()}"
    os.mkdir(tmp, 0o755, dir_fd=pl)
    d = os.open(tmp, DIR, dir_fd=pl)
    if os.fstat(d).st_uid != 0:
        say("the new plugin folder was swapped for another: the plugin is left alone")
        sys.exit(1)
    s = os.open(src, DIR)                        # root's store, checked by the caller
    copy(s, d)
    os.fchmod(d, 0o755)
    try:
        os.rename(name, old, src_dir_fd=pl, dst_dir_fd=pl)
    except FileNotFoundError:
        pass
    os.rename(tmp, name, src_dir_fd=pl, dst_dir_fd=pl)
    rm(pl, old)
    say(f"the plugin is in {home}/homebrew/plugins/{name}")
elif cmd == "missing":
    try:
        d = os.open(name, DIR, dir_fd=pl)
    except OSError:
        sys.exit(0)
    sys.exit(0 if any(read(d, f, 1) is None for f in FILES) else 1)
elif cmd == "deployed":
    if left:
        sys.exit(1)
    try:
        d = os.open(name, DIR, dir_fd=pl)
    except OSError:
        sys.exit(1)
    s = os.open(src, DIR)
    same = all(read(s, f) is not None and read(s, f) == read(d, f) for f in FILES)
    sys.exit(0 if same and all_root(d) else 1)
elif cmd == "remove":
    for n in left:
        rm(pl, n)
    for n in gone:
        rm_quiet(pl, n)
    rm(pl, name)
EOF
}
deploy() { # USER
    [ -f "$STORE/plugin/main.py" ] && all_root "$STORE/plugin" || die "no root's copy of the plugin in $STORE"
    plugin_py deploy "$(home_of "$1")" "$(id -u "$1")" "$STORE/plugin"
}
# Whether Decky's plugin is root's copy, whole and root's own.
deployed() { # USER
    [ -f "$STORE/plugin/main.py" ] && all_root "$STORE/plugin" || return 0   # no copy to put there
    plugin_py deployed "$(home_of "$1")" "$(id -u "$1")" "$STORE/plugin"
}

# The Luch plugin 0.4.0 from the Decky store made these folders root's; the user's widget needs them back. Only plain
# folders are touched: each step is opened without following a link, so a link the user put there changes nothing.
fix_home() { # USER
    local uid gid
    uid=$(id -u "$1") gid=$(id -g "$1")
    python3 -I - "$(home_of "$1")" "$uid" "$gid" <<'EOF' || say "could not check the plasma folders"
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
    case $manage$need in 00 | 01 | 10 | 11) ;; *) die "bad arguments" ;; esac
    id -u -- "$user" >/dev/null || die "no user $user"
    exec 3>&1 1>&2                                   # stdout is luch-setup's progress: only the stage names go there
    install_from "$4" "$5" "$6"
    if [ "$need" = 1 ]; then LUCH_USER=$user "$STORE/luch-decky-install.sh" 9>&- || die "Decky Loader did not install"; fi
    echo decky >&3
    deploy "$user" || die "the plugin was not installed"
    mkdir -p /etc/luch
    printf 'LUCH_USER=%q\nLUCH_MANAGE_DECKY=%q\n' "$user" "$manage" >/etc/luch/heal.conf      # sourced by the heal
    install -m644 "$STORE/units/luch-deckyheal.service" "$STORE/units/luch-deckyheal.timer" "$UNITS/" ||
        die "cannot install the self-heal's units"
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
    systemctl disable --now luch-deckyheal.timer 2>/dev/null
    rm -f "$UNITS/luch-deckyheal.service" "$UNITS/luch-deckyheal.timer"; rm -rf /etc/luch
    systemctl daemon-reload
    plugin_py remove "$(home_of "$1")" "$(id -u "$1")" "$STORE/plugin"
    pkill -x luch-kms
    rm -rf "$STORE"
    systemctl restart plugin_loader
}

case ${1:-} in
    install) [ $# = 4 ] || die "install SHARE SHA256 COMMIT"; install_from "$2" "$3" "$4" ;;
    update) update "${2:-}" ;;
    deploy) [ $# = 2 ] || die "deploy USER"; store; deploy "$2" ;;
    deployed) [ $# = 2 ] || die "deployed USER"; deployed "$2" ;;
    missing) [ $# = 2 ] || die "missing USER"; plugin_py missing "$(home_of "$2")" "$(id -u "$2")" "$STORE/plugin" ;;
    setup) [ $# = 7 ] || die "setup USER MANAGE_DECKY NEED_DECKY SHARE SHA256 COMMIT"; shift; setup "$@" ;;
    remove) [ $# = 2 ] || die "remove USER"; store; remove "$2" ;;
    *) sed -n '2,/^# SPDX/p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
esac
