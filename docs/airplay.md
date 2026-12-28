# AirPlay: this computer's screen, sound and files on an AirPlay device

An AirPlay 2 speaker or TV, an Apple TV, a HomePod, a Mac with "AirPlay Receiver" on, an old AirPort Express: luchd
lists them with the other TVs (`kind` `airplay`) and

- shows this screen with its sound on an Apple TV or an AirPlay 2 TV (`Mirror(id, "fast"|"monitor"|"window"|...)`,
  `luchctl mirror <r>`, the GNOME menu): [The screen](#the-screen); on an older receiver that mirrors only with
  FairPlay (an Apple TV 3, a projector's AirPlay receiver, UxPlay) too: [FairPlay](#fairplay-the-old-way);
- plays a video, a song or a link there, the TV fetching it itself (`Cast`, `luchctl cast <r> film.mp4`):
  [Videos and photos by link](#videos-and-photos-by-link);
- plays this computer's sound on any of them, alone or several in step, with or without a Luch receiver
  (`Mirror(id, "audio")`, `MirrorGroup`): the rest of this page.

How the old receivers are reached, and what of FairPlay is left out: [FairPlay](#fairplay-the-old-way).

This page says how AirPlay works as the open implementations do it, what luchd implements and why, and what is left.

## The references

- **pyatv** (MIT), `pyatv/protocols/raop/`: `stream_client.py` (`StreamClient`, `ControlClient._sync_task`,
  `_retransmit_lost_packets`), `protocols/airplayv1.py` and `airplayv2.py` (`AirPlayV2._setup_base`,
  `setup_audio_stream`, `send_audio_packet`), `packets.py`, `timing.py`; `pyatv/support/rtsp.py` (`announce`,
  `auth_setup`, `get_digest_payload`); `pyatv/auth/` (`hap_srp.py` `SRPAuthHandler`, `hap_session.py` `HAPSession`,
  `hap_tlv8.py`); `pyatv/protocols/airplay/auth/hap_transient.py`, `hap.py`, `__init__.py` (`extract_credentials`).
- **OwnTone** (GPL-2.0-or-later), `src/outputs/airplay.c` (AirPlay 2: `features_map`, `airplay_status_flags`,
  `response_handler_info_start`, `payload_make_setup_session_ntp`, `payload_make_setup_stream`, `packet_encrypt`,
  `timing_svc_cb`, `airplay_volume_from_pct`, the start sequence in `airplay_seq_request`), `src/outputs/raop.c`
  (AirPlay 1), `src/outputs/rtp_common.c` (`sync_packet_ntp_make`), `src/pair_ap/pair_homekit.c` (SRP-6a with
  `H_nn_pad`, `calculate_M`; MIT).
- **shairport-sync** (MIT), a receiver: `rtp.c` (how a sync packet is read: the latency is `[16] - [4]`, plus 11025
  frames when the flags are 7), `rtsp.c` (its AirPlay 2 mode takes PTP streams only: "Shairport Sync can not handle
  NTP streams").
- RFC 5054 (SRP, its 3072-bit group and test vectors), RFC 8439 (ChaCha20-Poly1305), RFC 1321 (MD5), RFC 2617
  (digest).

- **tvpipe** (Apache-2.0), `docs/airplay-mirroring.md`: a clean-room specification of AirPlay screen mirroring by its
  HomeKit pairing, from captures of macOS and iOS and checks against an Apple TV 4K (tvOS 26), LG and Samsung TVs;
  and its test vectors (`crates/tvpipe/tests/vectors/airplay-mirror/`: the picture's key, the 128-byte headers, an
  avcC record, sealed frames and sound packets, the NTP sync, a resend answer, a verbatim ALAC frame).
- **pyatv** (MIT), pull requests #2846 and #2941: the play queue (`insertPlayQueueItem` on a remote-control stream,
  type 130) as macOS sends it, and #2948 (`unhandledURL`); `protocols/airplay/player.py` for AirPlay 1's `/play`.
- **dart_cast** (MIT), its AirPlay notes and `airplay` controller: the same play queue as a second, independent
  reading (the seek followed by `setRate`, the `/play` fallback).
- **doubletake** (LGPL-2.1): read for orientation only, nothing taken from it.

No code was copied from pyatv, OwnTone, shairport-sync, dart_cast or doubletake. luchd's Rust follows the protocol as
these describe and do it; two constants come from them: the fixed Curve25519 key of AirPort's `auth-setup` (OwnTone
`raop.c`, also in pyatv `rtsp.py`) and the RFC 5054 group. From tvpipe (Apache-2.0, which allows it with this
notice) luchd takes its spec's field layouts, key labels and latency figures, and its test vectors as they are
(`screen.rs` `vectors`, `alac_verbatim.hex`).

## Finding them

Every AirPlay device announces over mDNS; luchd follows both types through Avahi like `_googlecast._tcp`:

| | `_airplay._tcp` (AirPlay 2 era) | `_raop._tcp` (AirPlay 1, "Remote Audio Output Protocol") |
|---|---|---|
| Name | the instance name | `<MAC>@<name>` |
| Id | `deviceid=A2:8C:C9:00:40:60` | the MAC before `@` |
| Model | `model=` | `am=` |
| Features | `features=0x<lo>,0x<hi>` | `ft=` |
| Status | `flags=0x...` | `sf=0x...` |
| Encryption | | `et=0,1,3,4,5`: none, RSA, FairPlay, MFi-SAP, FairPlay SAPv2.5 |
| Password | `pw=true` | `pw=true` |

Some responders (a projector's receiver app, `xgimi-dnssd`) answer queries with multicast responses sent from a UDP
source port other than 5353. RFC 6762 §6 and §11 tell a full querier to drop those, and Avahi does: such a device is
never resolved, while macOS, which takes them, shows it. So luchd also runs a small querier of its own for these two
types only (`luchd/src/tv/mdns_own.rs`). It binds 5353 beside Avahi (SO_REUSEADDR and SO_REUSEPORT) on each IPv4 LAN
interface and joins 224.0.0.251 there. It asks for both PTRs at the start, on every `Find` and `Refresh`, and again when
a record reaches 80% or 90% of its TTL, plus every 5 minutes. It reads answers from any source port: the PTR leads to
the instance, then its SRV and TXT, then the A of the SRV target, from the answer and additional sections, compressed
names included. Records last for their TTL, and a TTL of 0 removes them. A packet that does not hold together is
dropped whole. What this querier finds becomes the same devices as Avahi's. Where Avahi has the same announcement,
Avahi's copy is used and the querier's copy is ignored. Where 5353 cannot be bound, luchd logs that once and uses
Avahi alone. Like any other program that shares 5353 this way, the querier may receive a unicast datagram meant for
Avahi; mDNS traffic is multicast almost always.

Both announcements of one device become one row, `airplay:<id>` (the 12 hex digits, lower case). Some AirPlay 1
receivers (an app on an Android TV or a projector, `model=AppleTV3,2`, `srcvers=220.68`) announce `_airplay._tcp`
without `deviceid`: that half is `airplay:at-<address>` until the `_raop._tcp` half at the same address names the
device, and joins it, whichever comes first. An announcement that makes no device is logged as `left out`. Feature bits that
matter here (OwnTone `features_map`, pyatv `AirPlayFlags`): 9 audio, 38 CoreUtils pairing and encryption, 40
buffered audio, 41 PTP, 43 system pairing, 48 transient pairing. Status flags (`/info` `statusFlags`, OwnTone
`airplay_status_flags`): 0x8 a PIN is needed, 0x80 a password, 0x200 a one-time pairing, 0x20000 busy.

## AirPlay 1 (RAOP)

RTSP on one TCP connection (port 5000 or 7000): `ANNOUNCE` with an SDP saying the format, `SETUP` with a
`Transport` header (`control_port`, `timing_port` here; the device answers `server_port`, `control_port`,
`timing_port` and a `Session`), `RECORD`, `SET_PARAMETER volume: -15.000000`, `TEARDOWN`. The sound is RTP over UDP
to the device's server port: 352 frames a packet, payload type 0x60. Three side channels: the device asks the
sender's time on the timing port (NTP-style, 0xd2/0xd3); the sender says once a second which RTP time plays at
which NTP time (sync, 0xd4); the device asks for lost packets again (0xd5, answered 0xd6 with the packet inside).

The payload was encrypted with AES-128-CBC under a key the sender wraps with Apple's RSA public key (`et=1`), and
the format was ALAC. Nearly every device also takes it plain (`et=0`): pyatv sends nothing else (its
`SUPPORTED_ENCRYPTIONS` is "unencrypted" and "MFi-SAP"), and PCM in an `L16/44100/2` SDP. An AirPort Express wants
`auth-setup` first, which takes the "no encryption" flag and a fixed Curve25519 key (OwnTone, pyatv: the answer is
not used). A device with a password answers `ANNOUNCE` with 401 and an HTTP digest challenge (pyatv
`get_digest_payload`: MD5 of user, realm, password, nonce, method and URI).

## AirPlay 2

The same RTSP, with more around it (OwnTone `airplay.c`, pyatv `airplayv2.py`):

1. `GET /info`: a binary property list with `statusFlags` and the formats it takes.
2. **Pairing**, the HomeKit way (TLV8 bodies on `/pair-setup` and `/pair-verify`, header `X-Apple-HKP`):
   - *transient* (flag 0x10 in M1, the fixed code 3939, M1-M4 only): nothing kept, the SRP key is the session's
     secret. What an iPhone does with a speaker that lets anyone on the network play.
   - with a *code*: `POST /pair-pin-start` makes the device show a code (4 digits on an Apple TV and on LG, Samsung,
     Sony, Vizio and Roku TVs; nothing says how many: 4 to 8 are taken, GlitchTip 196), and once the code is typed
     M1-M6 with it on the same connection (pyatv's `start_pairing` and `finish_pairing`). Never M1 right after
     `/pair-pin-start`: an LG counts each code it shows as a try and answers that M1 with HomeKit's backoff (error 3
     and a retry delay doubling with each try: 1, 2, 4, 8 s..., until a pairing succeeds; LG field report, 0.7.3).
     A backoff met with the code typed: up to 15 s waited out and M1 again on the same connection (no new code);
     up to 2 min the code is kept and asked for again with `wait_s`; longer, the lockout. The code after M1-M6:
     both sides swap long-term Ed25519 keys, signed, inside ChaCha20-Poly1305 with keys from HKDF-SHA512 of the SRP
     key. Each later session runs *pair-verify*: an X25519 exchange signed with those keys.
   - Each failure names its step, in the words front-ends show and in luchd's log (`AirPlay pairing: ... (M6)`):
     `pin-start`, `M2` (backoff, busy, unavailable), `M4` (a wrong code, the TV's proof), `M6` (its identity),
     `V2`/`V4` (pair-verify). M6's signature that does not match the TV's key is only a warning, the pairing kept:
     LG's AirPlay SDK ("AirPlay;2.3.1-f.1", statusFlags 0x244) sent one, and pyatv does not check M6. M6 is sealed
     with the SRP key the code just proved; pair-verify's signature (V2) stays strict, as in pyatv.
   - with a *password* (statusFlags 0x80; a Mac with "Require password"): the same M1-M6, the password as the code.
   - SRP-6a: RFC 5054's 3072-bit group, g = 5, SHA-512, user "Pair-Setup", `k = H(N | PAD(g))`,
     `u = H(PAD(A) | PAD(B))`, A, B and S unpadded in `M1 = H(H(N) xor H(g) | H(I) | s | A | B | K)` and
     `K = H(S)` (OwnTone `pair_homekit.c`: csrp with `H_nn_pad` for k and u).
3. From then on the RTSP connection is **sealed** both ways: blocks of at most 1024 bytes, the 2-byte length as the
   AAD, a counter as the nonce, keys "Control-Write/Read-Encryption-Key" from "Control-Salt" (pyatv `HAPSession`).
4. `SETUP` of the session (a property list): our `deviceID`, `sessionUUID`, `timingProtocol` (`NTP` with our
   `timingPort`, or `PTP` with a PTP clock), names. The answer has an `eventPort`: a second sealed connection
   ("Events-Salt") on which the device sends commands (answered 200).
5. `RECORD`, then `SETUP` of a stream: `type` 96 ("realtime": RTP as RAOP, NTP or PTP time, a short buffer) or 103
   ("buffered": AAC over TCP, PTP time, seconds of buffer: what iOS uses for music to HomePods), `ct` (1 PCM, 2 ALAC,
   4 AAC, 8 AAC-ELD), `audioFormat` (a bit: 0x800 PCM 44100/16/2, 0x40000 ALAC 44100/16/2), `spf` 352, `sr`,
   `latencyMin`/`latencyMax` in frames (11025/88200), our `controlPort`, and `shk`: the stream's key. The answer has
   the device's `dataPort` and `controlPort`.
6. Each RTP payload is sealed with ChaCha20-Poly1305 under `shk`, bytes 4..12 of the RTP header (time and SSRC) as
   the AAD, the tag after the payload, then the nonce's last 8 bytes (OwnTone `packet_encrypt`; it uses the
   sequence number, so a packet sent again is the same bytes).
7. `POST /feedback` every 2 s keeps the session (pyatv `FEEDBACK_INTERVAL`); `SET_PARAMETER` sets the volume;
   `TEARDOWN` ends it.

**Timing.** With NTP the sender is the clock: the device asks it on the timing port. PTP needs a PTP clock that
answers on UDP 319 and 320, ports only root (or `CAP_NET_BIND_SERVICE`) may open; OwnTone runs its own
(`ptpd.c`), shairport-sync has `nqptp`. pyatv streams with NTP only and plays to HomePods and Apple TVs that way.

**Latency.** The sync packet says when each sample plays; the device keeps that, after its own output's delay
(AirPlay 2 devices compensate their own latency: that is what lets a room of them play in step). `latencyMin`
11025 frames (250 ms) is the shortest realtime buffer senders ask for; iTunes used 2 s, buffered streams use more.

## Which device wants what

| Device | Announces | Pairing | Notes |
|---|---|---|---|
| HomePod, AirPort Express 2 (fw 7.8), AirPlay 2 TVs and speakers (Samsung, LG, Sony, Sonos...) | both; features 38/48 | transient; a password if one is set | NTP realtime per pyatv; OwnTone prefers PTP where announced (bit 41) |
| Apple TV (tvOS) | both; flags 0x200 or 0x8 | a code after `/pair-pin-start`, unless "Allow access: everyone" | the code is 4 digits on the TV |
| Mac, "AirPlay Receiver" (macOS 12+) | both; flags 0x204 | "Allow AirPlay for": *Current User*: only devices of the same Apple account, anything else gets 403 on `/pair-setup` (its log: "Unverified RTSP request denied"); *Anyone on the Same Network* / *Everyone*: transient; "Require password": the password | |
| AirPort Express 1, older AV receivers, shairport-sync classic | `_raop._tcp` only | none, or an RAOP password | `et=0,1`; an AirPort wants `auth-setup` |
| A receiver app on an Android TV or a projector (AirPlay 1, `AppleTV3,2`) | both, `_airplay._tcp` without `deviceid`; no HomeKit bits | the raw one (feature 27), none without it | `et=0,3,5`: screen and sound the old way, keyed by FairPlay, on its `_raop._tcp` port ([FairPlay](#fairplay-the-old-way)); photos and slides mirrored as stills; videos and links by AirPlay 1's `POST /play` on its `_airplay._tcp` port (7000), unpaired, where the TV has no Google Cast or DLNA way ([Videos and photos by link](#videos-and-photos-by-link)). XGIMI's (AirTunes/220.68, MoGo 4, Horizon 20 Pro on Android 14) takes no plain RAOP although it lists `et=0`: an AirPlay 1 SETUP gets 200 with no `Transport`, a plist SETUP without FairPlay's `ekey`/`eiv` gets "RAOP not initialized" (its log, 2026-12-04) |
| shairport-sync in AirPlay 2 mode | both | transient | takes PTP streams only: not reachable with NTP |

## What luchd does, and why

- **AirPlay 2 realtime** (type 96, PCM 44100/16/2, `ct` 1, NTP timing) where the features say it pairs the HomeKit
  way (bits 38, 43 or 48 with 9); **RAOP** (plain L16 PCM) where they do not, or only `_raop._tcp` is there. One
  path covers the devices of the table but shairport-sync's AirPlay 2 mode, with no root and no codec: PCM is 1.4
  Mbit/s, nothing on a home network.
- Pairing: a kept pairing first (pair-verify); its code at once where its flags say PIN (0x8), or "pair once"
  (0x200) on another maker's TV (an LG's 0x244: such a TV checks a transient try against its code and counts it as
  a wrong one); else transient; a device that asks for a code or a password is told
  to the person as pairing (`PairChanged`, `Pair`), and the pairing made then is kept in
  `~/.config/luch/airplay.json` (0600) like the Luch receivers' pins. A pairing the device no longer takes is
  forgotten and the device asked as a stranger once more. A Mac that refuses is told in words, with the setting.
- **The old way** (FairPlay) where a device has no HomeKit pairing but announces FairPlay SAP (feature 14) with its
  screen: [FairPlay](#fairplay-the-old-way). Its sound goes that way too, also without the screen.
- Not done: RSA-wrapped AES (`et=1` only: nothing current), FairPlay for AirPlay 1's RAOP (`ANNOUNCE` with
  `fpaeskey`), ALAC beyond verbatim frames (PCM is taken by all the others), buffered streams (type 103) and PTP (a PTP clock on privileged ports, and seconds of latency), now
  playing and artwork.
- The sound: the default output's monitor, as for the audio-only show to a Luch receiver, this computer silent
  meanwhile when `LocalAudio` is off. Each frame plays `LUCH_AIRPLAY_DELAY_MS` (500 ms) after it was heard here.
- The volume: `SetVolume` (and the volume keys while it plays, as for a receiver) as AirPlay's dB: 0-100 to -30..0,
  silence -144 (OwnTone `airplay_volume_from_pct`). luchd does not set one at the start: the device keeps its own.

## Code and tests

`luchd/src/airplay/`: `plist.rs` (binary property lists), `tlv.rs`, `srp.rs`, `hap.rs` (pairings and the sealed
channel, the old raw pairing), `fairplay.rs` (FairPlay SAP, the sender's side, and the old way's AES), `md5.rs` (the digest), `rtsp.rs`, `rtp.rs` (packets, the clock, when each frame was heard), `session.rs`
(the session, both protocols), `capture.rs` (GStreamer), `group.rs` (a speaker of an in-step group), `mod.rs`
(announcements, what is kept), `fake.rs` (a fake receiver) and `tests.rs`.

- Vectors: RFC 5054's SRP values (k, x, A, B, u, the premaster secret), RFC 8439's ChaCha20-Poly1305, HKDF-SHA512
  and a digest worked out with Python's hmac/hashlib, RFC 1321's MD5 suite, a property list Python's plistlib
  wrote, the packet layouts of pyatv's `packets.py`, a Mac's real TXT records.
- The fake receiver is strict where real ones are: it pairs each way (transient, a code after `/pair-pin-start`, a
  password, a 403 refusal), opens sealed RTSP only after pairing, checks the stream `SETUP` keys, opens each packet
  with `shk` and the header as AAD, asks the sender's clock, takes syncs, drops one packet and asks for it again,
  sends an event and checks its answer, and speaks RAOP with a digest password. `tests.rs` plays a -30 dBFS tone
  through it and compares what came out sample for sample.

## In-step groups

A group (PROTOCOL.md 4k, `mirror.rs` `Group`, `in_step.rs`) plays each sound frame at `pts + D` on the pipeline's
clock, every member at the same moment, D rising when a member needs more. An AirPlay device plays each frame at the
NTP time the sync packets name, on our clock (`rtp::Clock`, the monotonic one): it is told the same moment.
`airplay/group.rs` does it:

- **The sound**: a branch off the group's tee (`at`, before `opusenc`), `queue ! audioconvert ! audioresample !
  S16BE,44100,2 ! appsink`, added when the first AirPlay member comes. Each buffer's pts becomes a moment on the
  monotonic clock from the pipeline's running time read at the same instant (`group::instant_of`): the pipeline's
  clock is not the monotonic one (pulsesrc gives its own), so it is not base time plus pts. Every AirPlay member
  gets each chunk with that moment (`Chunk::at`) and its delay (`Chunk::delay`): D plus its offset (`SetOffset`;
  an AirPlay device has no output route to report, so one entry, route `unknown`). The session times its frames from
  the newest such moment (`Heard::exact`), not from arrivals.
- **Its need**: `NEED_MS`, 300 ms (`latencyMin` 250 ms and a margin), given to the group's policy like a receiver's
  `need_ms` from the moment it is added: a `watch` group with one plays at 310 ms instead of 150. In `interactive` the
  picture waits for it beyond the tolerance, as for any slow speaker. (The policy has no ceiling of its own: the 500
  ms one is for this computer's own output, `in_step::MAX_NEED_MS`.)
- **A change of D or of its offset**: the delay comes with the chunks, so it changes at a known frame. Once packets
  went, the session sends `FLUSH` with `RTP-Info: seq=<next>;rtptime=<next>` (the device drops what it holds), a
  marked sync naming the next frame at once, and the next packet marked. A device joining waits for the group's next
  D before it gets anything, and that D counts its need already: no jump at its start.
- **D-Bus**: `MirrorGroup` takes `airplay:` ids (role `audio`, `both` taken as that; the first Luch receiver leads; a
  AirPlay devices alone make a group of sound, this computer leading it), `AddToGroup` and `RemoveFromGroup` too; `SetOffset` of any group member
  goes through the group (`Ctl::Offset`); `Stats`' `group` part lists AirPlay members with `need_ms`, `offset_ms`
  and their session's `airplay` numbers. `StopMirror` on one ends the whole group, as for any member.
- **Tests**: `tests.rs` checks that every sync names its frame's moment plus the delay within 1 ms across a FLUSH;
  `mirror.rs` plays a test signal through a group's tee to a socket standing for a Luch receiver and to the fake
  device, and finds each 10 ms step at the same moment on both (pts + D from the receiver's packets; the sync's NTP
  time, the fake's clock exchange and the pipeline's running time for the device) within 1 ms, as D rises when it
  joins, as D rises again for a receiver's need, with an offset of its own, and the receiver plays on after the
  device leaves.

What is left:

- **Measuring** on real devices: the latency lab's flashing box with sound, the phone's microphone next to the
  AirPlay speaker and a Luch receiver; expect the AirPlay device within a few ms once its offset is set, as
  `LocalInStep` was. Its own output latency (an AirPlay 2 device compensates its own; an AirPlay 1 one may not), the
  Opus encoder's look-ahead on the receivers' side (2.5 ms in `restricted-lowdelay`) and what a real device does with
  a `FLUSH` mid-stream are what the tests cannot show.
- A group of AirPlay devices only is built: this computer leads it (main.rs `start_airplay_group`), a stand-in for
  the receiver that `mirror::run` is built around answers its `start` and lets its media go, and the devices play
  the group's sound at its moments as beside a Luch receiver; with `LocalInStep` on this computer plays it in step
  too. The group ends with its last device. `MirrorGroup` takes it with source `audio` (a picture needs a Luch
  receiver).

## The screen

Screen mirroring as tvpipe's spec describes it for devices that pair the HomeKit way (`airplay/screen.rs`):

1. **The link** of any AirPlay 2 session (`session.rs` `link`): `GET /info`, a kept pairing or a transient one (a
   code or a password as for the sound), the RTSP connection sealed.
2. **The session**, control first: `SETUP` with `isScreenMirroringSession`, `timingProtocol` NTP and our timing port,
   `sessionUUID`, `deviceID`/`macAddress` (this computer's MAC-like id), `sourceVersion` 980.71.1; the events
   connection (`Events-Salt` keys, the device's `forceKeyFrame` arrives there); `GET /info` again for the screen
   (`displays`); `RECORD` (or after the streams when it answers 455). A device that refuses this order (400, 405, 406,
   415, 455, 501) gets the session's keys with the sound's `SETUP`.
3. **The sound's `SETUP`** (type 96, `usingScreen`): verbatim ALAC (`ct` 2, `audioFormat` 0x40000; 16-bit PCM, `ct` 1,
   for a device without ALAC; one that takes AAC only shows the picture without sound), 352 frames, our ChaCha20 key
   in `shk`, `latencyMax` the lead in samples (`latencyMin` the same for LG, else 0), the `streamConnections` layout
   with feature 59, `controlPort` without; the other layout once when refused.
4. **The picture's `SETUP`** (type 110, `latencyMs`, `timestampInfo`, `shk`/`shiv` the first 16 bytes of the control
   keys as placeholders): a TCP port, connected with `TCP_NODELAY` and a small send buffer.
5. **The picture**: each access unit behind a 128-byte header (its length, `0x10` for an IDR, its time in 32.32 NTP
   seconds less the 1900 era); a codec packet (an `avcC` record and Apple's 4-byte trailer, the size as floats) before
   the first frame and whenever the SPS/PPS change; frames in AVCC form without SPS/PPS/AUD, sealed with
   ChaCha20-Poly1305 under HKDF-SHA512(pairing secret, `DataStream-Salt<id>`, `DataStream-Output-Encryption-Key`), the
   nonce a frame counter, the header as AAD. A heartbeat each second after the first frame, `POST /feedback` every
   2 s. A frame the network cannot take yet is dropped and a keyframe asked for.
6. **The sound**: this computer's output (as for "sound only"), from the first picture on, as RTP (PT 0x60, SSRC 0)
   sealed with our key and a packet counter as nonce; an NTP sync each second (flags 4, the lead in its RTP times);
   the last 512 packets kept for resend requests.
7. **Timing** is NTP: the device asks our clock; each picture is stamped with the moment it was captured (the encoder
   says how long it took, the `host` field of luchd's media header) plus the profile's lead.
   The clock is answered during the setup too (`session.rs` `AnswerTiming`, for the sound alone as well): an LG TV
   asks it there and answers no `SETUP` until it has it.
8. **The end**: `TEARDOWN` with an empty dictionary (an LG restarts its AirPlay service on one without a body); an
   Apple TV that closes the connection instead has ended it too. Why it ended (`screen.rs` `End`) is said as a
   receiver's `stop` says it: `reason` `sender` (we stopped it), `receiver` (the events connection closed: the TV's
   remote, or another sender took it over; `detail` names the device's last event when it sent one), `gone` (the
   connection failed) or `error` (the device stopped taking the picture, or refused the session); `gone` and `error`
   are told as `MirrorFailed`, and `Report`'s last numbers carry `ended` `{reason, detail}`.

**Latency profiles** (`LUCH_AIRPLAY_LATENCY`: `low`, `normal`, `wireless` or a number of ms; else automatic): the
leads Apple's senders use, picture/sound: `low` 40/50 ms, `normal` 75/85 ms (a wired link), `wireless` 100/170 ms
(the interface is Wi-Fi; "normal" sound glitched once a second over Wi-Fi in tvpipe's measurements), an LG TV with
sound 300/300 ms. `Stats` says which (`receiver.latency`, `video_lead_ms`, `audio_lead_ms`).

**The picture's size** is the device's screen (`widthPixels`×`heightPixels` of `/info` `displays`; the larger of it
and the decoder's maximum when that is no more than 1080p; 1920×1080 or 1280×720 by feature 28 without `displays`),
or the size asked (`MirrorSized`) scaled into it. HEVC (feature 42) only with `LUCH_AIRPLAY_HEVC=1`: its codec packet
(an `hvc1` sample entry with `hvcC`, ISO/IEC 14496-15) is built by the standard and tested here but not yet checked
on a TV.

**The volume** at the start follows the reference sender's policy (tvpipe §8.9): an Apple TV keeps its own unless it
says nothing (-20 dB) or is at the bottom (-27 dB); a TV of another maker that says its volume keeps it.

**Starting at the first picture**: for `monitor`, `window` and `virtual` the person may spend a while in the
screen-sharing dialog, and a device given a session and no picture gives up. So luchd pairs when asked (a code or a
password to type is said at once) but sets the session up only when the first picture exists (`screen::serve`): the
link made then is used while it is under 15 s old, else a new one is made; a stop before any picture ends it with
nothing sent. The size told is the one the device's announced `/info` gives, which the encoder is set up for.
`fast` has its picture at once and starts the session at once.

**In luchd** (`main.rs` `start_airplay_screen`): the same capture and VA-API encoder as for a Luch receiver
(`fast`, `monitor`, `window`, `virtual`), H.264, `mirror::run` with its media handed over as to a web receiver; a
stand-in receiver answers `start`, gives each encoded frame to `Screen::run`, and turns the device's keyframe
requests, its numbers and its end into a receiver's `keyframe`, `stats` and `stop`. `Stats`: `receiver.way`
`airplay-mirror`, `pairing`, `codec`, `res`, `canvas`, `latency`, `fps`, `mbps`, `frames`, `idrs`, `dropped`,
`keyframes_asked`, `feedback`, `timing_asks`, `sound`, `sound_packets`, `resent`, `volume`. `SetVolume` and
`StopMirror` as for any show. A second sender taking the device over ends ours (its connection closes).

## Videos and photos by link

`Cast` to an AirPlay row (`airplay/play.rs`) gives the TV a link to `cast::Server`, which it fetches itself, as a
Chromecast or a DLNA TV does:

- **The play queue** (feature 49: Apple TVs on tvOS 26 and later, LG, Samsung and other TVs with Apple's receiver
  SDK): the link and a session `SETUP` (NTP, events, `RECORD`, `/feedback`), a remote-control stream (`SETUP` type
  130, `controlType` 1, channel `<device id>-RCS-2`), then `POST /command` with `X-Apple-StreamID`, each command a
  property list in `params.data`: `insertPlayQueueItem` (`mediaType` `file`, or `streaming` for HLS, `Start-Position`
  as a CMTime), `setProperty actionAtItemEnd` 1, `setRate`, `seek` (then `setRate` again, or the TV stays loading),
  `stop`, `playbackInfo`. The TV's `playbackState`, `itemPlayedToEnd` and its answers to `playbackInfo` come on the
  events connection and become `media_state` (`MediaStateChanged`): `loading`, `playing`, `paused`, `ended`,
  `stopped` (`sender`, `receiver`). A TV that asks us to fetch a link for it (`unhandledURL`) gets its bytes.
- **`/play`** (feature 0 without 49, older Apple TVs, and the fallback where the queue is refused): `POST /play`,
  `/rate`, `/scrub`, `/stop` and `GET /playback-info` once a second, on the same connection as HTTP/1.1.
- **A device of the old way** (keyed by FairPlay: XGIMI's projectors, `AppleTV3,2`): the same `/play` (a binary
  plist: `Content-Location`, `Start-Position-Seconds`, `uuid`, `rate`) on its `_airplay._tcp` port (AirPlay 1's web
  server, 7000; its RTSP is on the `_raop._tcp` port), with no pairing and no FairPlay (`session::web_link`), where
  that announcement has video (bit 0). XGIMI's `/playback-info` says only `readyToPlay` 0, as an XML plist, whatever
  plays, so the state and position told are those asked (`play`, `pause`, `seek`, `rate`), and its end is not seen:
  the row plays until it is stopped. Shown on a MoGo 4 by luch-win (2026-12-06). As it tells nothing back it is the
  last way for media: the TV's Google Cast, then DLNA, play them where it has those (`tv::Entry::media_last`); named
  by hand (`"transport":"airplay"`) it plays them still.
- `media_cmd`: `play`, `pause`, `toggle`, `seek`, `skip`, `rate`, `state`, and `sub`/`audio` for an HLS stream.
- **Subtitles and sound tracks**: AirPlay tells a sender no tracks (`playbackInfo` has none), and the play queue
  picks one only by naming a rendition of an HLS master playlist (`setProperty selectedMediaArray` on the item, each
  entry `MediaSelectionOptionsMediaType` `sbtl` or `soun`, its name, language and place among its kind; as
  dart_cast does). So for an HLS link luchd reads the master playlist itself and tells its `#EXT-X-MEDIA`
  renditions as `media_state` `tracks` (`audio`/`sub`, ids `a0`, `s1`, ... in the playlist's order, `label` its
  `NAME`, `lang` its `LANGUAGE`); `{"do":"sub","id":"s0"}` (or `null`: off) and `{"do":"audio","id":"a1"}` send the
  array with both choices, `sel` says them. A file (MP4, MKV) has no `tracks` at all, and `sub`/`audio` answer that
  this TV lets a sender choose them only in an HLS stream: its own player's menu (the remote) chooses there.
  Subtitles chosen this way were seen working on TVs by dart_cast's authors; the sound's `soun` is the same form and
  not yet seen on a device.
- **Why it stopped**: `stopped`'s `reason` is `receiver` with a `detail` in words when the TV stopped it (its
  `playbackState` `stopped` with the reason it gives, `itemFailedToPlayToEnd` with its error's words, the events
  connection closing), `gone` when the TV went away, `ended`, `sender` or `replaced` as for any TV.
- **Photos**: `PUT /photo` with the JPEG where the device has feature 1 and takes it. Any other photo (a device
  without `/photo`, or a PNG, HEIC, WebP) is **mirrored as a still** (`airplay/still.rs`): the original is read by
  luchd, turned upright by its EXIF orientation (`videoflip`), fitted into the device's screen with bars
  (`videoscale add-borders`, at most 1920×1080), and sent as one H.264 IDR picture (Main profile, constant QP 20),
  encoded once per photo from memory by the first of these that works here (said once in the log as `stills: …`):
  `h264_vaapi` on the GPU (the picture uploaded to a VA surface), `libx264`, `libopenh264` (Constrained Baseline),
  and only where none opens, one made by luchd of `I_PCM` macroblocks (the samples as they are; `LUCH_STILLS` asks
  for one of these, or `pcm`). A 1080p slide (white, large text) is 14 KB from `h264_vaapi` (Intel Arrow Lake),
  16 KB from `libx264`, 21 KB from `libopenh264`, and 3.15 MB as `I_PCM`. That last one is too large for Android
  receivers: XGIMI's `APS-VideoPlayer` sizes its decoder's input buffer for a frame's raw samples (w×h×1.5, 3.11 MB at
  1080p), and an `I_PCM` picture, the samples plus each macroblock's header, never fits
  (`doDecode: java.nio.BufferOverflowException`, a black screen; at 1600×900 too, 2026-12-04). The picture goes
  again when the device asks for a keyframe and every 10 s, heartbeats between, as two IDRs taking turns whose
  `idr_pic_id`s differ (the encoder's, and the same picture with the id rewritten in the slice header). `media_state` carries `photos` and
  `photo_index`; `media_cmd` `{"do":"photo_index","index":n}`, `next` and `prev` turn to another photo of the
  `Cast`. Needs GStreamer's base and good plugins (`decodebin`, `videoflip`, `videoscale`).

## FairPlay: the old way

Devices that pair only the old way (no HomeKit bits 38/43/46/48) want the stream's AES key wrapped by FairPlay SAP:
an Apple TV 3, UxPlay, AirServer and similar receiver apps, the AirPlay receiver of XGIMI's projectors, likely Roku.
luchd does it as Apple's senders do, with FairPlay SAP's sender side ported from doubletake
(github.com/omarroth/doubletake, `internal/airplay/fairplay*.go`, LGPL-3.0-or-later, Omar Roth), which rests on the
reverse engineering behind UxPlay and the projects before it. `fairplay.rs` says so at its top; its tests are
doubletake's vectors, byte for byte (the SAP hash, the messages, the key wrapping, the tables' checksum), and its
receiver's side (doubletake's `receiver_fairplay.go`, test-only) checks a session end to end.

Where: a device without the HomeKit bits that announces screen mirroring (7) and FairPlay SAP (14), in
`_airplay._tcp` or `_raop._tcp`'s `ft`; where `_raop._tcp` is there, its `et` has 3 and it asks for no password
(a password the old way is not done: such a device keeps plain RAOP for its sound). `luchctl list` shows it with
`mirror`, `photo` (mirrored as stills, as are slides), `audio`, `volume`, and `media` once its `_airplay._tcp`
announcement says it plays video (AirPlay 1's `/play` on that port, unpaired: [Videos and photos by
link](#videos-and-photos-by-link)). Apple TVs, Macs, LG, Samsung and the rest with HomeKit pairing go on as before.

The session (session.rs `legacy_link`, screen.rs), in order:

1. `GET /info` on the `_raop._tcp` port. XGIMI's projectors announce `_airplay._tcp` on 7000 and `_raop._tcp` on
   7001: 7000 is AirPlay 1's web server (a bare 200 with no `CSeq` to anything; `/server-info` and `/photo` answer
   200, but a photo `PUT` there did not show; `POST /play` there plays a video or a link), the RTSP is on 7001.
   luchd goes to the `_raop._tcp` port and says so in words when it got a web server's answer. An Apple TV 3 has one
   port for both.
2. With feature 27, the raw pairing: `POST /pair-setup` with a fresh Ed25519 key (32 bytes back), `POST /pair-verify`
   twice (`X-Apple-PD: 1`): X25519, the signatures under AES-128-CTR keyed by SHA-512 of the secret. The RTSP stays
   plain; the secret only keys the stream.
3. `POST /fp-setup` twice (`X-Apple-ET: 32`): m1 16 bytes, m2 142; m3 164 bytes, m4 32 (checked against m3).
4. `SETUP` of the session: a random 16-byte key wrapped into `ekey` (72 bytes), `eiv`, `et` 32 at its root,
   `timingProtocol` NTP; the answer has `eventPort` (events plain) and `timingPort` (luchd asks its clock). The key
   the device decrypts with is SHA-512(key || X25519 secret), first 16 bytes, after the raw pairing; the key itself
   without one.
5. `RECORD`, then the streams' `SETUP`s as for AirPlay 2, but no `shk` (the session's key keys them) and `eiv` as the
   picture's `shiv`:
   - sound: type 96, `ct` 2, `audioFormat` 0x40000 (ALAC 352/44100), verbatim ALAC frames; each packet's whole
     16-byte blocks under AES-128-CBC from `eiv` afresh, the rest plain; syncs (0x80 0xd4) on the control port, the
     device's timing requests answered;
   - picture: type 110, H.264 over TCP, the frames under one AES-128-CTR keystream that goes on from frame to frame,
     key and IV SHA-512("AirPlayStreamKey" / "AirPlayStreamIV" + `streamConnectionID` in decimal || key), first 16
     bytes; the header's length is the plain one.

Sound alone (`luchctl mirror <r> audio`) is the same without the picture: the session's `SETUP`, `RECORD`, the
sound's `SETUP`. On XGIMI's MoGo 4 (AirTunes/220.68, `AppleTV3,2`) this sequence, by hand, gave picture and sound,
the sound about 285 ms behind (2026-12-04).

The fake receiver (`fake.rs`, `Config::old_way`) does the receiver's side: the raw pairing with its checks,
`/fp-setup` with its own SAP, `ekey` opened (its HMAC checked) and hashed as UxPlay does, the sound opened with
AES-CBC and the picture with AES-CTR. `tests.rs` mirrors to it with and without the raw pairing and compares what it
opened with what was sent.

Not done: FairPlay for AirPlay 1's `ANNOUNCE` (`et=3` with `fpaeskey`), a password or PIN the old way, links and
photos the old way (AirPlay 1's `/play` and `/photo` on the web server port), the DRM side of FairPlay (protected
media keys).

- **Mirror without FairPlay**: Apple TVs on tvOS 26 (feature 14 set, yet they mirror with no `/fp-setup` after a
  HomeKit pairing), LG, Samsung, Sony, Vizio TVs with Apple's receiver SDK (feature 14 clear, `/fp-setup` answers
  404), a Mac with "AirPlay Receiver" set to "Everyone on the same network".
- **Who may play**: a device whose "Allow access" is "Only people sharing this home" (`acl` 1) answers 403; luchd
  says to set it to "Everyone" or "Anyone on the same network" (Home app on iPhone: Home Settings, Speakers & TV;
  on the TV: its AirPlay settings).

## Firewall

The device sends UDP to this computer: its timing requests (an LG TV answers no `SETUP` until they are answered) and,
for the sound, what it wants sent again. Luch listens for them on ports 47820-47839 (another port only when all of
those are taken), so one rule is enough: `sudo ufw allow 47820:47839/udp`, or `sudo firewall-cmd --permanent
--add-port=47820-47839/udp`. When a `SETUP` is not answered and no timing request arrived, the failure names the
firewall.

## Real-device test

`luchctl list` shows AirPlay devices as `airplay`; `luchctl mirror <r> audio` plays; `luchctl volume <r> 20`,
`luchctl stats <r>` (`airplay`: way, pairing, delay, margin, packets, resent, the device's timing requests),
`luchctl stop <r>`. In a group: `luchctl group watch <receiver> <device>=audio --source audio`, `luchctl group add
<device>`, `luchctl offset <device> <ms>`, `luchctl stats <receiver>` (the group's `members`, the device's `airplay`
with `delay_ms`, `margin_ms`, `flushes`), `luchctl group remove <device>`. On a Mac, watch its side with
`log show --last 2m --predicate 'process == "AirPlayXPCHelper" OR process CONTAINS "AirPlay"'` and the
`com.apple.airplay` lines of ControlCenter (`log show --last 2m --predicate 'process == "ControlCenter"'`).

Screen and links (nothing of this is checked on a device yet), the TV's volume at 5% or less:

1. **A Mac as the receiver** (System Settings, General, AirDrop & Handoff, "AirPlay Receiver" on, "Allow AirPlay
   for": "Anyone on the Same Network"): `luchctl list` shows it as `airplay` with `mirror`; `luchctl mirror <mac>`
   shows this screen there; `luchctl stats <mac>`: `airplay-mirror`, `normal` on a wire, `wireless` on Wi-Fi, the fps
   and Mbit/s, `feedback` rising, `dropped` 0. Move a window: smooth; play a video: sound in step. `luchctl stop`.
   Then "Current User": the refusal in words; "Require password": `luchctl pair <mac> <password>`.
2. **An Apple TV** (tvOS 26): the code on the TV the first time (`luchctl pair`), then mirroring as above;
   `LUCH_AIRPLAY_LATENCY=low` and `wireless` against `normal`; `luchctl cast <atv> film.mp4`: playing within 2 s,
   `media pause`, `seek 1:30`, `rate 1.5`, the TV's remote pausing (`by` `receiver`), played to the end; a photo.
3. **An LG and a Samsung TV**: the same; on LG the profile is `lg` (300 ms) with sound; `luchctl stop` must not
   restart the TV's AirPlay service.
4. **Latency lab** (docs/latency-lab.md, a phone at 240 fps): the flashing box here and on the TV, for `normal`,
   `low` and `wireless`; expect the lead plus about one frame of capture and encode (75-100 ms on a wire).
5. **A group of AirPlay speakers only**: `luchctl group watch <speaker1>=audio <speaker2>=audio --source audio`,
   with `luchctl in-step on`: this computer and both speakers in step (the microphone of the latency lab).
6. **A photo as a still** on a TV without `/photo` (an LG or Samsung): `luchctl cast <tv> a.jpg b.png c.jpg` (one
   taken upright on a phone held sideways): upright, fitted with bars; `luchctl media <tv> next`, `prev`; it stays
   for a minute (keyframes every 10 s); `luchctl stop`.
7. **Tracks**: an HLS link with several sound and subtitle renditions on the Apple TV: `luchctl media <atv> state`
   lists them; `sub s0`, `sub off`, `audio a1` change what plays (the sound's `soun` is unverified until here).
8. **The end's reason**: mirroring, then another phone takes the TV over, then the TV's remote ends it, then the TV
   is unplugged: `luchctl stats <tv>` after each shows `ended` (`receiver`, `receiver`, `gone`) and the words.
   `luchctl mirror <tv> window` and wait 30 s in the dialog before choosing: the picture still starts.
9. **A projector the old way** (XGIMI MoGo 4, the TV's volume 0-3%): `luchctl list` shows it as `airplay` with
   `mirror`; `luchctl mirror <projector>` shows this screen, `luchctl stats <projector>`: `airplay-mirror`, pairing
   `fairplay+pairing`; `luchctl stop <projector>`; `luchctl mirror <projector> audio` plays the sound alone.
10. Note every prompt, every refusal and its words, and the Mac's log for each.
