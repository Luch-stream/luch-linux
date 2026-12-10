#!/bin/sh
# The X11 path (LUCH-44: X11 desktops without the ScreenCast portal) end to end on Xvfb with a window manager, in a
# throwaway container with this checkout's build tools, GStreamer's good, ugly and libav plugins, Xvfb, openbox,
# xterm, xdotool and xsetroot:
#
#     docker run --rm -v "$PWD:/src" -w /src <image> sh contrib/tests/x11-test.sh
#
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
[ -f /.dockerenv ] || { echo "x11-test: only in a throwaway container" >&2; exit 2; }
export DISPLAY=:77
# A server left on :77 (an earlier run cut short) would hold the last run's windows: the tests then find those.
if xdpyinfo >/dev/null 2>&1; then echo "x11-test: $DISPLAY is taken (an earlier run's Xvfb?)" >&2; exit 2; fi
Xvfb $DISPLAY -screen 0 1280x800x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
xvfb=$!
for _ in $(seq 50); do xdpyinfo >/dev/null 2>&1 && break; sleep 0.1; done
openbox >/tmp/openbox.log 2>&1 &
wm=$!
sleep 1
xsetroot -solid blue
# No session bus: no portal, the X server's route.
unset DBUS_SESSION_BUS_ADDRESS XDG_SESSION_TYPE WAYLAND_DISPLAY
rc=0
cargo test -p luchd x11 -- --ignored --test-threads=1 "$@" || rc=$?
pkill -f "xterm -T luch-x11-test" 2>/dev/null || true
kill $wm $xvfb 2>/dev/null || true
wait 2>/dev/null || true
exit $rc
