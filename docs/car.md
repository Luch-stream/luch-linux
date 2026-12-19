# The car output (experimental)

luchd can show this computer on a car's head unit made for Android Auto, the way a phone does. It speaks the phone
side of the projection protocol with [linauto](../third_party/linauto/README.md) (GPL-3.0-or-later), on a car's
Wi-Fi or by USB. It is an **experiment**: many head units accept only phones certified by Google, and Luch is not.
"Android Auto" is Google's trademark; Luch is not affiliated with Google.

## What the car shows

- **Luch's car screen**: the Luch logo, the clock, the car's name, what plays (MPRIS) and a hint. It is what the car
  gets first, and the only thing it gets while it moves.
- **This computer's screen**, through the desktop's screen-sharing portal (the person picks the monitor), fitted
  into the car's picture. Only when the car is parked: a tap on Luch's car screen in the car, `luchctl car screen`
  or the window's button. The car's Back or Home, or a tap in the top-left corner, goes back.

The car is taken as moving until it says it is not: when its driving status has the NO_VIDEO bit, when its speed
is over 2 m/s, and from the start until its first driving status comes (a car that never tells gets no screen).
Then only Luch's car screen is shown, and a tap or `luchctl car screen` does nothing. When it stops, the screen is
not shown again by itself: a new tap asks for it. The car's location is never asked for. The portal's dialog, when
the screen is asked for the first time, runs beside the connection: the car is answered meanwhile.

The picture is H.264 constrained baseline in the mode nearest this computer's display among those the car offers.
Encoders, the first that works: `vah264lpenc`, `vah264enc` (VA-API), `x264enc`, `openh264enc`; each is tried
with one picture first. Pictures go only as the car acknowledges them; the last one is sent again once a second.

## Ways to the car

- **Wireless.** Pair this computer with the car over Bluetooth, as a phone (in the car's settings). luchd registers
  the car's wireless service with BlueZ (RFCOMM, UUID `4de17a00-52cb-11e6-bdf4-0800200c9a66`) and connects it on a
  paired car that offers it. The car tells its Wi-Fi; NetworkManager joins it for this connection only (kept in
  memory, never the default route, open networks refused) and luchd opens TCP to the head unit (port 5288 unless
  the car says otherwise). Two handshakes are known (built-in head units, and adapters); after a failure the other
  one is tried. When it ends the computer goes back to its network.
- **USB.** The computer must be able to act as a USB *device* (a USB device controller in `/sys/class/udc`, as on
  some single-board computers and phones running Linux; most PCs cannot). Then `linauto-usbd` (from linauto, run
  as root) hands the connection over its socket `/run/linauto/usbd.sock`.
- **TCP**, for tests: `luchctl car connect HOST:PORT` to linauto's head-unit simulator or a head unit on the
  network.

## Turning it on

The first time asks to accept a warning (the window's "Car screen" card in the settings, or
`luchctl car on --accept-experimental`): what the experiment is and what is recorded. Then:

```sh
luchctl car                       # state
luchctl car on [--wireless on|off] [--usb on|off]
luchctl car screen | dashboard    # what the car shows
luchctl car stop                  # end the connection
luchctl car off
luchctl car records               # the last connections' summaries
```

Settings are in `$XDG_CONFIG_HOME/luch/car.json`; this computer's certificate for the car in
`$XDG_CONFIG_HOME/luch/car/` (key owner-only).

## Records

Every connection is recorded in detail in `$XDG_STATE_HOME/luch/car/car-<time>-<pid>/` (the last 30 kept):

- `report.json`: the car (make, model, head unit, software), its services (video modes, audio, input, sensors),
  the mode chosen, the encoder, TLS, the wireless handshake, how far it got (`reached`, `stage`), counts, the error;
- `log.txt`: each message's channel, kind and size with the time, and what luchd did;
- `messages.cap`: linauto's capture of the messages' kinds and times, never their bodies (no picture).

Never recorded: the picture, the car's location, its VIN or id, Bluetooth addresses, the Wi-Fi key, the names of
the car's and this computer's networks. Nothing is sent by itself:
"Report a problem" adds the newest records to the report, so that cars that fail can be made to work.

## Testing without a car

`cargo test -p luchd car::` runs the whole session against linauto's simulated head unit in the process (TLS,
discovery, the mode, pictures within the credit, a tap, the car moving, the end). With linauto's `linauto-hu-sim`:

```sh
linauto-hu-sim --listen 127.0.0.1:5288 --cert hu.crt --key hu.key --video-out car.h264 --at 9:driving:1
luchctl car on --accept-experimental --wireless off
luchctl car connect 127.0.0.1:5288
```

CarPlay is not possible: a head unit asks the phone for Apple's authentication chip (MFi).
