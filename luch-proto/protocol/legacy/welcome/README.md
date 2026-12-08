What older receivers really sent and a sender must still read, though a receiver may no longer send it. Each file
fails `../../schema/welcome.json` on purpose; `check.py` makes sure it still does, and every sender's tests read
them all.

- `windows-0.6.4.json`, `mac-0.6.json`: `hw.display.hdr` was `false` (now the list of HDR formats; read `false` as
  `[]`, `true` as `["hdr10"]`).
- `android-0.6.2.json`: `volume` was `null` when apps may not set the volume (now left out; read `null` as absent).
- `android-0.6.2.json`, `windows-0.6.4.json`: `bench` was `null` until measured (now left out; read `null` as absent).
