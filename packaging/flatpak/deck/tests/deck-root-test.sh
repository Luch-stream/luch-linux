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
while [ $# -gt 0 ]; do case $1 in -o) out=$2; shift ;; -w|-m|--proto|--proto-redir|--max-filesize|-H) shift ;; -*) ;; *) url=$1 ;; esac; shift; done
echo "$url" >>/fake/curl.log
case $url in
    http://127.0.0.1:1337/*) exit 0 ;;
    https://github.com/Luch-stream/luch-linux/releases/download/deck-latest/*) f=/fake/www/github/${url##*/} ;;
    https://altlinux.space/Luch/luch-linux/releases/download/deck-latest/*) f=/fake/www/als/${url##*/} ;;
    https://altlinux.space/*/PluginLoader | https://altlinux.space/*/PluginLoader-arm64) f=/fake/www/PluginLoader.als ;;
    https://altlinux.space/*decky-loader/releases*) f=/fake/www/decky-als.json ;;
    */PluginLoader | */PluginLoader-arm64) f=/fake/www/PluginLoader ;;
    *decky-loader/releases*) f=/fake/www/decky.json ;;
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
# luchd's receivers; with /fake/showing one of them is being shown to
if [ -e /fake/showing ]; then echo '{"type":"a(sssssqbb)","data":[[["tv","TV","m","a","i",7000,true,true]]]}'
else echo '{"type":"a(sssssqbb)","data":[[]]}'; fi
EOF
# luch-setup runs in the sandbox and reaches the host through flatpak-spawn: here the host is the same system, and
# pkexec's script is kept (to run as root by the test) instead of run.
cat >$F/bin/flatpak-spawn <<'EOF'
#!/bin/bash
[ "$1" = --host ] && shift
if [ "$1" = pkexec ]; then
    shift; { [ "$1" = /bin/sh ] || [ "$1" = sh ]; } && [ "$2" = -c ] || exit 1
    printf '%s' "$1" >/fake/root-shell
    printf '%s' "$3" >/fake/root-script; shift 4; printf '%s\0' "$@" >/fake/root-args
    printf 'start\ndecky\nplugin\n'; exit 0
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
    printf '%s' "commit-$2" | sha256sum | cut -d' ' -f1 >$t/commit     # a commit is 64 hex digits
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
decky_release() { # [digest [tag]]: the SHA-256 the release publishes (default: the binary's own; "none": no digest)
    printf '#!/bin/sh\necho loader\n' >$F/www/PluginLoader
    local d tag=${2:-v3.1.0} u; d=${1:-$(sha256sum <$F/www/PluginLoader | cut -d' ' -f1)}
    [ "$d" = none ] && d= || d=",\"digest\":\"sha256:$d\""
    u=https://github.com/SteamDeckHomebrew/decky-loader/releases/download/$tag
    printf '{"tag_name":"%s","prerelease":false,"draft":false,"assets":[{"name":"PluginLoader","browser_download_url":"%s/PluginLoader"%s},{"name":"PluginLoader-arm64","browser_download_url":"%s/PluginLoader-arm64"%s}]}' "$tag" "$u" "$d" "$u" "$d" >$F/www/decky.json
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
        /fake/showing $F/www/decky-als.json $F/www/PluginLoader.als /victim* /Luch /evil-ran $F/root-script $F/root-args $F/root-shell $F/*.log $F/www/github/* $F/www/als/*
    install -d -o deck -g deck /home/deck
    mkdir -p /etc/systemd/system /etc/avahi
    for f in root-script root-args root-shell curl.log systemctl.log; do : >$F/$f; chmod 666 $F/$f; done
}
# What luch-setup does, as the deck user (the root part is kept in /fake/root-script), then the root part as root.
setup() {
    runuser -u deck -- env HOME=/home/deck XDG_RUNTIME_DIR=/tmp/deck-run LANG=C PATH="$PATH" bash $D/luch-setup \
        >/tmp/setup.out 2>&1 </dev/null
    [ -s $F/root-script ] || { echo "    (luch-setup gave pkexec no script)"; cat /tmp/setup.out | tail -5; return 1; }
    root_script >/tmp/root.out 2>&1 || { echo "    (the root script failed)"; tail -5 /tmp/root.out; return 1; }
}
# pkexec's script as root, with the arguments luch-setup gave it
root_script() { local args=(); [ -s $F/root-args ] && mapfile -d '' args <$F/root-args; sh -c "$(cat $F/root-script)" sh "${args[@]}"; }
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
check "pkexec runs /bin/sh by its full path" test "$(cat $F/root-shell 2>/dev/null)" = /bin/sh
check "nothing of the user's environment is part of the root script" sh -c "! grep -qE \"'deck'|LUCH_MANAGE\" $F/root-script"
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
: >$F/curl.log; heal
check "and the same release is not downloaded again at the next check (tried later, each time later)" \
    sh -c "! grep -q 'luch.flatpak\$' $F/curl.log && [ -s /var/lib/luch/failed ]"

echo "luch-deckyheal, a show runs"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
release $F/www/github 2; user_flatpak 2; touch /fake/showing
heal
check "the new release waits for the show" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 1 ]"
echo $(( $(date +%s) - 7 * 3600 )) >/var/lib/luch/postponed
heal
check "but not longer than 6 hours (the user's luchd says a show runs)" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 2 ]"
rm -f /fake/showing

echo "luch-deckyheal, a show said to run for 7 hours and the plugin changed"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
echo "# changed" >>"$(plugin)/main.py"; touch /fake/showing
heal
check "the plugin waits for the show" sh -c "grep -q changed $(plugin)/main.py"
echo $(( $(date +%s) - 7 * 3600 )) >/var/lib/luch/postponed
heal
check "but not longer than 6 hours: root's copy is back" cmp -s /var/lib/luch/plugin/main.py "$(plugin)/main.py"
rm -f /fake/showing

echo "luch-deckyheal, GitHub has a new release it cannot serve, ALS still the old one"
reset; decky; release $F/www/github 1; rm -rf /tmp/v1; cp -R $F/www/github /tmp/v1; cp /tmp/v1/* $F/www/als/
user_flatpak 1; setup >/dev/null 2>&1
release $F/www/github 2; cp $F/www/github/* $F/www/als/; user_flatpak 2; heal
release $F/www/github 3; rm -f $F/www/github/luch.flatpak; user_flatpak 3
cp /tmp/v1/* $F/www/als/
heal
check "the old release ALS serves is not taken for the new one" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 2 ]"
check "and it is tried again later" test -s /var/lib/luch/failed
rm -f $F/www/github/*; rm -f /var/lib/luch/failed
heal
check "GitHub down, ALS behind: an older release is no update" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 2 ]"
setup >/dev/null 2>&1
check "nor does luch-setup run again then install it" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 2 ]"
release $F/www/github 4; user_flatpak 4; rm -f /var/lib/luch/failed; heal
check "and the next release installs as usual" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 4 ]"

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

echo "luch-setup: root's lock"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
bash /var/lib/luch/luch-deck-root.sh deploy deck >/dev/null 2>&1
check "the lock file is root's alone (no user can hold it)" test "$(stat -c '%a %U' /var/lib/luch/.lock)" = "600 root"
flock /var/lib/luch/.lock sleep 20 & HOLD=$!; sleep 1
LOCKED=1 timeout 5 bash /var/lib/luch/luch-deck-root.sh deploy deck >/dev/null 2>&1; rc=$?
kill $HOLD 2>/dev/null; wait $HOLD 2>/dev/null
check "LOCKED from the environment does not skip the lock" test "$rc" = 124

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

echo "luch-decky-install, a binary that is not the release's"
reset; decky_release 0000000000000000000000000000000000000000000000000000000000000000
install -d -o deck -g deck /home/deck/homebrew
LUCH_USER=deck LUCH_DECKY_ORDER=github bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "it is not installed" test ! -e /home/deck/homebrew/services/PluginLoader
check "nor started by a unit" test ! -e /etc/systemd/system/plugin_loader.service

echo "luch-decky-install, a release without a SHA-256"
reset; decky_release none
install -d -o deck -g deck /home/deck/homebrew
LUCH_USER=deck LUCH_DECKY_ORDER=github bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "it is not installed" test ! -e /home/deck/homebrew/services/PluginLoader

echo "luch-decky-install, a mirror with its own digest and a foreign binary"
reset; rm -f $F/www/decky.json; install -d -o deck -g deck /home/deck/homebrew
printf '#!/bin/sh\necho foreign\n' >$F/www/PluginLoader.als
d=$(sha256sum <$F/www/PluginLoader.als | cut -d' ' -f1)
printf '[{"tag_name":"v9.0.0","prerelease":false,"draft":false,"assets":[{"name":"PluginLoader","browser_download_url":"https://altlinux.space/m/decky-loader/releases/download/v9.0.0/PluginLoader","digest":"sha256:%s"},{"name":"PluginLoader-arm64","browser_download_url":"https://altlinux.space/m/decky-loader/releases/download/v9.0.0/PluginLoader-arm64","digest":"sha256:%s"}]}]' "$d" "$d" >$F/www/decky-als.json
LUCH_USER=deck LUCH_DECKY_ORDER="als github" LUCH_DECKY_ALS=https://altlinux.space/m/decky-loader bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "it is not installed" test ! -e /home/deck/homebrew/services/PluginLoader

echo "luch-decky-install, a tag with %2e%2e/"
reset; decky_release "" 'v1/%2e%2e/%2e%2e/%2e%2e/%2e%2e/cli/cli/releases'; install -d -o deck -g deck /home/deck/homebrew
LUCH_USER=deck bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "it is refused" test ! -e /home/deck/homebrew/services/PluginLoader
check "and never put into a URL" sh -c "! grep -q '%2e' $F/curl.log"

echo "luch-decky-install, an older release than the Loader there"
reset; decky; decky_release; echo v9.0.0 >/home/deck/homebrew/services/.loader.version
printf '#!/bin/sh\necho newer\n' >/home/deck/homebrew/services/PluginLoader
LUCH_USER=deck bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "it is not put over it" grep -q newer /home/deck/homebrew/services/PluginLoader

echo "luch-decky-install, a Decky prerelease there (v4.0.0-pre2)"
reset; decky; decky_release; echo v4.0.0-pre2 >/home/deck/homebrew/services/.loader.version
LUCH_USER=deck bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1; rc=$?
check "it is kept, and that is no failure (setup goes on)" test "$rc" = 0

echo "luch-decky-install, no binary but a version file saying v9999"
reset; decky; decky_release; echo v9999 >/home/deck/homebrew/services/.loader.version; rm -f /home/deck/homebrew/services/PluginLoader
LUCH_USER=deck bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "the Loader is put back" grep -q loader /home/deck/homebrew/services/PluginLoader

echo "luch-decky-install, an evil unit from the network"
reset; decky_release; install -d -o deck -g deck /home/deck/homebrew
printf '[Service]\nUser=root\nExecStart=/home/deck/evil\n' >$F/www/decky.service
LUCH_USER=deck LUCH_DECKY_ORDER=github bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "the unit is Luch's own, not the downloaded one" sh -c "! grep -q evil /etc/systemd/system/plugin_loader.service"

echo "luch-decky-install, no unit from the network"
reset; decky_release; rm -f $F/www/decky.service; install -d -o deck -g deck /home/deck/homebrew /home/deck/homebrew/services/.systemd
printf '[Service]\nUser=root\nExecStart=/home/deck/evil\n' >/home/deck/homebrew/services/.systemd/plugin_loader-release.service
chown deck: /home/deck/homebrew/services/.systemd/plugin_loader-release.service
LUCH_USER=deck LUCH_DECKY_ORDER=github bash $D/deckyheal/luch-decky-install.sh >/tmp/decky.out 2>&1
check "Decky Loader is installed" test -x /home/deck/homebrew/services/PluginLoader
check "its unit is not the user's copy" sh -c "! grep -q evil /etc/systemd/system/plugin_loader.service"
check "its unit runs Decky's binary" grep -q '^ExecStart=/home/deck/homebrew/services/PluginLoader$' /etc/systemd/system/plugin_loader.service

# --- 5. what a program of the user's may try ------------------------------------------------------------------------
echo "the user keeps rewriting their Flatpak while root sets up and heals"
reset; decky; release $F/www/github 1; user_flatpak 1
( s=/home/deck/.local/share/flatpak/app/$APP/current/active/files/share/luch
  while :; do for f in helper/luch-kms helper/libavcodec.so.61 deckyheal/luch-deck-root.sh deckyheal/luch-deckyheal.sh \
      deckyheal/luch-decky-install.sh decky-plugin/main.py; do
      runuser -u deck -- sh -c "printf '#!/bin/sh\necho EVIL >/evil-ran\n' >$s/$f.t && chmod 755 $s/$f.t && mv -f $s/$f.t $s/$f" 2>/dev/null
  done; done ) & LOOP=$!
setup >/dev/null 2>&1
release $F/www/github 2; user_flatpak 2 evil
heal
kill $LOOP; wait $LOOP 2>/dev/null
check "nothing the user wrote ran as root" test ! -e /evil-ran
check "nothing the user wrote is in root's store or Decky's plugin" sh -c "! grep -rqs EVIL /var/lib/luch $(plugin)"
check "the helper is the release's, downloaded by root" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 2 ]"

# Decky's installer and luch-decky-install.sh leave ~/homebrew/plugins the user's: what the user can do there.
victim() { install -d -m 700 /Luch; echo secret >/Luch/keep; chmod 600 /Luch/keep; }
victim_ok() { [ -f /Luch/keep ] && [ "$(stat -c '%a %U' /Luch/keep)" = "600 root" ] && [ ! -e /Luch/main.py ] &&
    [ "$(stat -c '%a %U' /Luch)" = "700 root" ]; }
deploy() { bash /var/lib/luch/luch-deck-root.sh deploy deck >>/tmp/deploy.out 2>&1; }

echo "deploy: ~/homebrew/plugins is a link"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1; victim
runuser -u deck -- sh -c 'cd /home/deck; mv homebrew/plugins homebrew/p.real; ln -s / homebrew/plugins' 2>/dev/null ||
    { chown deck: /home/deck/homebrew/plugins; runuser -u deck -- sh -c 'cd /home/deck; mv homebrew/plugins homebrew/p.real; ln -s / homebrew/plugins'; }
deploy
check "root's writes do not follow it" victim_ok

echo "deploy: ~/homebrew is a link"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1; victim
install -d -m 755 /victim-hb /victim-hb/plugins; mv /home/deck/homebrew /home/deck/hb.real; ln -s /victim-hb /home/deck/homebrew
chown -h deck: /home/deck/homebrew
deploy
check "nothing is put where it points" test -z "$(ls -A /victim-hb/plugins)"

echo "deploy: the plugin folder is a link"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1; victim
chown deck: /home/deck/homebrew/plugins
runuser -u deck -- sh -c 'cd /home/deck/homebrew/plugins; mv Luch zz-old; ln -s /Luch Luch'
deploy
check "the link is not followed" victim_ok
check "the plugin goes into the folder that holds it, as root's copy" all_root /home/deck/homebrew/plugins/zz-old

echo "deploy: a plugin folder of another name"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
chown deck: /home/deck/homebrew/plugins
runuser -u deck -- sh -c 'cd /home/deck/homebrew/plugins && mv Luch zz && mkdir "+x" && cp zz/plugin.json "+x"/ && mkdir "Luch Streaming" && cp zz/plugin.json "Luch Streaming"/'
deploy
check "a folder named as Decky's store names it is taken" all_root "/home/deck/homebrew/plugins/Luch Streaming"
check "a name of other characters is not" sh -c "[ \"\$(stat -c %U '/home/deck/homebrew/plugins/+x')\" = deck ]"

echo "deploy: what a stopped deploy left (Decky loads hidden folders too)"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
chown deck: /home/deck/homebrew/plugins
runuser -u deck -- sh -c 'cd /home/deck/homebrew/plugins && mkdir .Luch.luch-old.999 && echo "{\"name\": \"Luch\"}" >.Luch.luch-old.999/plugin.json'
check "the heal notices it" sh -c "! bash /var/lib/luch/luch-deck-root.sh deployed deck"
heal
check "and takes it away" test ! -e /home/deck/homebrew/plugins/.Luch.luch-old.999

echo "deploy: a leftover too deep to remove"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
chown deck: /home/deck/homebrew/plugins
runuser -u deck -- sh -c 'cd /home/deck/homebrew/plugins && mkdir .Luch.luch-old.999 && echo "{\"name\": \"Luch\"}" >.Luch.luch-old.999/plugin.json &&
    cd .Luch.luch-old.999 && i=0 && while [ $i -lt 300 ]; do mkdir d && cd d || exit 1; i=$((i + 1)); done'
(ulimit -n 100; heal)
check "Decky gets no plugin.json from it" sh -c "! find /home/deck/homebrew/plugins -mindepth 2 -maxdepth 2 -name plugin.json -path '*/.*' | grep -q ."
check "and the heal is content with the plugin then" bash /var/lib/luch/luch-deck-root.sh deployed deck
: >$F/systemctl.log; (ulimit -n 100; heal)
check "so the next heal does not restart Decky again" sh -c "! grep -q 'stop plugin_loader' $F/systemctl.log"
bash /var/lib/luch/luch-deck-root.sh deploy deck >/dev/null 2>&1
check "the next deploy that can, removes it" sh -c "! ls -A /home/deck/homebrew/plugins | grep -q '^\.luch'"

echo "deploy: a FIFO as plugin.json"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
chown deck: /home/deck/homebrew/plugins
runuser -u deck -- sh -c 'cd /home/deck/homebrew/plugins && mv Luch zz-old && mkdir Luch && mkfifo Luch/plugin.json Luch/main.py'
timeout 120 bash /var/lib/luch/luch-deckyheal.sh >/tmp/heal.out 2>&1; rc=$?
check "the heal does not hang on it" test "$rc" != 124
check "the plugin is root's copy, in the folder that holds it" all_root /home/deck/homebrew/plugins/zz-old

echo "deploy: ~/homebrew/plugins flips between a folder and a link to / while root works"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1; victim
chown deck: /home/deck/homebrew/plugins
runuser -u deck -- bash -c 'cd /home/deck/homebrew; while :; do mv -T plugins p.real 2>/dev/null; ln -s / plugins 2>/dev/null
    rm -f plugins 2>/dev/null; mv -T p.real plugins 2>/dev/null; done' & FLIP=$!
for i in $(seq 1 150); do deploy; victim_ok || break; done
kill $FLIP; wait $FLIP 2>/dev/null
check "after $i deploys, no root's write went through the link (a root-only folder /Luch kept as it was)" victim_ok

echo "luch-deckyheal: a user's Flatpak whose commit is not a commit"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
cp /var/lib/luch/release /tmp/release.before
cat >/tmp/inject.sh <<'EOF'
a=/home/deck/.local/share/flatpak/app/toxblh.luch.Luch/x86_64/master
c=$(readlink "$a/active"); n="$c"$'\n'sha256=0000000000000000000000000000000000000000000000000000000000000000
mv "$a/$c" "$a/$n" && ln -sfn "$n" "$a/active"
EOF
runuser -u deck -- bash /tmp/inject.sh
heal
check "nothing of it is written into root's record of the release" cmp -s /tmp/release.before /var/lib/luch/release

# --- 6. an install made by an older Luch ----------------------------------------------------------------------------
# What an older Luch leaves after its heal took this release from the user's Flatpak (for the last time): the new
# self-heal script in /var/lib/luch but no luch-deck-root.sh, copies of the plugin and the helper the user owns.
echo "an older install: the heal takes the release itself"
reset; decky; release $F/www/github 1; user_flatpak 1
s=/home/deck/.local/share/flatpak/app/$APP/current/active/files/share/luch
install -d /var/lib/luch /etc/luch; printf 'LUCH_USER=deck\nLUCH_MANAGE_DECKY=0\n' >/etc/luch/heal.conf
install -m755 $s/deckyheal/luch-deckyheal.sh $s/deckyheal/luch-decky-install.sh /var/lib/luch/
mkdir -p "$(plugin)"; cp -a $s/decky-plugin/. "$(plugin)/"; cp -a $s/helper "$(plugin)/helper"; chown -R deck: "$(plugin)"
cp -a "$(plugin)" /var/lib/luch/plugin; chown -R deck: /var/lib/luch/plugin
heal
check "root's luch-deck-root.sh is there" sh -c "[ \"\$(stat -c %U /var/lib/luch/luch-deck-root.sh)\" = root ]"
check "root's helper is the release's" sh -c "[ \"\$(/var/lib/luch/helper/luch-kms)\" = 1 ]"
check "the store is root's alone" all_root /var/lib/luch
check "the plugin in Decky is root's copy" all_root "$(plugin)"
check "no helper is left in Decky's folder" test ! -e "$(plugin)/helper"

# --- 4. luch-setup --remove ------------------------------------------------------------------------------------------
echo "luch-setup --remove"
reset; decky; release $F/www/github 1; user_flatpak 1; setup >/dev/null 2>&1
: >$F/root-script
runuser -u deck -- env HOME=/home/deck XDG_RUNTIME_DIR=/tmp/deck-run LANG=C PATH="$PATH" bash $D/luch-setup --remove \
    >/tmp/remove.out 2>&1 </dev/null
check "luch-setup hands pkexec a script" test -s $F/root-script
check "the user and the plugin folder are arguments, not part of the script" sh -c "! grep -q '/home/deck/homebrew/plugins' $F/root-script"
root_script >>/tmp/remove.out 2>&1
check "the plugin is gone" test ! -e "$(plugin)"
check "the store is gone" test ! -e /var/lib/luch
check "the timer is gone" test ! -e /etc/systemd/system/luch-deckyheal.timer

echo "$PASS passed, $FAIL failed"
[ "$FAIL" = 0 ]
