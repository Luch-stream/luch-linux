#!/bin/bash
# Installs or updates Decky Loader from its GitHub release. Run as root; LUCH_USER is the Deck user.
#   luch-decky-install.sh latest    print the latest release tag
#   luch-decky-install.sh           install it (PluginLoader, version file, systemd unit) and start the loader
# Root runs PluginLoader, so it comes only from Decky's own release on GitHub, with the SHA-256 GitHub publishes for it
# in the same answer. There is no mirror: a mirror's release list could name any tag, binary and digest.
set -u
REPO=SteamDeckHomebrew/decky-loader
case "$(uname -m)" in aarch64 | arm64) ASSET=PluginLoader-arm64 ;; *) ASSET=PluginLoader ;; esac
say() { echo "luch-decky: $*" >&2; }

CURL="curl -fsSL --proto =https --proto-redir =https"
hex64() { case $1 in *[!0-9a-f]*) return 1 ;; esac; [ ${#1} = 64 ]; }
# A release tag as Decky names them (v3.1.0, v3.1.0-pre1): nothing that could become a path in a URL.
tag_ok() { [[ $1 =~ ^v[0-9][0-9A-Za-z.+-]*$ ]] && [ ${#1} -le 40 ]; }

# release -> "tag url sha256": GitHub's latest release of Decky (releases/latest: the newest that is no prerelease and
# no draft), the URL GitHub serves this asset from, and the SHA-256 GitHub publishes for it. Anything else (another tag
# shape, a URL off Decky's releases, no digest) is no release.
release() {
    $CURL --max-filesize 1048576 -m 15 "https://api.github.com/repos/$REPO/releases/latest" | head -c 1048576 | python3 -I -c '
import json, re, sys
asset, repo = sys.argv[1], sys.argv[2]
r = json.load(sys.stdin)
if not isinstance(r, dict) or r.get("prerelease") or r.get("draft"): sys.exit(1)
tag = r.get("tag_name", "")
if not (isinstance(tag, str) and len(tag) <= 40 and re.fullmatch(r"v[0-9][0-9A-Za-z.+-]*", tag)): sys.exit(1)
for a in r.get("assets", []):
    if a.get("name") != asset: continue
    url, d = a.get("browser_download_url", ""), str(a.get("digest") or "")
    if not (re.fullmatch(r"sha256:[0-9a-f]{64}", d) and url == f"https://github.com/{repo}/releases/download/{tag}/{asset}"):
        sys.exit(1)
    print(tag, url, d[7:]); sys.exit(0)
sys.exit(1)' "$ASSET" "$REPO"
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

rel=$(release) || { say "no Decky Loader release with a published SHA-256 found on GitHub"; exit 1; }
read -r tag url sha <<<"$rel"
tag_ok "$tag" && hex64 "$sha" || { say "not a release: $rel"; exit 1; }
[ "${1:-}" = latest ] && { echo "$tag"; exit 0; }

HOME_DIR=$(getent passwd "$LUCH_USER" | cut -d: -f6); HB=$HOME_DIR/homebrew
# No downgrade: a Loader there that says it is newer than the release (a prerelease the user chose) is kept, and that
# counts as done. Only when its binary is there: the version file is the user's, and with no binary a version in it
# (v9999) must not stop the repair.
have=$(head -c 64 "$HB/services/.loader.version" 2>/dev/null | head -n1)
if [ -x "$HB/services/PluginLoader" ] && tag_ok "$have" && [ "$have" != "$tag" ] &&
    [ "$(printf '%s\n%s\n' "$have" "$tag" | sort -V | tail -n1)" = "$have" ]; then
    say "Decky Loader $have is newer than the release $tag: kept"; exit 0
fi
tmp=$(mktemp -d) || { say "cannot make a temporary folder"; exit 1; }
say "downloading Decky Loader $tag"
$CURL --max-filesize 268435456 -m 300 -o "$tmp/PluginLoader" "$url" || { say "download failed"; rm -rf "$tmp"; exit 1; }
got=$(sha256sum <"$tmp/PluginLoader" | cut -d' ' -f1)
[ "$got" = "$sha" ] || { say "Decky Loader $tag does not match the SHA-256 GitHub publishes: not installed"; rm -rf "$tmp"; exit 1; }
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
say "Decky Loader $tag installed"
