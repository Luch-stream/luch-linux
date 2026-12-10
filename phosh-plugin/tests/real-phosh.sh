#!/bin/sh
# The plugin in a real Phosh, without a screen: phoc's headless backend runs Phosh with the Luch tile enabled in its
# quick settings; the tile must be made (its debug line) and ask the session bus for luchd (its D-Bus match), with no
# warning from Phosh that it was not found. Run as root in a throwaway container with phosh and phoc installed, after
# `meson setup build phosh-plugin && meson compile -C build` (CI: .github/workflows/ci.yml, job phosh-plugin).
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
build=${1:-build}
out=$(mktemp -d)

# Where this Phosh loads plugins from: beside its own.
dir=$(find /usr/lib* -type d -path '*/phosh/plugins' | head -1)
[ -n "$dir" ] || { echo "no Phosh plugins directory"; exit 1; }
install -m644 "$build/libphosh-plugin-luch-quick-setting.so" "$dir/"
sed "s|^Plugin=.*|Plugin=$dir/libphosh-plugin-luch-quick-setting.so|" "$build/luch-quick-setting.plugin" \
    > "$dir/luch-quick-setting.plugin"
echo "installed into $dir"

phosh=$(command -v phosh || ls /usr/libexec/phosh /usr/lib/*/phosh/phosh 2>/dev/null | head -1)
schema=$(gsettings list-schemas | grep -x -e mobi.phosh.shell.plugins -e sm.puri.phosh.plugins | head -1)
echo "phosh: $phosh, schema: $schema"

export XDG_RUNTIME_DIR="$out/run"
mkdir -m700 -p "$XDG_RUNTIME_DIR"
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 GSETTINGS_BACKEND=keyfile
export XDG_CONFIG_HOME="$out/config" LANGUAGE=en NO_AT_BRIDGE=1
export G_MESSAGES_DEBUG=phosh-plugin-luch-quick-setting

# The session bus where a real session has it: ALT's Phosh runs in secure mode (AT_SECURE), where GLib
# ignores DBUS_SESSION_BUS_ADDRESS and looks in XDG_RUNTIME_DIR only.
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --fork --print-pid > "$out/bus.pid"
gsettings set "$schema" quick-settings "['luch-quick-setting']"
dbus-monitor --session "type='method_call',member='AddMatch'" > "$out/bus" 2>&1 &
monitor=$!
timeout 25 phoc -E "$phosh" > "$out/log" 2>&1 || true
kill "$monitor" "$(cat "$out/bus.pid")" 2>/dev/null || true
command -v getcap >/dev/null && getcap "$phosh" || true
echo '--- phosh (Luch lines and warnings) ---'
grep -i -e luch -e 'quick setting' "$out/log" || true
echo '---'

if grep -q "Custom quick setting 'luch-quick-setting' not found" "$out/log"; then
  echo "FAIL: Phosh did not find the tile"; exit 1
fi
grep -q 'Luch tile made (LuchQuickSetting)' "$out/log" || { echo "FAIL: the tile was not made"; tail -40 "$out/log"; exit 1; }
grep -q "dev.luch.Luch1" "$out/bus" || { echo "FAIL: the tile did not look for luchd"; exit 1; }
if grep -i 'luch' "$out/log" | grep -q -e CRITICAL -e WARNING; then
  echo "FAIL: warnings about the tile"; exit 1
fi
echo "ok: Phosh loaded the Luch tile and it looks for luchd"
