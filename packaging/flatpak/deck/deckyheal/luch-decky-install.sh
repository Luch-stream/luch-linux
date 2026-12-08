#!/bin/bash
# Installs or updates Decky Loader from the first source that answers: the ALS mirror, then GitHub, or the other way
# round (LUCH_DECKY_ORDER="github als"). Run as root; LUCH_USER is the Deck user.
#   luch-decky-install.sh latest    print the latest release tag from the first source that answers
#   luch-decky-install.sh           install it (PluginLoader, version file, systemd unit) and start the loader
set -u
ORDER=${LUCH_DECKY_ORDER:-"als github"}
ALS=${LUCH_DECKY_ALS:-https://altlinux.space/plafonlinux/decky-loader}
GH=https://github.com/SteamDeckHomebrew/decky-loader
case "$(uname -m)" in aarch64 | arm64) ASSET=PluginLoader-arm64 ;; *) ASSET=PluginLoader ;; esac
say() { echo "luch-decky: $*" >&2; }

# release <source> -> "tag url", from the release list of that source
release() {
    local api
    case $1 in
        als) api="${ALS/\/\/altlinux.space\//\/\/altlinux.space\/api\/v1\/repos\/}/releases?limit=10" ;;
        github) api=https://api.github.com/repos/SteamDeckHomebrew/decky-loader/releases ;;
    esac
    local j; j=$(curl -fsSL -m 15 "$api") || return 1
    python3 -c '
import json, sys
for r in json.load(sys.stdin):
    if r.get("prerelease") or r.get("draft"): continue
    for a in r.get("assets", []):
        if a["name"] == sys.argv[1]:
            print(r["tag_name"], a["browser_download_url"]); sys.exit(0)
sys.exit(1)' "$ASSET" <<< "$j"
}

# Decky's release unit, as Decky publishes it: what is written when no source gives it (never the copy in the user's
# folder, which root would then run).
unit_template() {
    cat <<'UNIT'
[Unit]
Description=SteamDeck Plugin Loader
After=network.target
[Service]
Type=simple
User=root
Restart=always
KillMode=process
TimeoutStopSec=15
ExecStart=${HOMEBREW_FOLDER}/services/PluginLoader
WorkingDirectory=${HOMEBREW_FOLDER}/services
Environment=UNPRIVILEGED_PATH=${HOMEBREW_FOLDER}
Environment=PRIVILEGED_PATH=${HOMEBREW_FOLDER}
Environment=LOG_LEVEL=INFO
[Install]
WantedBy=multi-user.target
UNIT
}
# Files in the user's home are made by the user: root writing or changing owners there would follow a link the user
# put in its way.
as_user() { runuser -u "$LUCH_USER" -- "$@"; }

# unit <source> -> the release unit file of Decky, from that source
unit_url() { case $1 in als) echo "$ALS/raw/branch/main/dist/plugin_loader-release.service" ;;
                        github) echo "https://raw.githubusercontent.com/SteamDeckHomebrew/decky-loader/main/dist/plugin_loader-release.service" ;; esac; }

for src in $ORDER; do
    rel=$(release "$src") || { say "$src: no release found, trying the next source"; continue; }
    tag=${rel%% *}; url=${rel#* }
    [ "${1:-}" = latest ] && { echo "$tag"; exit 0; }

    HOME_DIR=$(getent passwd "$LUCH_USER" | cut -d: -f6); HB=$HOME_DIR/homebrew
    tmp=$(mktemp -d)
    say "$src: downloading Decky Loader $tag"
    curl -fL -m 300 -o "$tmp/PluginLoader" "$url" || { say "$src: download failed, trying the next source"; rm -rf "$tmp"; continue; }
    curl -fsSL -m 30 -o "$tmp/unit" "$(unit_url "$src")" && grep -q '^ExecStart=${HOMEBREW_FOLDER}/services/PluginLoader$' "$tmp/unit" ||
        unit_template > "$tmp/unit"

    systemctl stop plugin_loader 2>/dev/null
    # The layout Decky's own installer leaves: ~/homebrew and its folders the user's. Everything there is done as the
    # user, the binary too: root removing or writing by a path in the home folder would follow a link the user put in
    # its way. (The user can replace the binary in their own folder either way: that is Decky Loader's design.)
    as_user mkdir -p "$HB/plugins" || { say "cannot make $HB"; rm -rf "$tmp"; exit 1; }
    if [ -L "$HB" ] || [ -L "$HB/services" ]; then say "$HB/services is a link: not touched"; rm -rf "$tmp"; exit 1; fi
    # What the user cannot remove (a folder root made there) is moved aside, by the user, not removed by root.
    as_user rm -rf "$HB/services" 2>/dev/null || as_user mv -T "$HB/services" "$HB/services.old.$$" ||
        { say "cannot clear $HB/services"; rm -rf "$tmp"; exit 1; }
    as_user mkdir -p "$HB/services/.systemd" || { say "cannot make $HB/services"; rm -rf "$tmp"; exit 1; }
    chmod 755 "$tmp"; chmod 644 "$tmp/PluginLoader"
    as_user install -m755 "$tmp/PluginLoader" "$HB/services/PluginLoader" || { say "cannot write $HB/services"; rm -rf "$tmp"; exit 1; }
    printf '%s\n' "$tag" | as_user tee "$HB/services/.loader.version" >/dev/null
    sed "s|\${HOMEBREW_FOLDER}|$HB|" "$tmp/unit" > /etc/systemd/system/plugin_loader.service
    as_user tee "$HB/services/.systemd/plugin_loader-release.service" < "$tmp/unit" >/dev/null
    as_user touch "$HOME_DIR/.steam/steam/.cef-enable-remote-debugging" 2>/dev/null
    rm -rf "$tmp"
    systemctl daemon-reload; systemctl enable plugin_loader; systemctl start plugin_loader
    say "Decky Loader $tag installed from $src"; exit 0
done
say "no source answered (tried: $ORDER)"; exit 1
