#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copies the protocol's schemas, examples and check into another repository's DEST directory, with the commit they
# came from in DEST/SOURCE, so that its CI can see the copy is luch-android's at that commit.
#   protocol/sync.sh ../luch-linux/luch-proto/protocol
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dest=$1
rm -rf "$dest"
mkdir -p "$dest"
(cd "$here" && tar cf - README.md check.py schema examples legacy invalid) | (cd "$dest" && tar xf -)
commit=$(git -C "$here" rev-parse HEAD)
dirty=$(git -C "$here" status --porcelain -- . | head -1)
[ -z "$dirty" ] || echo "warning: protocol/ has changes not committed; SOURCE names $commit" >&2
echo "luch-android $commit protocol" > "$dest/SOURCE"
