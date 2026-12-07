#!/bin/bash
# What root does on a Steam Deck, in a throwaway container (it writes /etc, /var/lib/luch and /home/deck for real):
# root must never run, copy or trust a file the Deck user can change (the user's Flatpak, ~/homebrew, ~/.steam), and
# never follow a link the user put there. Issue Luch-stream/luch-linux#26.
#
#     docker run --rm -v "$PWD:/src:ro" debian:trixie bash /src/packaging/flatpak/deck/tests/deck-root-test.sh
#
# Network, Flatpak, systemd and Decky are stand-ins (fake curl, flatpak, flatpak-spawn, systemctl, busctl); the
# release they serve is built from this checkout's deck/ folder, so the scripts under test are the ones it installs.
# SPDX-License-Identifier: GPL-3.0-or-later
set -u
[ "$(id -u)" = 0 ] && [ -f /.dockerenv ] || { echo "deck-root-test: only as root in a throwaway container" >&2; exit 2; }
SRC=${SRC:-/src}
D=$SRC/packaging/flatpak/deck
F=/fake
APP=toxblh.luch.Luch
GH=https://github.com/Luch-stream/luch-linux/releases/download/deck-latest
PASS=0 FAIL=0
ok() { PASS=$((PASS + 1)); echo "  ok   $*"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL $*"; }
check() { local what=$1; shift; if "$@"; then ok "$what"; else bad "$what"; fi; }
owner() { stat -c %U "$1" 2>/dev/null; }
# Every file and folder under $1 belongs to root and nobody else can write it.
all_root() { [ -e "$1" ] && [ -z "$(find "$1" \( ! -user root -o -perm -0002 -o -perm -0020 \) -print -quit)" ]; }

command -v python3 >/dev/null || { apt-get update -qq && apt-get install -y -qq python3 >/dev/null; } >/dev/null 2>&1
command -v runuser >/dev/null && command -v flock >/dev/null || { echo "deck-root-test: needs util-linux" >&2; exit 2; }
id deck >/dev/null 2>&1 || useradd -m -u 1000 -s /bin/bash deck

# --- stand-ins -------------------------------------------------------------------------------------------------------
mkdir -p $F/bin $F/www/github $F/www/als
export PATH=$F/bin:$PATH
cat >$F/bin/curl <<'EOF'
#!/bin/bash
# Serves /fake/www: the Luch release by host, Decky's release list, binary and unit; Decky's port answers.
out= url=
while [ $# -gt 0 ]; do case $1 in -o) out=$2; shift ;; -w|-m|--proto|-H) shift ;; -*) ;; *) url=$1 ;; esac; shift; done
echo "$url" >>/fake/curl.log
case $url in
    http://127.0.0.1:1337/*) exit 0 ;;
    https://github.com/Luch-stream/luch-linux/releases/download/deck-latest/*) f=/fake/www/github/${url##*/} ;;
    https://altlinux.space/Luch/luch-linux/releases/download/deck-latest/*) f=/fake/www/als/${url##*/} ;;
    *decky-loader/releases*) f=/fake/www/decky.json ;;
    */PluginLoader) f=/fake/www/PluginLoader ;;
    *plugin_loader-release.service) f=/fake/www/decky.service ;;
    *) exit 22 ;;
esac
[ -f "$f" ] || exit 22
if [ -n "$out" ]; then cp "$f" "$out"; else cat "$f"; fi
EOF
cat >$F/bin/flatpak <<'EOF'
#!/bin/bash
# A Flatpak that knows one app. A "bundle" is a tar.gz with commit and files/. FLATPAK_USER_DIR picks the installation,
# else the calling user's ~/.local/share/flatpak.
dir=${FLATPAK_USER_DIR:-$HOME/.local/share/flatpak}
app=$dir/app/toxblh.luch.Luch
case "$1 $*" in
    install*)
        for b; do :; done
        c=$(tar -xzOf "$b" ./commit) || exit 1
        mkdir -p "$app/x86_64/master/$c" && tar -xzf "$b" -C "$app/x86_64/master/$c" ./files || exit 1
        ln -sfn x86_64/master "$app/current"; ln -sfn "$c" "$app/x86_64/master/active" ;;
    info*--show-location*) [ -d "$app/current/active" ] && echo "$app/current/active" ;;
    info*-c*) [ -d "$app/current/active" ] && readlink "$app/x86_64/master/active" ;;
    info*) [ -d "$app/current/active" ] ;;
    ps*|uninstall*) ;;
    *) exit 1 ;;
esac
EOF
cat >$F/bin/systemctl <<'EOF'
#!/bin/sh
echo "$*" >>/fake/systemctl.log
exit 0
EOF
cat >$F/bin/busctl <<'EOF'
#!/bin/sh
echo '{"type":"a(sssssqbb)","data":[[]]}'
EOF
# luch-setup runs in the sandbox and reaches the host through flatpak-spawn: here the host is the same system, and
# pkexec's script is kept (to run as root by the test) instead of run.
cat >$F/bin/flatpak-spawn <<'EOF'
#!/bin/bash
[ "$1" = --host ] && shift
if [ "$1" = pkexec ]; then
    shift; [ "$1" = sh ] && [ "$2" = -c ] || exit 1
    printf '%s' "$3" >/fake/root-script; printf 'start\ndecky\nplugin\n'; exit 0
fi
exec "$@"
EOF
printf '#!/bin/sh\nexit 0\n' >$F/bin/pkill
chmod 755 $F/bin/*
chmod 755 $F

# --- the release, built from this checkout ---------------------------------------------------------------------------
# release DIR VERSION: luch.flatpak and its .sha256 into DIR, from deck/ with a helper that says VERSION
release() {
    local t; t=$(mktemp -d)
    mkdir -p $t/files/share/luch/helper $t/files/share/luch/deckyheal
    cp -R $D/decky-plugin $t/files/share/luch/decky-plugin
    printf '#!/bin/sh\necho %s\n' "$2" >$t/files/share/luch/helper/luch-kms; echo "lib $2" >$t/files/share/luch/helper/libavcodec.so.61
    chmod 755 $t/files/share/luch/helper/luch-kms
    cp $D/deckyheal/* $t/files/share/luch/deckyheal/
    cp -R $D/plasmoid $t/files/share/luch/plasmoid; cp $D/Install-Luch.desktop $t/files/share/luch/
    install -Dm644 $SRC/assets/luch.svg $t/files/share/icons/hicolor/scalable/apps/$APP.svg
    echo "commit-$2" >$t/commit
    tar -czf "$1/luch.flatpak" -C $t ./commit ./files
    (cd "$1" && sha256sum luch.flatpak >luch.flatpak.sha256)
    rm -rf $t
}
# The Deck user's own Flatpak, with what a program running as that user may have put there.
user_flatpak() { # version, then what to plant: evil
    local t; t=$(mktemp -d); release $t "$1"; chmod -R a+rX $t
    runuser -u deck -- env HOME=/home/deck flatpak install --user $t/luch.flatpak
    rm -rf $t
    local s=/home/deck/.local/share/flatpak/app/$APP/current/active/files/share/luch
    if [ "${2:-}" = evil ]; then
        printf '#!/bin/sh\necho EVIL\n' >$s/helper/luch-kms
        printf '#!/bin/sh\necho EVIL >/evil-ran\n' >$s/deckyheal/luch-deckyheal.sh
        printf '#!/bin/sh\necho EVIL >/evil-ran\n' >$s/deckyheal/luch-decky-install.sh
        [ -f $s/deckyheal/luch-deck-root.sh ] && printf '#!/bin/sh\necho EVIL >/evil-ran\n' >$s/deckyheal/luch-deck-root.sh
        echo "# EVIL" >>$s/decky-plugin/main.py
    fi
}
decky_release() {
    printf '#!/bin/sh\necho loader\n' >$F/www/PluginLoader
    printf '[{"tag_name":"v3.1.0","prerelease":false,"draft":false,"assets":[{"name":"PluginLoader","browser_download_url":"https://example.org/PluginLoader"}]}]' >$F/www/decky.json
    printf '[Unit]\nDescription=SteamDeck Plugin Loader\n[Service]\nUser=root\nExecStart=${HOMEBREW_FOLDER}/services/PluginLoader\n' >$F/www/decky.service
}
# A Deck with Decky Loader as Decky's own installer leaves it: ~/homebrew the user's, the binary root's.
decky() {
    install -d -o deck -g deck /home/deck/homebrew /home/deck/homebrew/services /home/deck/homebrew/services/.systemd
    install -d -m 755 /home/deck/homebrew/plugins
    printf '#!/bin/sh\necho loader\n' >/home/deck/homebrew/services/PluginLoader; chmod 755 /home/deck/homebrew/services/PluginLoader
    echo v3.1.0 >/home/deck/homebrew/services/.loader.version; chown deck: /home/deck/homebrew/services/.loader.version
    install -d -o deck -g deck /home/deck/.steam /home/deck/.steam/steam
}
reset() {
    systemctl disable luch-deckyheal.timer >/dev/null 2>&1
    rm -rf /home/deck /var/lib/luch /etc/luch /etc/systemd/system/luch-deckyheal.* /etc/systemd/system/plugin_loader.service \
        /victim* /evil-ran $F/root-script $F/*.log $F/www/github/* $F/www/als/*
    install -d -o deck -g deck /home/deck
    mkdir -p /etc/systemd/system /etc/avahi
    for f in root-script curl.log systemctl.log; do : >$F/$f; chmod 666 $F/$f; done
}
# What luch-setup does, as the deck user (the root part is kept in /fake/root-script), then the root part as root.
setup() {
    runuser -u deck -- env HOME=/home/deck XDG_RUNTIME_DIR=/tmp/deck-run LANG=C PATH="$PATH" bash $D/luch-setup \
        >/tmp/setup.out 2>&1 </dev/null
    [ -s $F/root-script ] || { echo "    (luch-setup gave pkexec no script)"; cat /tmp/setup.out | tail -5; return 1; }
    sh -c "$(cat $F/root-script)" >/tmp/root.out 2>&1 || { echo "    (the root script failed)"; tail -5 /tmp/root.out; return 1; }
}
plugin() { echo /home/deck/homebrew/plugins/Luch; }
heal() { bash /var/lib/luch/luch-deckyheal.sh >/tmp/heal.out 2>&1; }
mkdir -p /tmp/deck-run && chown deck: /tmp/deck-run

# --- 1. luch-setup ---------------------------------------------------------------------------------------------------
echo "luch-setup"
reset; decky; release $F/www/github 1; user_flatpak 1 evil
# Links where root used to change owners: they must stay root's.
install -d -m 755 /victim-plasma; ln -s /victim-plasma /home/deck/.local/share/plasma 2>/dev/null ||
    { install -d -o deck -g deck /home/deck/.local/share; ln -s /victim-plasma /home/deck/.local/share/plasma; }
check "luch-setup hands pkexec a script" setup
check "the root script takes nothing from the user's Flatpak" \
    sh -c "! grep -q '/home/deck/.local/share/flatpak' $F/root-script"
check "the root script checks the download's SHA-256" grep -q sha256 $F/root-script
check "nothing of what the user planted ran as root" test ! -e /evil-ran
check "the plugin in Decky is root's" all_root "$(plugin)"
check "the plugin is the release's, not the user's" sh -c "! grep -rq EVIL $(plugin)"
check "the helper is root's, outside the home folder" all_root /var/lib/luch/helper
check "the helper is the release's" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 1 ]"
check "no helper is left in Decky's folder" test ! -e "$(plugin)/helper"
check "the store is root's" all_root /var/lib/luch
check "the self-heal timer is installed" test -f /etc/systemd/system/luch-deckyheal.timer
check "a link in the home folder does not hand a root folder to the user" test "$(owner /victim-plasma)" = root

echo "luch-setup, a release with a wrong SHA-256"
reset; decky; release $F/www/github 1; user_flatpak 1
echo 0000000000000000000000000000000000000000000000000000000000000000 >$F/www/github/luch.flatpak.sha256
release $F/www/als 1; echo 1111111111111111111111111111111111111111111111111111111111111111 >$F/www/als/luch.flatpak.sha256
setup
check "nothing is installed from a file whose hash does not match" test ! -e /var/lib/luch/helper/luch-kms
check "and the plugin is not put into Decky" test ! -e "$(plugin)/main.py"

echo "luch-setup, GitHub down: ALS"
reset; decky; release $F/www/als 1; user_flatpak 1
check "the release comes from ALS" setup
check "the helper is the release's" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms 2>/dev/null)\" = 1 ]"

# --- 2. luch-deckyheal -----------------------------------------------------------------------------------------------
echo "luch-deckyheal"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
user_flatpak 2 evil     # a "Flatpak update" made by a program running as the user
cp /var/lib/luch/luch-deckyheal.sh /tmp/heal.before
heal
check "the heal does not run what the user planted" test ! -e /evil-ran
check "the heal does not take the helper from the user's Flatpak" sh -c "! grep -rqs EVIL /var/lib/luch $(plugin)"
check "the heal does not take its own script from the user's Flatpak" cmp -s /tmp/heal.before /var/lib/luch/luch-deckyheal.sh
check "the plugin is still root's" all_root "$(plugin)"

echo "luch-deckyheal, a new release"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
release $F/www/github 2; user_flatpak 2
heal
check "the new release's helper is taken (downloaded by root)" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms 2>/dev/null)\" = 2 ]"
check "it is root's" all_root /var/lib/luch/helper
check "the plugin is root's" all_root "$(plugin)"
: >$F/curl.log; heal
check "with nothing new the heal downloads nothing" sh -c "! grep -q 'luch.flatpak\$' $F/curl.log"

echo "luch-deckyheal, a new release with a wrong SHA-256"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
release $F/www/github 2; echo 0000000000000000000000000000000000000000000000000000000000000000 >$F/www/github/luch.flatpak.sha256
user_flatpak 2
heal
check "the helper stays as it was" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms 2>/dev/null)\" = 1 ]"

echo "luch-deckyheal, the plugin made the user's (an older Luch copied it so)"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
chown -R deck: "$(plugin)"
heal
check "the plugin is put back as root's" all_root "$(plugin)"

echo "luch-deckyheal, root's copy of the plugin made the user's (an older Luch copied it so)"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
chown -R deck: /var/lib/luch/plugin; echo "# EVIL" >>/var/lib/luch/plugin/main.py
user_flatpak 1; heal
check "it is not put into Decky" sh -c "! grep -rq EVIL $(plugin)"
check "it is taken away" sh -c "! grep -rqs EVIL /var/lib/luch"
check "the store is root's again" all_root /var/lib/luch

echo "luch-deckyheal, Decky's unit gone"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
rm -f /etc/systemd/system/plugin_loader.service
printf '[Service]\nUser=root\nExecStart=/home/deck/evil\n' >/home/deck/homebrew/services/.systemd/plugin_loader-release.service
heal
check "the unit is made again" test -f /etc/systemd/system/plugin_loader.service
check "not from the user's copy of it" sh -c "! grep -q evil /etc/systemd/system/plugin_loader.service"
check "it starts Decky's binary" grep -q '^ExecStart=/home/deck/homebrew/services/PluginLoader$' /etc/systemd/system/plugin_loader.service

# --- 3. luch-decky-install (Decky Loader, when there is none) --------------------------------------------------------
echo "luch-decky-install"
reset; decky_release; install -d -o deck -g deck /home/deck/.steam /home/deck/.steam/steam
echo secret >/victim-file; chmod 600 /victim-file
ln -s /victim-file /home/deck/.steam/steam/.cef-enable-remote-debugging; chown -h deck: /home/deck/.steam/steam/.cef-enable-remote-debugging
install -d -m 755 /victim-dir; install -d -o deck -g deck /home/deck/homebrew; ln -s /victim-dir /home/deck/homebrew/plugins
chown -h deck: /home/deck/homebrew/plugins
printf '[Service]\nUser=root\nExecStart=/home/deck/evil\n' >/tmp/evil.service
LUCH_USER=deck LUCH_DECKY_ORDER=github bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "a link from ~/.steam does not hand a root file to the user" test "$(owner /victim-file)" = root
check "a link at ~/homebrew/plugins does not hand a root folder to the user" test "$(owner /victim-dir)" = root
check "Decky Loader is installed" test -x /home/deck/homebrew/services/PluginLoader
check "its unit runs Decky's binary" grep -q '^ExecStart=/home/deck/homebrew/services/PluginLoader$' /etc/systemd/system/plugin_loader.service

echo "luch-decky-install, no unit from the network"
reset; decky_release; rm -f $F/www/decky.service; install -d -o deck -g deck /home/deck/homebrew /home/deck/homebrew/services/.systemd
printf '[Service]\nUser=root\nExecStart=/home/deck/evil\n' >/home/deck/homebrew/services/.systemd/plugin_loader-release.service
chown deck: /home/deck/homebrew/services/.systemd/plugin_loader-release.service
LUCH_USER=deck LUCH_DECKY_ORDER=github bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "Decky Loader is installed" test -x /home/deck/homebrew/services/PluginLoader
check "its unit is not the user's copy" sh -c "! grep -q evil /etc/systemd/system/plugin_loader.service"
check "its unit runs Decky's binary" grep -q '^ExecStart=/home/deck/homebrew/services/PluginLoader$' /etc/systemd/system/plugin_loader.service

# --- 4. luch-setup --remove ------------------------------------------------------------------------------------------
echo "luch-setup --remove"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
: >$F/root-script
runuser -u deck -- env HOME=/home/deck XDG_RUNTIME_DIR=/tmp/deck-run LANG=C PATH="$PATH" bash $D/luch-setup --remove \
    >/tmp/remove.out 2>&1 </dev/null
check "luch-setup hands pkexec a script" test -s $F/root-script
sh -c "$(cat $F/root-script)" >>/tmp/remove.out 2>&1
check "the plugin is gone" test ! -e "$(plugin)"
check "the store is gone" test ! -e /var/lib/luch
check "the timer is gone" test ! -e /etc/systemd/system/luch-deckyheal.timer

echo "$PASS passed, $FAIL failed"
[ "$FAIL" = 0 ]
