# Input from the receiver

A tablet showing this computer's desktop can be touched like a touch screen, and a keyboard, mouse or gamepad
plugged into a TV can drive the computer. The wire format is PROTOCOL.md section 4i (in luch-android); this page
says how `luchd` does it and why.

## What others do

- **Moonlight / Sunshine.** Input rides the ENet control stream: one ENet channel per device class (mouse,
  keyboard, each gamepad, touch, pen). Mouse, keyboard and gamepad state are sent reliably. Touch and pen hover and
  motion are sent unreliably, since the next sample replaces them. Packet types: relative and absolute mouse (the
  absolute one carries the reference size), buttons, a 120-per-notch wheel, keys as Windows VK codes, a
  multi-controller state (buttons, two triggers, four stick axes) and Sunshine's own touch and pen packets
  (pointer id, normalized x/y floats, pressure or hover distance, contact area, rotation, tilt). Both ends
  coalesce. Relative motion and scroll are summed, an absolute position or a pad state keeps only the newest
  sample, and pen motion is batched at 1 ms. On Linux Sunshine injects through inputtino (uinput, uhid), which
  needs write access to `/dev/uinput`.
- **Miracast UIBC.** A TCP channel negotiated over RTSP (`wfd_uibc_capability`). "Generic" input (touch down,
  move and up with a pointer id, keys, zoom, scroll, rotate) has its coordinates scaled to the negotiated
  resolution. "HIDC" input passes HID reports through.
- **Steam Link / Remote Play.** The host makes virtual controllers with uinput through Steam Input. The
  `steam-devices` udev rules give the logged-in user access to `/dev/uinput`.
- **The RemoteDesktop portal.** `NotifyPointerMotion` / `MotionAbsolute` / `Button` / `Axis(finish)` /
  `AxisDiscrete`, `NotifyKeyboardKeycode` (evdev codes) and `NotifyTouchDown` / `Motion` / `Up` (slot, x and y in
  the stream's logical pixels, naming the stream's PipeWire node). Version 2 adds `persist_mode` and
  `restore_token` in `SelectDevices`, and `ConnectToEIS`, a libei socket that replaces the Notify calls. The
  portal has keyboard, pointer and touch screen, but no tablet with pressure and no gamepad. A RemoteDesktop
  session can carry a ScreenCast (`ScreenCast.SelectSources` on the same session), so one dialog approves both.
  GNOME (EIS since 45) and KDE (touch, EIS through KWin) implement it. niri, xdg-desktop-portal-wlr and Hyprland
  have no RemoteDesktop.

## The design and why

- **The portal first, combined with the screencast.** It needs no root and no udev rule, and it works on GNOME
  and KDE under Wayland. Touch is real multitouch on the very stream that is shown, so the compositor maps it to
  the right monitor or window. The person approves the picture and the control in one dialog, and the restore
  token (`~/.config/luch/restore-token-remote*`) means no dialog next time. A desktop without that portal, or a
  person who turns control off in the dialog, still gets the plain screencast.
- **uinput where the portal has nothing**: gamepads (an Xbox 360 layout, 045e:028e, which games and Steam know
  without a mapping), a stylus with pressure (a direct tablet), and keyboard, mouse and touch on niri and wlroots
  (absolute positions as a fraction of the whole desktop; niri's output layout comes from `niri msg -j outputs`).
  It is used only when `/dev/uinput` is writable for the user (`input` group or `steam-devices`). luchd never
  asks for root.
- **XTest on X11.** An X11 desktop has no RemoteDesktop portal (Cinnamon, MATE, Xfce, i3; LUCH-44), and luchd
  records its picture from the X server itself (`x11.rs`, docs/dbus.md `Screens`). Its input goes in through the
  same X server's XTest extension: the pointer at absolute positions of the shown monitor or window (a window is looked
  up as it moves and is resized, and the bars around it worked out from its size now, so a point lands where the
  picture shows it), the buttons (left 1, middle 2, right 3, back 8, forward 9),
  the wheel as buttons 4 to 7 (a smooth scroll a notch per 15 px), and keys as X keycodes (evdev + 8, what the
  evdev and libinput X drivers and Xvfb use; the X server applies the layout, as it does for a real keyboard, so no
  keysym is looked up; a key above evdev 247, which has no X keycode, goes to uinput where it may). Its connection
  lives on a thread of its own, so an X server that is grabbed or slow never holds luchd's runtime. It needs no
  permission and no udev rule, and on X11 it comes before uinput for these; uinput
  still makes the gamepads and the stylus where it may. A touch is the pointer there (no touch screen device). The
  fast mode on X11 uses it too, for the biggest monitor (what luch-kms shows). `LUCH_INPUT=uinput` or `portal`
  leaves XTest out.
- **D-Bus Notify calls, not libei yet.** A Notify call on the session bus costs about 0.1 ms, far below a frame,
  and needs no new library. `ConnectToEIS` is the next step once a Rust libei crate is worth the dependency.
  After that call the Notify methods may not be used.
- **UDP on the video flow, not a new socket.** The receiver sends from its video socket to the address and port
  the video comes from. The computer's firewall lets that in as the answer of a flow it opened (no port to open
  for firewalld or ufw), `ready` needs no new port, and the VPN binding of the video socket covers it. The socket
  is connected, so the kernel already drops datagrams from any other address and port.
- **State, not events.** Every datagram carries the full touch state, running totals of pointer motion and wheel,
  numbered key events repeated for 300 ms with a held list, and gamepad state. A lost datagram costs one
  in-between position and never leaves a stuck key or a lost click. No acknowledgements, no retransmission
  delay. Sunshine needs ENet's reliability for keys; this needs none.
- **Coalescing**: the receiver sends on every change, the newest state replacing one not yet sent. luchd's queue
  is 64 datagrams deep and drops when the injector falls behind, since the next state supersedes them anyway.
- **The person decides.** The first use asks with a notification: "May Living room TV control this computer?"
  (allow once / always / don't allow; no answer in 60 s is a no). "Always" is kept in `~/.config/luch/input` per
  receiver id and can be taken back (`SetInputChoice(id, "ask")`). A panel may ask it instead
  (`InputQuestion`: the Decky plugin, as Game Mode shows no notifications). Nothing is injected before a grant. Each
  datagram carries a random per-session token. It stops blind injection on the LAN. With sealed media and a
  receiver that lists `input_sealed`, the grant asks for sealed input (`"sealed":true`, PROTOCOL.md 4i): the records
  come sealed under the session's media key and luchd drops any datagram in the clear or that does not open, so
  keys typed on the receiver never cross the LAN readable. An older receiver sends in the clear as before.
- **No silent no.** When the receiver asks and nothing can inject (no RemoteDesktop session, no X server's XTest
  and no writable `/dev/uinput`, remote interaction left off in the dialog, a single window on KDE; in the fast mode, a yes whose
  RemoteDesktop session did not open or came without any device), the grant is `no` and luchd's person gets a
  notification saying why and what to do. With `LUCH_INPUT=off` the hello leaves `input` out of `want`, so a
  receiver never asks. Remote interaction left off also
  forgets the kept RemoteDesktop session (`restore-token-remote*`), as its restore token would keep it off for every
  later show: the next show asks in the dialog again. The Linux receiver, like Android's, tells its person
  "<sender> did not allow control" on a `no` to its own request (an unasked one is no news) and "<sender> took control back" on an `off`.
- **The pen** is a screen tablet (`INPUT_PROP_DIRECT`) through uinput: pressure over the whole 16-bit range, tilt
  on `ABS_TILT_X/Y` in hundredths of a degree with the resolution in units per radian (libinput then reports
  degrees), the barrel's turn on `ABS_Z` as a Wacom Art Pen's (libinput adds 90° to it, taken off here), the
  hover height on `ABS_DISTANCE`, the two barrel buttons, and the eraser as `BTN_TOOL_RUBBER`. The touch record
  carries position, pressure and hover; the pen record (type 5) the rest.
- **The watchdog**: no datagram for 500 ms while anything is held lets everything go.

## Where a point lands

The receiver sends fractions of the picture (0…65535). For the portal that becomes logical pixels of the stream
(`size` from the portal: a 4K monitor at 150 % is 2560×1440). For uinput it becomes a fraction of the bounding
box of all outputs, which needs the captured area's position in the layout (`map.rs`, with tests for a
monitor beside the laptop and outputs at negative coordinates). A window stream's position is unknown to uinput,
so windows take input through the portal only.

KWin gives a touch screen that is not tied to an output to the laptop's panel, even a panel that is off, and drops its
touches. At the grant on KDE, luchd therefore makes the uinput touch screen, sets its `outputName` (D-Bus,
`org.kde.KWin.InputDevice`) to the output that is shown, and then sends it points of that output's unturned panel. KWin
remembers the setting. The stylus is left as it was: KWin puts one with no output on the active output. The Flatpak has
neither `kscreen-doctor` nor access to KWin, so none of this happens there.

## Switches

`LUCH_INPUT=off` turns input off. `uinput` skips the portal and uses uinput only. `portal` never uses uinput.

## Not done

- A phone as the remote of a TV session (the reverse direction), input from the web receiver, and an Android
  sender obeying input (it would need an accessibility service).
- `fast` (KMS) takes input only through uinput, or XTest on X11. A RemoteDesktop session without a screencast has no
  stream for absolute positions.
- KDE persists its sessions with a `restore_data` of its own instead of `restore_token`. If no token comes back,
  KDE asks each time.

## Tests

`cargo test -p luchd input` (under `dbus-run-session`) covers:

- packet parsing;
- the tracker: loss, wrap-around, the watchdog;
- the coordinate mapping;
- uinput's event sequences and ioctl numbers;
- the permission steps and the notification;
- a fake xdg-desktop-portal on the private bus, played the whole way: UDP datagram, gate, tracker, injector,
  ashpd, and the portal calls with their arguments.

`docker run --privileged … cargo test -p luchd uinput_device -- --ignored` makes real uinput devices and reads a
gamepad's events back from the kernel.
