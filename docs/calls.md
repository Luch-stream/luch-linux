# Phone calls on the computer

A phone that runs Luch tells this computer about its phone calls, and the computer answers, declines, hangs up and
dials on it ([PROTOCOL.md 4r](https://github.com/Luch-stream/luch-android/blob/main/PROTOCOL.md)). A ringing call is a
notification with **Answer** and **Decline**; `luchctl call` and the D-Bus interface `dev.luch.Calls1` do the same and
the rest.

What has been run, and what has not: everything here is tested against a fake phone that sends the protocol's own
examples, and against fakes of the D-Bus services named below. **Nothing here has been run against a real phone,
a real PipeWire telephony service, oFono or BlueZ yet.**

## Setting it up

1. Pair the phone with this computer as a Luch receiver (the phone's receiver switched on; `luchctl pair <phone>`).
2. On the phone, in Luch's settings, switch calls on for this computer. It is off for every computer until then;
   the phone asks for its permissions at that moment.
3. `luchctl call phones` lists the phone. luchd keeps one quiet, encrypted connection to it for as long as it is
   listed, and asks each paired receiver once whether it is such a phone (`Refresh` asks again).

## The voice

Luch carries the call's card and its buttons. Where the voice goes, `Calls` says for each call (`voice`):

| `voice` | The voice is | When |
|---|---|---|
| `hfp` | on this computer, over Bluetooth | this computer is the phone's Bluetooth hands-free and has the call there |
| `phone` | on the phone ("control only") | no such Bluetooth link; `voice_detail` says why |
| `luch` | on this computer, over Luch | experimental, below |

**Bluetooth hands-free (the baseline).** Pair the phone with the computer over Bluetooth too, with the computer as
the hands-free unit (HFP, the HF role), which needs a telephony service:

- PipeWire 1.4 or newer with the hands-free role switched on in WirePlumber (`bluez5.roles` including `hfp_hf`,
  e.g. in `~/.config/wireplumber/wireplumber.conf.d/`: `monitor.bluez.properties = { bluez5.roles = [ a2dp_sink
  a2dp_source hfp_hf hfp_ag ] }`); it then owns `org.pipewire.Telephony` on the session bus; or
- oFono (`org.ofono` on the system bus), whose `hfp` modems are the paired phones.

luchd then answers, dials and sends tones through that link, so that the phone sends the call's voice to the
computer as it would to a headset, and PipeWire plays it and gives it the microphone. It finds the phone's call there
by its state and number, or the phone by its Bluetooth name. When a telephony service runs but has no gateway for
the phone, luchd asks BlueZ once a minute at most to connect the hands-free profile of the paired Bluetooth device
of the phone's name (`Device1.ConnectProfile`); it never pairs, scans or changes the adapter. With no link, the
command goes over Luch and the voice stays on the phone: `voice` is `phone` and `voice_detail` begins `control
only:` with the reason (no telephony service, no hands-free link, the link could not be connected).

**Over Luch (experimental, off by default).** With `VoiceOverLuch` on (`luchctl call voice on`, or
`LUCH_CALL_VOICE=luch` in luchd's environment) and a phone that lists `luch` (it needs shell-level access, Shizuku,
and a modem that allows it), a call answered over Luch has its voice carried over Luch: two sealed Opus streams
(48 kHz mono, 20 ms frames, a key each way), as the sound of a mirror is carried. In PipeWire (through its
PulseAudio server, as luchd's other sound) they are a record stream on the default microphone and a playback stream
on the default output, both `media.role=phone`:

```
default microphone ─▶ [echo-cancel] ─▶ "Luch call" record stream ─▶ Opus ─▶ up, sealed ─▶ phone
phone ─▶ down, sealed ─▶ Opus ─▶ "Luch call" playback stream ─▶ default output
                                       └─▶ (reference of echo-cancel)
```

What is missing in it:

- it was never run against a phone (the phone's side needs Shizuku and a modem that hands the call's sound out),
  nor against a real sound server: the tests use a tone for the microphone and an appsink for the speaker;
- no echo cancelling: on speakers the far end hears itself. Its place is PipeWire's
  `libpipewire-module-echo-cancel` between the microphone and the record stream, with the playback stream's sink as
  its reference; the later intercom between Luch devices uses the same pair of streams and the same place;
- no jitter buffer of luchd's own (frames are played as they come; the sink's 40 ms is all there is), no following
  of the phone's clock, and a lost frame is repaired only from the next packet's copy or by Opus's concealment;
- only Opus at 48 kHz: a phone that answers with `audio/pcm` is refused;
- the streams are not nodes of their own (`Audio/Source` for the far end, `Audio/Sink` for the microphone) that
  other programs could record or feed: they are plain streams on the defaults;
- a call dialled or answered over the hands-free link never uses it, and `Voice` must be called by hand for a call
  that was not answered here.

## Privacy

Numbers and names are shown in the notification and given over D-Bus on the session bus, and go nowhere else: not
into luchd's log, its crash or problem reports or any counter. A call is logged by its id, state and direction and
its number as a count of digits (`call 1 ringing in number <8 digits> named`); the tests check that no kept log line
holds a run of a number's digits or a part of a name. Calls travel only on the paired TLS connection, never the
plain port.

## `luchctl call`

| Command | Does |
|---|---|
| `luchctl call` (`call list`) | the calls now, one a line, with where each one's voice is |
| `luchctl call phones` | the phones that have calls on for this computer, what each can do, the Bluetooth link |
| `luchctl call answer [call]` | answers the ringing call (the only one, or by its id) |
| `luchctl call decline [call]` | declines it |
| `luchctl call hangup [call]` | ends a call; every call of the phone without an id |
| `luchctl call dial <number>` | dials; spaces, brackets and dashes in the number are fine |
| `luchctl call tones <digits> [call]` | DTMF in the active call |
| `luchctl call mute on\|off` | the phone's microphone in the call |
| `luchctl call voice [on\|off]` | the experimental voice over Luch: says or sets `VoiceOverLuch` |
| `luchctl call voice start [call]`, `voice stop` | starts or stops it for a call by hand |

Each takes `--phone <id or name>` where more than one phone has calls on.

## D-Bus: `dev.luch.Calls1`

On luchd's bus name `dev.luch.Luch1` (the session bus), object **`/dev/luch/Calls1`**, interface
**`dev.luch.Calls1`**. Lists are JSON in a string, as in `dev.luch.Luch1`; a refusal is
`org.freedesktop.DBus.Error.Failed` with the reason in words (the phone's own when it gave some). `phone` is a
phone's id or its name; empty means the phone that has the call named, else the one with a call that fits, else the
only phone. `call` is a call's `id`; empty means the only call that fits (the ringing one for `Answer`).

```sh
gdbus introspect --session --dest dev.luch.Luch1 --object-path /dev/luch/Calls1
```

| Member | |
|---|---|
| `Calls() → s` | every call of every phone, a JSON array of `{phone, phone_name, id, state, dir, end, number, name, line, muted, voice, voice_detail}`. `state`: `ringing`, `dialing`, `active`, `held`, `ended` (listed once, with `end`: `missed`, `declined`, `remote`, `local`, `ended`); `dir`: `in`, `out`; `number`, `name`, `line`, `dir`, `end` only when the phone told them. An Android phone says `active` for a call it is still dialling and never `held` |
| `Phones() → s` | the phones with calls on for this computer: `{id, name, connected, can, voice, voice_over_luch, bt_name, hfp, hfp_service, hfp_detail}`. `can`: what the phone does over Luch (`answer`, `decline`, `hangup`, `dial`, `tones`, `mute`); `hfp`: this computer is its Bluetooth hands-free now (`hfp_service`: `pipewire`, `ofono` or empty) |
| `Refresh()` | asks every paired receiver again whether it is a phone with calls on for this computer |
| `Answer(s phone, s call)` | answers a ringing call: over the hands-free link when the call is there, else over Luch |
| `Decline(s phone, s call)` | declines a ringing call |
| `Hangup(s phone, s call)` | ends the call; every call of the phone when `call` is empty |
| `Dial(s phone, s number)` | dials: through the phone's hands-free gateway when there is one, else over Luch |
| `SendTones(s phone, s call, s tones)` | DTMF (`0`–`9`, `*`, `#`, `A`–`D`, at most 32): over Luch when the phone lists `tones`, else over the hands-free link, else an error saying the Bluetooth link is needed |
| `Mute(s phone, b on)` | mutes or opens the phone's microphone in its call |
| `Voice(s phone, s call, b on)` | experimental: starts or stops the voice of a call over Luch |
| `VoiceOverLuch` (`b`, read/write, default `false`) | experimental: a call answered over Luch has its voice carried over Luch, with a phone that can; kept in `~/.config/luch/call-voice` |
| `CallsChanged(s calls)` (signal) | the calls or a phone changed: `calls` is what `Calls` says now |
