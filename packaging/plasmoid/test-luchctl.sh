#!/bin/sh
# Tests of the widget's luchctl finder (contents/code/luchctl.sh): which luchctl it runs. Run: sh test-luchctl.sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
s=$here/contents/code/luchctl.sh
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
fail=0
fake() { mkdir -p "$(dirname "$1")"; printf '#!/bin/sh\necho %s "$@"\n' "$2" >"$1"; chmod +x "$1"; }
check() { # name, expected, HOME, PATH
    got=$(HOME=$3 PATH=$4 sh "$s" list 2>&1) || :
    if [ "$got" = "$2" ]; then echo "ok   $1"; else echo "FAIL $1: got '$got', expected '$2'"; fail=1; fi
}
base=/usr/bin:/bin
# Nothing installed: the widget is told so.
check "nothing installed" "luch-widget: no-luch" "$t/h0" "$base"
# install.sh's copy in ~/.local/bin, though not in PATH (Plasma's session often lacks it).
fake "$t/h1/.local/bin/luchctl" local
check "install.sh copy outside PATH" "local list" "$t/h1" "$base"
# A package's copy in PATH.
fake "$t/sys/luchctl" package
check "package in PATH" "package list" "$t/h0" "$t/sys:$base"
# Both: install.sh's copy wins (it is the one install.sh keeps up to date, and its luchd.service runs it).
check "install.sh copy before PATH" "local list" "$t/h1" "$t/sys:$base"
# Only the Flatpak (the Steam Deck).
mkdir -p "$t/fp"
printf '#!/bin/sh\n[ "$1" = info ] && exit 0\nshift; echo flatpak "$@"\n' >"$t/fp/flatpak"; chmod +x "$t/fp/flatpak"
check "Flatpak only" "flatpak --command=luchctl toxblh.luch.Luch list" "$t/h0" "$t/fp:$base"
# A Flatpak present but without Luch: not installed.
printf '#!/bin/sh\nexit 1\n' >"$t/fp/flatpak"
check "Flatpak without Luch" "luch-widget: no-luch" "$t/h0" "$t/fp:$base"
exit $fail
