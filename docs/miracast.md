# Miracast

luchd mirrors the screen to a TV, stick or adapter that has no Luch app but is a Miracast (Wi-Fi Display) sink.
It is the source side of Wi-Fi Display R1/R2, fed by luchd's own capture and encoder. The TS and RTP are luchd's
own too: no GStreamer or ffmpeg muxing. Code: `luchd/src/tv/wfd/`.

The sink is reached in one of two ways:

- **MS-MICE** (Miracast over Infrastructure): the sink is on the normal network. It is found as `_display._tcp`
  over mDNS and invited over TCP 7250. This way is built.
- **Wi-Fi Direct**: a P2P group with the sink. Built separately; it plugs in through the `Reach` trait (below).

## How a session goes

1. **Found.** Avahi gives the `_display._tcp` instance: the instance name is the sink's name, the TXT
   `container_id` its stable id (`miracast:<container_id>`). The row's kind is `miracast` and it can do `mirror`
   only. When a TV also has Luch or Cast at the same address, those win for mirroring: Luch, then Cast Streaming,
   then Miracast, then DLNA (`tv::RANKING`, [other-tvs.md](other-tvs.md)).
2. **Invited** (MICE, `mice.rs`). We listen on a free TCP port on the address that reaches the sink. We connect to
   the sink's 7250 and send SOURCE_READY: our name (UTF-16LE), that RTSP port, and a random 16-byte source id. RTSP
   is taken only from the sink's address, within 30 s.
3. **RTSP** (`rtsp.rs`). The source speaks first.
   - M1 OPTIONS with `Require: org.wfa.wfd1.0`; the sink's M2 is answered.
   - M3 GET_PARAMETER asks for the R1 names plus `wfd2_video_formats`, `wfd2_audio_codecs` and
     `microsoft_latency_management_capability`. A sink that refuses that (451) is asked again with the R1 names only.
   - The choice (`proto::choose`): progressive at our 60 fps, the most pixels up to 1080p (4K when this computer
     encodes HEVC and the sink offers it in `wfd2_video_formats`), within the level the sink names. H.264 before
     H.265 for the same picture; CHP when a tuple offers it alone, CBP otherwise.
   - M4 SET_PARAMETER:
     - video: one tuple with one mode bit, as R1 or R2, whichever the mode came from;
     - audio: LPCM 48 kHz stereo when the sink plays LPCM, else `AAC 00000001 00` with no sound sent;
     - `wfd_presentation_URL` and `wfd_client_rtp_ports` (the sink's own port back);
     - `wfd_content_protection: none`;
     - `microsoft_latency_management_capability: low` for sinks that say they support it.
   - M5 triggers SETUP. The sink's M6 SETUP is answered with `Session: <id>;timeout=30` and our `server_port`, its
     M7 PLAY with 200.
4. **Stream** (`send.rs`, `ts.rs`): MPEG-TS in RTP over UDP to the sink's port, from one socket that lives for the
   whole session.
5. **Playing** (`mod.rs::serve`):
   - The sink's `wfd_idr_request` (M13) becomes the same `keyframe` event a Luch receiver sends, so the encoder
     sends an IDR with its SPS/PPS at once.
   - M16 keep-alive every 20 s, with `Session: <id>;timeout=30`.
   - Once a second a `stats` event (shown under `receiver` in `Stats`).
6. **End.**
   - From us (`StopMirror`): SET_PARAMETER `wfd_trigger_method: TEARDOWN`, the sink's TEARDOWN (up to 2 s), then
     STOP_PROJECTION on 7250.
   - From the sink: its TEARDOWN, a closed RTSP connection, or STOP_PROJECTION. The show ends the way a Luch
     receiver's `stop` does.

## The stream

Laid out as AOSP's source does and WFD Annex D asks. Several sinks (the Microsoft adapter, LPCM-only TVs) stall on
anything else.

| | |
|---|---|
| PAT / PMT | PMT on PID 0x0100, `version_number` 1, sent with a PCR at least every 80 ms (at most 100 allowed) |
| PCR | its own PID 0x1000, every picture and at least every 30 ms (at most 40 allowed); adaptation field only |
| Video | PID 0x1011, stream type 0x1B (H.264) or 0x24 (H.265). AVC video descriptor (profile, level) and the AVC timing and HRD descriptor (0x2A) that Annex D requires. One PES per access unit, an access unit delimiter first, PTS only |
| LPCM | PID 0x1100, stream type 0x83, PES `private_stream_1` (0xBD) with 2 stuffing bytes, then WFD's 4-byte header `A0 06 00 11` and 10 ms of S16 big-endian stereo at 48 kHz (1920 bytes). PTS 900 apart, counted from the samples. PMT descriptor 0x83 |
| RTP | payload type 33, 7 TS packets per datagram, one SSRC, sequence without gaps |
| Rate | a constant 60 pictures a second (the capture repeats the last frame on a still screen), padded with null packets up to 4 Mb/s |

Clock: the PCR is the computer's monotonic clock. A picture's PTS is its capture time on that clock plus a lead of
100 ms. A capture that restarts (its running time back at zero) or jumps by more than 2 s is re-anchored, not passed
on to the sink. Sound is re-anchored when it slips by more than 40 ms.

## Sink quirks

`quirks.rs` holds one table of rules, each matched on what the sink said (User-Agent, its name, its M3 answers).
The rules that applied are listed in `Stats`.

| Rule | When | What we do | Source |
|---|---|---|---|
| `samsung-sec` | `SEC-` in the User-Agent, "samsung" in the name, or any `wfd_sec_*` parameter | `wfd_sec_low_latency_mode: on`, only after the TV sent a `wfd_sec_*` parameter itself (an unknown name makes other sinks refuse the request); `wfd_sec_view_mode: full` when it says `multi` | sway-miracast's Samsung sink notes |
| `samsung-cbp` | the same | H.264 Constrained Baseline only | sway-miracast |
| `microsoft-latency` | `microsoft_latency_management_capability` in M3 | ask `low` in M4 (under 50 ms in the sink) | MS-WFDPE 2.4 |
| `microsoft-adapter` | "microsoft" in the name or User-Agent | no M16: the adapter ends the session on one | fluxcast |

Built into the session, for every sink:

- M4 always names an audio codec and `wfd_content_protection` (Samsung refuses an M4 without them).
- M16 carries `;timeout=30` (Samsung answers 454 without it). A refused M16 (LG) stops the keep-alives but not the
  stream.
- Constant 60 fps: Samsung buffers frames, not time, and tears down after ~25 s without pictures.
- An M3 refused for its R2 names is asked again with R1 names only.

## Latency knobs

- `LUCH_WFD_LEAD_MS` (default 100): how far each PTS runs ahead of the PCR. Lower is less delay. Below the sink's
  network jitter, it shows pictures late or drops them.
- `LUCH_WFD_FLOOR_KBPS` (default 4000): the constant TS rate kept with null packets. Some sinks size their buffer
  from the rate; 0 turns it off.
- Mode: 60 fps modes only; 1080p unless HEVC and a 4K sink.
- The sink's own mode: `wfd_sec_low_latency_mode` (Samsung), `microsoft_latency_management_capability: low`.
  `Stats` shows which one is in use as `latency_mode`.

## Stats

`Stats(id)` while mirroring to a sink: the usual `sender` numbers, and as `receiver`:

```json
{"way": "miracast", "sink": "Living room TV", "agent": "SVDTZ6_5/SEC-UIBC3", "mode": "1920x1080p60",
 "codec": "H264 CBP level 4.2", "sound": "lpcm", "latency_mode": "wfd_sec_low_latency_mode on",
 "idr_requests": 1, "mbps": 6.4, "quirks": ["samsung-sec", "samsung-cbp"], "hdcp_offered": true,
 "uibc_offered": ["GENERIC", "HIDC"], "stream": {"frames": 3600, "idr": 2, "bytes": 48000000, "nulls": 21000, "audio_pes": 6000, "resyncs": 0}}
```

## For the Wi-Fi Direct layer: `Reach`

```rust
pub trait Reach: Send {
    fn sink(&self) -> IpAddr;              // the peer's address in the group: RTSP only from it, RTP to it
    fn local(&self) -> IpAddr;             // ours on the group's interface
    fn rtsp_port(&self) -> u16 { 7236 }    // what our WFD IE says
    fn invite(&mut self, rtsp: SocketAddr) -> BoxFuture<'_, Result<(), String>>; // nothing to do over P2P
    fn gone(&mut self) -> BoxFuture<'_, String>;  // resolves when the group goes away
    fn end(&mut self) -> BoxFuture<'_, ()>;       // removes the group
}
```

Once a group is up, `tv::wfd::open(Box::new(group), &ours, name)` runs the whole RTSP session and gives an
`Opened`. `serve(opened, cmd, events)` drives it alongside `mirror::run`, as `start_miracast` in `main.rs` does
for MICE.

## Tested without hardware

- `tv/wfd/tests.rs`, golden M3 answers. The choice, the M4 string and the quirks must come out as each sink takes
  them:
  - Samsung HG50BU800 (sway-miracast's record): 1080p60 CBP 4.2, `samsung-sec`;
  - LG OLED55C21LA (fluxcast's test): its R1 formats top out at 1366x768p60, its R2 ones give 1080p60;
  - Roku (rokast's test): two profile bits in one tuple, so CBP;
  - MS-WFDPE's example: 640x480p60, `microsoft-latency`;
  - an R2 sink with H.265 at 4K60;
  - the WFD spec's example, and broken answers.
- `fake_sink.rs` is a sink as strict as a TV:
  - MICE: it checks SOURCE_READY's TLVs.
  - RTSP client: CSeq, Require and Public in M1/M2, Content-Type, and that M4 names one mode, profile and level it
    offered, our port back, `content_protection none`. It checks the Session in M6/M7 and answers 454 to an M16
    without the timeout. Optionally it refuses R2 names or M16, or acts as a Samsung.
  - RTP: the TS taken apart: PIDs, PSI version and CRC, continuity counters, PCR and PAT spacing, PES lengths, one
    PES per access unit, LPCM framing.
- End to end over localhost:
  - a Samsung over MICE: M3/M4, `wfd_sec_*` asked, M13 → `keyframe` → an IDR with SPS/PPS in the stream, stats,
    `StopMirror` → TEARDOWN → STOP_PROJECTION;
  - the sink's TEARDOWN and its STOP_PROJECTION;
  - the R1 retry;
  - M16 with the session and its timeout, and stopped when refused;
  - a sink that never connects.
- The sender over loopback: a second of 60 fps and sound keeps every timing rule; a restarted capture does not send
  the stream back in time.

## Not done

- **MICE security**: the DTLS handshake and PIN (SECURITY_HANDSHAKE, SESSION_REQUEST, PIN_CHALLENGE). A sink set
  to require a PIN or encryption refuses us. Windows' "Wireless Display" asks for a PIN only when set to.
- **HDCP**: never; a sink that insists shows nothing. `hdcp_offered` says when a sink offers it.
- **UIBC** (the TV's remote or touch back to the computer): not offered; `uibc_offered` shows what the sink has.
- **AAC**: there is no AAC encoder here, so a sink without LPCM gets the picture only.
- **Above 60 Hz**: on a 120/144 Hz screen the capture may hand out more than 60 pictures a second; they go out as
  they come (the PTS stay right, the rate does not).
- **PAUSE** from the sink is answered but ignored; the TV's own mode changes (`microsoft_format_change_capability`)
  are not used.
- **Mixed rows in GNOME**: the menu offers mirroring to `miracast:` rows. A row named by DLNA whose address also has
  MICE mirrors over Miracast through `Mirror`, but the menu only offers it once `Devices`' `mirror` is read there.
- **Wi-Fi Direct**: another branch, through `Reach`.

## Real-device test plan

None of this has met real hardware yet. Mirror with `luchctl mirror <id> fast`, watch `luchctl stats <id>` and
`journalctl --user -u luchd`.

1. **Windows 11 as a MICE sink**. Install the optional feature "Wireless Display" and open the "Connect" app;
   leave "require PIN" off. `luchctl list` shows it as `miracast`. Mirror. Expect a picture within 3 s, sound, and
   `microsoft-latency` with `latency_mode` `microsoft low`. Then end the session from the Connect app
   (STOP_PROJECTION or TEARDOWN): luchd must stop cleanly. Leave it running for 5 minutes (M16 accepted).
2. **Samsung TV** (Tizen; MICE where the model has it, or Wi-Fi Direct once built): `samsung-sec`, CBP,
   `wfd_sec_low_latency_mode on`, the full screen when Multi View is on. Hold a still screen for 60 s: no teardown.
   Then 5 minutes: no 454.
3. **LG TV** (webOS): 1080p60 through R2 (`mode` in Stats); the session survives past 45 s; note whether M16 is
   refused.
4. **Latency lab**: the flashing box on the laptop and the TV in one 240 fps shot, as for Luch
   (luch-latency notes). Count frames from the laptop's flash to the TV's.
   - Run once at the default lead of 100 ms, then with `LUCH_WFD_LEAD_MS=50` and `30`, and with
     `LUCH_WFD_FLOOR_KBPS=0` and `8000`.
   - Note where pictures start to stutter.
   - Expect 100-250 ms. Note the TV's picture mode (Game mode on/off).
5. **IDR**: walk out of Wi-Fi range for a second. The sink should send M13, `idr_requests` should rise, and the
   picture should come back within a frame or two.
6. Note every prompt the sink shows, and each User-Agent and M3 answer (`luchd` logs them) for new golden tests.

## Sources

Nothing was copied; the code is written from the specs and the facts below.

- Wi-Fi Display Technical Specification v2.1 (Wi-Fi Alliance): RTSP messages, parameters, tables 34-36 and 71,
  Annex D (TS layout).
- [MS-MICE] Miracast over Infrastructure, and [MS-WFDPE] Wi-Fi Display Protocol Extension, Microsoft Open
  Specifications: the 7250 messages (the tests use its examples byte for byte), `_display._tcp`, the latency mode.
- AOSP's Wi-Fi Display source (Apache-2.0): the PID layout and LPCM framing that sinks expect. Facts only.
- fluxcast (GPL-3.0): the LPCM details, the Microsoft adapter's M16 teardown, LG's keep-alive behaviour, the
  LG C2's M3. Facts only; no code.
- gnome-network-displays (GPL-3.0): reference behaviour only; no code.
- sway-miracast (MPL-2.0): the Samsung HG50BU800's M3 answer and Samsung's quirks. Facts only; no files.
- rokast (MIT): a Roku's M3 answer.
