# Phone calls on the computer

A phone that runs Luch tells this computer about its phone calls, and the computer answers, declines, hangs up and
dials on it ([PROTOCOL.md 4r](https://github.com/Luch-stream/luch-android/blob/main/PROTOCOL.md)). A ringing call is a
notification with **Answer** and **Decline**; `luchctl call` and the D-Bus interface `dev.luch.Calls1` do the same and
the rest.

What has been run, and what has not: everything here is tested against a fake phone that sends the protocol's own
examples, and against fakes of the D-Bus services named below (BlueZ's adapter, device and agent manager among
them). **Nothing here has been run against a real phone, a real PipeWire telephony service, oFono or BlueZ yet.**
In particular, that BlueZ asks luchd's agent about the phone's pairing with the same six digits the phone shows,
that its policy lets luchd do what the pairing needs, and what `pw-dump` says of a real phone (the tests' samples
are written from PipeWire's documentation) are not yet seen on a machine.

## Three settings

For each paired computer the phone keeps one of three settings, and tells it in its welcome (`mode` in `Phones`):

| Setting | On this computer |
|---|---|
| `voice` | a ringing call is a notification with **Answer** and **Decline**; calls are answered, ended and dialled from here, and their voice is on this computer over Bluetooth |
| `notify` | a ringing call is a notification with **Decline** and no Answer; nothing is answered here, no Bluetooth is looked at or touched, the voice over Luch is never tried |
| `off` (the default) | nothing of calls comes here. The phone is listed by `luchctl call phones` as off, and luchd holds no connection to it |

## Setting it up

1. Pair the phone with this computer as a Luch receiver (the phone's receiver switched on; `luchctl pair <phone>`).
   `luchctl call phones` then lists it, with calls off.
2. `luchctl call setup` asks, as the phone's own setup does: "Take calls on this computer?" (yes: `voice`), else
   "Show a notification about calls here?" (yes: `notify`), else `off`. `luchctl call setup voice|notify|off` asks
   for one directly. Either way luchd connects to the phone and asks it (`calls_setup`); **the yes is the phone's
   person's**: asking for more than this computer has is a question on the phone ("Linux Laptop wants to take this
   phone's calls", a minute), with the permissions the setting needs. Asking for less is done at once. A no, a
   closed question or no answer is said in words, and the setting stays as it was.
3. With `voice`, `luchctl call setup` goes on to pair Bluetooth and check the voice (below). After
   `luchctl call setup voice` these are `luchctl call pair` and `luchctl call test`.

The setup can be started on the phone as well: the phone then says so to luchd (on a calls connection, or, when its
setting was `off` and there is none, with one line on luchd's ask port, taken only from the phone whose certificate
is pinned under the id it names), and luchd connects and takes the setting from the phone. luchd asks each paired
receiver once whether it is a phone (`Refresh` asks again) and keeps one quiet, encrypted connection to a phone in
`voice` or `notify`; to one that is `off` it connects only for a setup.

## Bluetooth, paired over Luch

In `voice`, "control only" (the buttons here, the voice on the phone) is never the end of it. When this computer is
not the phone's hands-free, luchd offers pairing: a notification "Calls from Pixel 8: the voice stays on the phone"
/ "Pair over Bluetooth?" with **Pair**, once per phone since luchd started and again after a call that was answered
that way; `voice_detail` and `hfp_detail` say the same with the command. **Pair**, `luchctl call pair` and
`PairBluetooth` do this, over the Luch connection the two already trust (`calls_bt`):

1. BlueZ's adapter must be powered (else `no_bluetooth`). luchd reads its address and name, makes it pairable for
   2 minutes and registers itself as BlueZ's default pairing agent for that window.
2. It tells the phone the adapter's address and name; the phone makes the bond to it and sends on the six digits
   its pairing shows.
3. When BlueZ asks luchd to confirm a passkey, luchd says yes when, and only when, it is the one the phone sent
   over Luch (it waits up to 10 s for the phone's line). Anything else is refused: another passkey (`mismatch`), a
   PIN, a pairing without a passkey to compare, another device.
4. The phone's device is marked trusted, its hands-free profile is connected, and luchd waits for the telephony
   service's gateway (`no_hfp` with the reason when none comes).
5. Whatever happened, the adapter's `Pairable` and its timeout are put back and the agent is unregistered. Both
   ends say `bonded`, `connected` or `failed` to each other, so the phone shows the same result.
6. The voice check runs.

A phone that is bonded already skips to step 4. The phone can ask luchd to begin (its own setup does).

What stays manual, and what to know:

- **The phone's own pairing dialog.** Android shows its Bluetooth pairing question, and an app cannot answer it:
  the phone's person presses Pair there. On the computer nothing is pressed.
- **For those 2 minutes luchd is the default agent**, in place of the desktop's (GNOME's, KDE's, `bluetoothctl`'s).
  A pairing with another device started by hand in that window is refused by luchd and has to be tried again
  afterwards.
- **BlueZ's policy.** Setting `Pairable`, registering an agent and trusting a device are allowed to the user of
  the active local session on the usual desktops (BlueZ's D-Bus policy, polkit where the distribution adds it).
  In an SSH session, or under a stricter policy, BlueZ refuses and the pairing ends with `no_permission` and the
  advice to pair in the desktop's Bluetooth settings instead; luchd never asks for root.
- **A telephony service must be there** (the next section): pairing gives the bond and the link, PipeWire or
  oFono make it a call's sound. Without one the result is `no_hfp`, in words.
- **The phone's Bluetooth name.** A bond that is there already is found by the name the phone tells (`bt_name`); a
  phone that may not read its name is paired anew.

## The voice check

`luchctl call test` (`TestVoice`; run by itself at the end of a pairing) finds out, without a call, whether a call
would be heard here. Each step passes, fails or is not checked, with the reason:

| Step | Passes when |
|---|---|
| `bluetooth` | BlueZ has the phone's device paired, trusted and connected |
| `telephony` | the telephony service (PipeWire's or oFono) has a gateway for the phone |
| `pipewire` | `pw-dump` shows the phone's Bluetooth card in its `audio-gateway` profile (its sound nodes are there only during a call) |
| `phone` | the phone, asked over Luch, says its hands-free link is up |
| `audio` | never run: a phone opens its sound link only in a call, and Luch starts none to try. Always "not checked" |

The voice counts as working when the first four pass. The result is a notification ("Calls on this computer: voice
works", or "…: voice does not work yet:" with the first failure's reason) and `hfp_check` in `Phones`. A pass means
the link and the services are in place; that sound really flows is first heard in a call.

## What the person does, at best

On the computer, with the phone paired as a Luch receiver:

- **Voice over Bluetooth.** `luchctl call setup`, **y**. On the phone: yes to "Linux Laptop wants to take this
  phone's calls" (and its permission questions the first time), then Pair in Android's Bluetooth dialog. Nothing
  else on the computer: the passkey is confirmed and the device trusted and connected by luchd, and the check
  reports. Needed beforehand, once: Bluetooth on, and PipeWire's hands-free role (or oFono), next section.
- **Notify only.** `luchctl call setup`, **n**, **y** (or `luchctl call setup notify`). On the phone: yes to the
  question. No Bluetooth at all.
- **Voice through Luch (experimental).** `luchctl call setup voice`, yes on the phone, `luchctl call voice on`.
  The phone needs Shizuku and a modem that hands the call's sound out; see below for what is missing.

## The voice

Luch carries the call's card and its buttons. Where the voice goes, `Calls` says for each call (`voice`):

| `voice` | The voice is | When |
|---|---|---|
| `hfp` | on this computer, over Bluetooth | this computer is the phone's Bluetooth hands-free and has the call there |
| `phone` | on the phone ("control only") | no such Bluetooth link; `voice_detail` says why |
| `luch` | on this computer, over Luch | experimental, below |

**Bluetooth hands-free (the baseline).** The phone is paired with the computer over Bluetooth too (above, or by
hand in the desktop's settings), with the computer as the hands-free unit (HFP, the HF role), which needs a
telephony service:

- PipeWire 1.4 or newer with the hands-free role switched on in WirePlumber (`bluez5.roles` including `hfp_hf`,
  e.g. in `~/.config/wireplumber/wireplumber.conf.d/`: `monitor.bluez.properties = { bluez5.roles = [ a2dp_sink
  a2dp_source hfp_hf hfp_ag ] }`); it then owns `org.pipewire.Telephony` on the session bus; or
- oFono (`org.ofono` on the system bus), whose `hfp` modems are the paired phones.

luchd then answers, dials and sends tones through that link, so that the phone sends the call's voice to the
computer as it would to a headset, and PipeWire plays it and gives it the microphone. It finds the phone's call there
by its state and number, or the phone by its Bluetooth name. When a telephony service runs but has no gateway for
the phone, luchd asks BlueZ once a minute at most to connect the hands-free profile of the paired Bluetooth device
of the phone's name (`Device1.ConnectProfile`); only a pairing asked for (above) changes the adapter, and luchd
never scans. With no link, the
command goes over Luch and the voice stays on the phone: `voice` is `phone` and `voice_detail` begins `control
only:` with the reason (no telephony service, no hands-free link, the link could not be connected).

**Over Luch (experimental, off by default).** With `VoiceOverLuch` on (`luchctl call voice on`, or
`LUCH_CALL_VOICE=luch` in luchd's environment) and a phone that lists `luch` (it needs shell-level access, Shizuku,
and a modem that allows it), a call answered over Luch has its voice carried over Luch: two sealed sound streams
(mono, a key each way), as the sound of a mirror is carried. luchd offers Opus (48 kHz, 20 ms frames); to a phone
that answers `codec` (an Android phone carries no Opus yet) it starts again with plain samples, `audio/pcm` S16LE
at 16 kHz in 20 ms frames, and plays what the phone's `ready` names: Opus at 48 kHz, or PCM at 16 kHz in 10 or
20 ms frames or at 48 kHz in 10 ms ones (a frame must fit one datagram; anything else is stopped and said).
GStreamer resamples between that and the sound server on both streams. In PipeWire (through its
PulseAudio server, as luchd's other sound) they are a record stream on the default microphone and a playback stream
on the default output, both `media.role=phone`:

```
default microphone ─▶ [echo-cancel] ─▶ "Luch call" record stream ─▶ Opus or PCM ─▶ up, sealed ─▶ phone
phone ─▶ down, sealed ─▶ Opus or PCM ─▶ "Luch call" playback stream ─▶ default output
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
- the sound was never heard: Opus (48 kHz) and plain samples (`audio/pcm`, the only thing an Android phone
  carries yet) both pass the tests' loopback, PCM byte for byte, but no resampler's quality, no level and no
  delay was judged by ear or measured;
- PCM at 16 kHz is telephone quality at 256 kbit/s each way, unsealed size; nothing compresses it;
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
| `luchctl call phones` | the phones, each one's setting (off, shown here, taken here), what it can do, the Bluetooth link, the last voice check |
| `luchctl call setup` | the setup, question by question; with `voice` then the pairing and the voice check |
| `luchctl call setup voice\|notify\|off` | asks the phone for that setting |
| `luchctl call pair` | pairs Bluetooth with the phone over Luch and connects hands-free, then checks the voice (up to 2 minutes) |
| `luchctl call test` | the voice check, step by step |
| `luchctl call answer [call]` | answers the ringing call (the only one, or by its id) |
| `luchctl call decline [call]` | declines it |
| `luchctl call hangup [call]` | ends a call; every call of the phone without an id |
| `luchctl call dial <number>` | dials; spaces, brackets and dashes in the number are fine |
| `luchctl call tones <digits> [call]` | DTMF in the active call |
| `luchctl call mute on\|off` | the phone's microphone in the call |
| `luchctl call voice [on\|off]` | the experimental voice over Luch: says or sets `VoiceOverLuch` |
| `luchctl call voice start [call]`, `voice stop` | starts or stops it for a call by hand |

Each takes `--phone <id or name>` where there is more than one phone.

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
| `Phones() → s` | the paired phones that tell of calls: `{id, name, connected, mode, can, pairing, hfp_check, voice, voice_over_luch, bt_name, hfp, hfp_service, hfp_detail}`. `mode`: `voice`, `notify` or `off` (a phone that is `off` is listed, not connected). `can`: what the phone does over Luch (`answer`, `decline`, `hangup`, `dial`, `tones`, `mute`); `pairing`: a Bluetooth pairing over Luch runs; `hfp_check`: the last voice check's report (as `TestVoice`) or null; `hfp`: this computer is its Bluetooth hands-free now (`hfp_service`: `pipewire`, `ofono` or empty) |
| `Refresh()` | asks every paired receiver again whether it is a phone, and a phone that is `off` how it stands |
| `Setup(s phone, s mode) → s` | asks the phone for the setting `mode` (`voice`, `notify`, `off`) for this computer and gives the setting as it is afterwards. Answers when the phone has: at once for less, after its person's answer for more, so allow 90 s (`gdbus call --timeout 90`). Fails with the reason when the phone's person says no, closes the question or does not answer |
| `PairBluetooth(s phone) → s` | in `voice`: pairs Bluetooth over Luch, connects hands-free and runs the voice check; allow 150 s. JSON `{ok, paired, was_bonded, reason, detail, check}`: `paired` false with `reason` (`no_bluetooth`, `no_permission`, `refused`, `mismatch`, `timeout`, `no_hfp`) and `detail` in words; else `check` is the voice check's report and `ok` its verdict |
| `TestVoice(s phone) → s` | in `voice`: the voice check. JSON `{ok, reason, steps: [{step, status, detail}]}`; `step`: `bluetooth`, `telephony`, `pipewire`, `phone`, `audio`; `status`: `pass`, `fail`, `skipped`; `ok` when the first four passed; `reason`: the first failure's words |
| `Answer(s phone, s call)` | answers a ringing call: over the hands-free link when the call is there, else over Luch. Refused for a phone in `notify` |
| `Decline(s phone, s call)` | declines a ringing call |
| `Hangup(s phone, s call)` | ends the call; every call of the phone when `call` is empty |
| `Dial(s phone, s number)` | dials: through the phone's hands-free gateway when there is one, else over Luch |
| `SendTones(s phone, s call, s tones)` | DTMF (`0`–`9`, `*`, `#`, `A`–`D`, at most 32): over Luch when the phone lists `tones`, else over the hands-free link, else an error saying the Bluetooth link is needed |
| `Mute(s phone, b on)` | mutes or opens the phone's microphone in its call |
| `Voice(s phone, s call, b on)` | experimental: starts or stops the voice of a call over Luch |
| `VoiceOverLuch` (`b`, read/write, default `false`) | experimental: a call answered over Luch has its voice carried over Luch, with a phone that can; kept in `~/.config/luch/call-voice` |
| `CallsChanged(s calls)` (signal) | the calls or a phone changed: `calls` is what `Calls` says now |
| `PhonesChanged(s phones)` (signal) | a phone came or went, or its setting, its pairing or its voice check changed: `phones` is what `Phones` says now |
