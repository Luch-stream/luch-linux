#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# A stand-in for the Luch app's native host with made-up receivers, for the store's screenshots (shots.js): the
# popup and the page's TV controls as they are, with nobody's TV in them. Speaks the host's messages
# (browser-extension/README.md): a 4-byte native-endian length, then JSON.
import json
import struct
import sys
import threading
import time

RECEIVERS = [
    {"id": "living-room", "name": "Living room TV", "model": "Android TV · Luch 0.5", "connected": True,
     "media": True, "media_types": ["video/mp4", "application/vnd.apple.mpegurl", "application/dash+xml"]},
    {"id": "bedroom", "name": "Bedroom projector", "model": "Android TV · Luch 0.5", "connected": False,
     "media": True, "media_types": ["video/mp4", "application/vnd.apple.mpegurl"]},
    {"id": "kitchen", "name": "Kitchen tablet", "model": "Android 5.1 · Luch 0.5", "connected": False, "media": True},
]
lock = threading.Lock()


def send(obj):
    data = json.dumps(obj).encode()
    with lock:
        sys.stdout.buffer.write(struct.pack("=I", len(data)) + data)
        sys.stdout.buffer.flush()


def playing(receiver):
    """What a TV playing the film says now and then: 18 min into 1 h 32 min, 1080p, two sound tracks."""
    pos = 18 * 60 + 7.0
    while True:
        send({"event": "state", "receiver": receiver, "state": {
            "state": "playing", "pos": pos, "dur": 92 * 60 + 14.0, "rate": 1, "w": 1920, "h": 1080,
            "tracks": {"audio": [{"id": "a1", "label": "English", "lang": "en"},
                                 {"id": "a2", "label": "Русский", "lang": "ru"}],
                       "sub": [{"id": "s1", "label": "English", "lang": "en"}]},
            "sel": {"audio": "a1"}}})
        time.sleep(1)
        pos += 1


def main():
    while True:
        head = sys.stdin.buffer.read(4)
        if len(head) < 4:
            return
        (n,) = struct.unpack("=I", head)
        req = json.loads(sys.stdin.buffer.read(n))
        op = req.get("op")
        ok = {"receivers": RECEIVERS, "version": "0.5.0", "cast": "media", "state": {}}.get(op, True)
        send({"id": req.get("id"), "ok": ok})
        if op == "cast":
            threading.Thread(target=playing, args=(req["receiver"],), daemon=True).start()


main()
