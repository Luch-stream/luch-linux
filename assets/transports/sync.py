#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Copies Luch's icons from here (assets/transports, after build.py) into an app's repository, as its icons.copies
lists them, and writes the commit they came from and each copy's SHA-256 into that list.

An app keeps one icons.copies at its root: which outputs it uses and where they go. Its CI runs check-icons.py (put
next to it by this script), which says whether every copy is still the one listed, and then, with luch-linux fetched
at the commit named, whether the list is that commit's (check-copies.py --against).

    python3 assets/transports/sync.py ../luch-android        # copies, rewrites ../luch-android/icons.copies

icons.copies, one copy a line: `<sha256> <path here, under assets/transports> <path in the app>`; a line may give
`-` for the sha256 when it is new; `source luch-linux <commit>` names where they came from; `#` starts a comment.
"""
import hashlib
import pathlib
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    app = pathlib.Path(sys.argv[1]).resolve()
    listing = app / "icons.copies"
    comments, copies = [], []
    for line in listing.read_text().splitlines():
        if line.startswith("#"):
            comments.append(line)
        elif line.strip() and not line.startswith("source "):
            _, src, dest = line.split()
            copies.append((src, dest))
    sums = dict(reversed(l.split("  ", 1)) for l in (HERE / "SHA256SUMS").read_text().splitlines())
    out = []
    for src, dest in copies:
        if src not in sums:
            sys.exit(f"{src}: not an output of build.py (SHA256SUMS)")
        if sha(HERE / src) != sums[src]:
            sys.exit(f"{src}: not what SHA256SUMS says: run build.py")
        target = app / dest
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(HERE / src, target)
        out.append(f"{sums[src]} {src} {dest}")
    commit = subprocess.run(["git", "-C", str(HERE), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    dirty = subprocess.run(["git", "-C", str(HERE), "status", "--porcelain", "--", "."], capture_output=True, text=True).stdout
    if dirty:
        print(f"warning: assets/transports has changes not committed; the source names {commit}", file=sys.stderr)
    listing.write_text("\n".join(comments + [f"source luch-linux {commit}"] + out) + "\n")
    if app != HERE.parent.parent:  # luch-linux runs check-copies.py where it is
        shutil.copyfile(HERE / "check-copies.py", app / "check-icons.py")
    print(f"{app}: {len(out)} icons")


if __name__ == "__main__":
    main()
