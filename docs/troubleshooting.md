# Troubleshooting

- `luchctl list` is empty: the receiver app must be running, `avahi-daemon` active, and both devices
  on the same LAN segment (mDNS does not cross routers). luchd also asks every address of the subnet and listens
  over Bluetooth by itself; `luchctl find` goes further (on the TV choose "Say the address by sound", or hold the
  laptop's camera up to the TV's QR code) and says what it tries. Client isolation (many hotels) keeps devices
  apart altogether: then `luchctl direct` (or "Connect directly" in the menu) asks the TV over Bluetooth for its own
  Wi-Fi Direct network and joins it while showing; the laptop leaves its Wi-Fi meanwhile (Ethernet stays) and comes
  back when the session ends or on `luchctl direct off`. It needs NetworkManager and a receiver that offers it.
- Miracast TVs are not found (`luchctl find miracast`): `luchctl wifi-direct` says what is missing in plain words
  (a driver without Wi-Fi Direct, iwd, wpa_supplicant's D-Bus policy, a firewall); the checklist is in
  [wifi-direct.md](wifi-direct.md). Mirroring to one: `luchctl mirror <TV>` says each step (Asking the TV…,
  Waiting for Allow on the TV, Connecting…); one TV at a time that way, and the laptop's Wi-Fi keeps its network
  where the card allows it.
- `fast` fails with «needs CAP_SYS_ADMIN»: *Allow the fast mode again* in the menu, `luchctl update now`, or the
  install again with the password (a new `luch-kms` has no capability until root's copy is made from it).
- Logs: `journalctl --user -u luchd -f`. `LUCH_PROBE=1` in the service environment prints
  per-stage latency.
- The receiver cannot control the computer: answer the notification, or check `LUCH_INPUT` is not `off`.
  Gamepads and stylus pressure need write access to `/dev/uinput` (`input` group, or the `steam-devices` udev
  rules).
