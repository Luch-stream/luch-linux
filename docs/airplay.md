# AirPlay: this computer's sound to an AirPlay device

An AirPlay 2 speaker or TV, an Apple TV, a HomePod, a Mac with "AirPlay Receiver" on, an old AirPort Express: luchd
lists them with the other TVs (`kind` `airplay`) and plays this computer's sound there with the same audio-only
show a Luch receiver gets: `Mirror(id, "audio")`, `luchctl mirror <r> audio`, "Sound only" in the GNOME menu.
No picture: mirroring the screen and video need Apple's FairPlay, which is Apple's alone (other-tvs.md).

This page says how AirPlay audio works as the open implementations do it, what luchd implements and why, and what
is left.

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

No code was copied from them. luchd's Rust follows the protocol as these describe and do it; two constants come
from them: the fixed Curve25519 key of AirPort's `auth-setup` (OwnTone `raop.c`, also in pyatv `rtsp.py`) and the
RFC 5054 group.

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

Both announcements of one device become one row, `airplay:<id>` (the 12 hex digits, lower case). Feature bits that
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
   - with a *code*: `POST /pair-pin-start` makes the device show 4 digits (Apple TV), then M1-M6 with the code:
     both sides swap long-term Ed25519 keys, signed, inside ChaCha20-Poly1305 with keys from HKDF-SHA512 of the SRP
     key. Each later session runs *pair-verify*: an X25519 exchange signed with those keys.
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
| shairport-sync in AirPlay 2 mode | both | transient | takes PTP streams only: not reachable with NTP |

## What luchd does, and why

- **AirPlay 2 realtime** (type 96, PCM 44100/16/2, `ct` 1, NTP timing) where the features say it pairs the HomeKit
  way (bits 38, 43 or 48 with 9); **RAOP** (plain L16 PCM) where they do not, or only `_raop._tcp` is there. One
  path covers the devices of the table but shairport-sync's AirPlay 2 mode, with no root and no codec: PCM is 1.4
  Mbit/s, nothing on a home network.
- Pairing: a kept pairing first (pair-verify); else transient; a device that asks for a code or a password is told
  to the person as pairing (`PairChanged`, `Pair`), and the pairing made then is kept in
  `~/.config/luch/airplay.json` (0600) like the Luch receivers' pins. A pairing the device no longer takes is
  forgotten and the device asked as a stranger once more. A Mac that refuses is told in words, with the setting.
- Not done: RSA-wrapped AES (`et=1` only: nothing current), FairPlay (`et=3`, `et=5`), ALAC (PCM is taken by all
  of them), buffered streams (type 103) and PTP (a PTP clock on privileged ports, and seconds of latency), now
  playing and artwork.
- The sound: the default output's monitor, as for the audio-only show to a Luch receiver, this computer silent
  meanwhile when `LocalAudio` is off. Each frame plays `LUCH_AIRPLAY_DELAY_MS` (500 ms) after it was heard here.
- The volume: `SetVolume` (and the volume keys while it plays, as for a receiver) as AirPlay's dB: 0-100 to -30..0,
  silence -144 (OwnTone `airplay_volume_from_pct`). luchd does not set one at the start: the device keeps its own.

## Code and tests

`luchd/src/airplay/`: `plist.rs` (binary property lists), `tlv.rs`, `srp.rs`, `hap.rs` (pairings and the sealed
channel), `md5.rs` (the digest), `rtsp.rs`, `rtp.rs` (packets, the clock, when each frame was heard), `session.rs`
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
  group of AirPlay devices only is refused), `AddToGroup` and `RemoveFromGroup` too; `SetOffset` of any group member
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
- A group of AirPlay devices only (no Luch receiver to lead it): `mirror::run` is built around a receiver.

## Real-device test

`luchctl list` shows AirPlay devices as `airplay`; `luchctl mirror <r> audio` plays; `luchctl volume <r> 20`,
`luchctl stats <r>` (`airplay`: way, pairing, delay, margin, packets, resent, the device's timing requests),
`luchctl stop <r>`. In a group: `luchctl group watch <receiver> <device>=audio --source audio`, `luchctl group add
<device>`, `luchctl offset <device> <ms>`, `luchctl stats <receiver>` (the group's `members`, the device's `airplay`
with `delay_ms`, `margin_ms`, `flushes`), `luchctl group remove <device>`. On a Mac, watch its side with
`log show --last 2m --predicate 'process == "AirPlayXPCHelper" OR process CONTAINS "AirPlay"'` and the
`com.apple.airplay` lines of ControlCenter (`log show --last 2m --predicate 'process == "ControlCenter"'`).
