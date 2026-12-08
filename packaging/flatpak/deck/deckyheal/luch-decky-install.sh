#!/bin/bash
# Installs or updates Decky Loader from the first source that answers: the ALS mirror, then GitHub, or the other way
# round (LUCH_DECKY_ORDER="github als"). Run as root; LUCH_USER is the Deck user.
#   luch-decky-install.sh latest    print the latest release tag from the first source that answers
#   luch-decky-install.sh           install it (PluginLoader, version file, systemd unit) and start the loader
set -u
ORDER=${LUCH_DECKY_ORDER:-"als github"}
ALS=${LUCH_DECKY_ALS:-https://altlinux.space/plafonlinux/decky-loader}
case "$(uname -m)" in aarch64 | arm64) ASSET=PluginLoader-arm64 ;; *) ASSET=PluginLoader ;; esac
say() { echo "luch-decky: $*" >&2; }

CURL="curl -fsSL --proto =https --proto-redir =https"
hex64() { case $1 in *[!0-9a-f]*) return 1 ;; esac; [ ${#1} = 64 ]; }

# release <source> -> "tag url sha256", from the release list of that source; the SHA-256 is the asset's digest as the
# source publishes it (GitHub does), "-" when it gives none
release() {
    local api
    case $1 in
        als) api="${ALS/\/\/altlinux.space\//\/\/altlinux.space\/api\/v1\/repos\/}/releases?limit=10" ;;
        github) api=https://api.github.com/repos/SteamDeckHomebrew/decky-loader/releases ;;
    esac
    local j; j=$($CURL -m 15 "$api") || return 1
    python3 -I -c '
import json, sys
for r in json.load(sys.stdin):
    if r.get("prerelease") or r.get("draft"): continue
    for a in r.get("assets", []):
        if a["name"] == sys.argv[1]:
            d = a.get("digest") or ""
            print(r["tag_name"], a["browser_download_url"], d[7:] if d.startswith("sha256:") else "-"); sys.exit(0)
sys.exit(1)' "$ASSET" <<< "$j"
}
# gh_digest TAG -> the SHA-256 GitHub publishes for this asset of Decky's release TAG (for a mirror that gives none)
gh_digest() {
    $CURL -m 15 "https://api.github.com/repos/SteamDeckHomebrew/decky-loader/releases/tags/$1" | python3 -I -c '
import json, sys
j = json.load(sys.stdin)
for r in (j if isinstance(j, list) else [j]):
    if r.get("tag_name") != sys.argv[2]: continue
    for a in r.get("assets", []):
        if a["name"] == sys.argv[1] and str(a.get("digest", "")).startswith("sha256:"):
            print(a["digest"][7:]); sys.exit(0)
sys.exit(1)' "$ASSET" "$1"
}

# Decky's release unit, as Decky publishes it (dist/plugin_loader-release.service), written from here: never downloaded
# (root would run what it says) and never the copy in the user's folder.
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

for src in $ORDER; do
    rel=$(release "$src") || { say "$src: no release found, trying the next source"; continue; }
    read -r tag url sha <<<"$rel"
    [ "${1:-}" = latest ] && { echo "$tag"; exit 0; }

    HOME_DIR=$(getent passwd "$LUCH_USER" | cut -d: -f6); HB=$HOME_DIR/homebrew
    tmp=$(mktemp -d)
    say "$src: downloading Decky Loader $tag"
    # Root runs this binary: only with the SHA-256 Decky's release publishes for it (GitHub's, for a mirror without one).
    hex64 "$sha" || sha=$(gh_digest "$tag") || sha=
    hex64 "$sha" || { say "$src: no SHA-256 published for Decky Loader $tag, not installed"; rm -rf "$tmp"; continue; }
    $CURL -m 300 -o "$tmp/PluginLoader" "$url" || { say "$src: download failed, trying the next source"; rm -rf "$tmp"; continue; }
    got=$(sha256sum <"$tmp/PluginLoader" | cut -d' ' -f1)
    [ "$got" = "$sha" ] || { say "$src: Decky Loader $tag does not match its SHA-256, trying the next source"; rm -rf "$tmp"; continue; }
    unit_template >"$tmp/unit"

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
