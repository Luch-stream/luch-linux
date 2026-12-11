#!/bin/sh
# install.sh never waits on a question from the package manager (CI's "install-sh" job, or by hand):
#
#     docker run --rm -v "$PWD:/src:ro" ubuntu:24.04 sh /src/contrib/tests/install-question-test.sh
#
# The package manager's output goes to a log, so a question it asked would wait where nobody sees it: "Installing
# system packages…" for ever. Here it always asks, on ALT (apt-rpm) and on Debian, with an input that stays open and
# never answers (a terminal nobody types in): install.sh has to go on without it, say that the packages did not
# install, and say where the package manager's log is. Run as root in a throwaway container: install.sh does what it
# does with the password (root's copy of luch-kms, the udev rule) for real there. SPDX-License-Identifier: GPL-3.0-or-later
set -eu
SRC=${SRC:-/src}
fail() { printf '::error::%s\n' "$*" >&2; exit 1; }

T=$(mktemp -d)
# A release: install.sh next to bin/, programs that do nothing.
mkdir -p "$T/rel/bin"
cp "$SRC/install.sh" "$T/rel/"
for b in luchd luchctl luch-kms luch-recv luch-gui; do
    printf '#!/bin/sh\nexit 0\n' >"$T/rel/bin/$b" && chmod 755 "$T/rel/bin/$b"
done
# An input that never ends and never answers.
mkfifo "$T/tty"
exec 3<>"$T/tty"

for family in alt debian; do
    F=$T/fake-$family
    mkdir -p "$F" "$T/home-$family" "$T/tmp-$family"
    # Root already: sudo only runs the command.
    printf '%s\n' '#!/bin/sh' 'while [ $# -gt 0 ]; do case $1 in -*) shift ;; *) break ;; esac; done' \
        '[ $# -eq 0 ] || exec "$@"' >"$F/sudo"
    # A package manager that asks before installing, and installs only when told yes.
    printf '%s\n' '#!/bin/sh' 'echo "apt-get $*" >>"$FAKE_LOG"' 'case " $* " in *" install "*) ;; *) exit 0 ;; esac' \
        'printf "Do you want to continue? [Y/n] "' 'if read -r a; then echo "answered: $a" >>"$FAKE_LOG"; exit 0; fi' \
        'echo "no answer" >>"$FAKE_LOG"; exit 1' >"$F/apt-get"
    case $family in
        # apt is an rpm package: ALT; nothing else is installed.
        alt) printf '%s\n' '#!/bin/sh' 'case " $* " in *" apt ") exit 0 ;; esac' 'exit 1' >"$F/rpm" ;;
        debian) printf '%s\n' '#!/bin/sh' 'exit 0' >"$F/dpkg-query" ;;
    esac
    chmod 755 "$F"/*
    code=0
    FAKE_LOG=$T/$family.pm PATH=$F:$PATH HOME=$T/home-$family TMPDIR=$T/tmp-$family LUCH_AS_ROOT=1 LANG=C.UTF-8 \
        timeout 60 sh "$T/rel/install.sh" --yes <"$T/tty" >"$T/$family.out" 2>&1 || code=$?
    echo "--- $family (install.sh ended with $code)"
    cat "$T/$family.out"
    echo "--- the package manager"
    cat "$T/$family.pm"
    [ "$code" != 124 ] || fail "$family: install.sh waited on the package manager's question for a minute"
    grep -q 'apt-get.* install ' "$T/$family.pm" || fail "$family: the packages were not installed through apt-get"
    grep -qx 'no answer' "$T/$family.pm" || fail "$family: the package manager's question got an answer"
    grep -q 'Some packages did not install' "$T/$family.out" || fail "$family: the failed packages were not told"
    grep -qF "$T/tmp-$family/luch-packages.log" "$T/$family.out" || fail "$family: the package manager's log was not shown"
done
echo "OK: install.sh does not wait on the package manager"
