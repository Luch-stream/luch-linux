# Sound on the Linux side

How luchd records and sends the sound, how luch-recv and the web receiver play it, and the test that proves it has no
crackle. The wire format is PROTOCOL.md section 4 (Opus or raw PCM, 5 ms a packet, 48 kHz stereo).

## Sending (luchd)

- **Capture.** While a session runs, the computer's sound goes to the `luch_cast` null sink, and luchd records its
  monitor. The null sink is made in the stream's own format (`rate=48000 channels=2 format=s16le`: nothing is
  resampled or converted before it is recorded) and is never suspended (`node.pause-on-idle=false`,
  `session.suspend-timeout-seconds=0`), so the monitor keeps time through silence and the first sound is not cut.
- `pulsesrc` records with 40 ms of buffer in 5 ms periods (`buffer-time=40000 latency-time=5000`). One late wake of
  luchd loses nothing. It used to have 10 ms.
- The buffers are stamped by the capture's own clock as it hands the samples out, not by when they reach the pipeline.
  `do-timestamp` is gone: it put the scheduling jitter of every buffer into the pts, and the receiver's clock
  regulator then chased that noise.
- `LUCH_AUDIO_CAPTURE=pipewire` records with `pipewiresrc` straight on the sink instead:
  - `stream.capture.sink=true`, with `media.type=Audio`; without it the session manager looks for a video node and
    finds none.
  - `node.latency=256/48000`, and `min-buffers=4`.
  - Not the default yet: in a container it recorded, but not every time. It needs a check on real computers (below).
- **PCM frames** are cut to 5 ms each with the pts of their first sample. After a capture gap (a buffer more than
  2 ms off from where the last one ended) they start over at the new buffer's pts. Without this, the sound after the
  gap would be stamped as if it had followed on.
- **An even stream.** While the capture hands out nothing for 20 ms (PipeWire stopped the stream: a suspend, a switch
  of sinks, a stall), luchd sends silence in its place: a frame every 5 ms, its pts on from the last one's. For Opus
  this is a packet of silence from the same encoder settings. The receiver keeps its timing instead of running dry.
- **Copies of earlier frames** (PROTOCOL.md 4, audio; `luch_proto::red`, the same bytes as luch-android's
  `AudioRed`). To a receiver whose welcome has `hw.audio_red`, every Opus packet also carries frames n−2 and n−4 as
  they went out: their header and their sealed payload, after a count, flags bit5 set. A frame lost on the way is
  played from the next packet that carries it, 10 ms later (20 ms if that one is lost too).
  - In a group, only when every receiver of the sound reads them, as the format is one all play (`limits::agree_red`).
    A receiver that joins later gets copies if the group has them and it reads them.
  - Each receiver has its own ring of what was sent to it, sealed with its key and carrying its D.
  - Raw PCM gets none: a 960-byte frame leaves no room for a copy in a 1400-byte datagram.
  - The web receiver over its websocket gets them too: a frame dropped from a full queue is played from its copy.
- **The code, in place of the copies: an option for testing** (PROTOCOL.md 4, audio, "The code"; `luch_proto::fec`).
  A sliding-window code: every Opus packet also carries R repair symbols, each a sum over GF(2⁸) of the W frames
  sent before it (the datagrams as they went: header and sealed payload), flags bit6 set. The receiver solves for
  what it misses: a frame lost alone is back with the next packet, 5 ms later; a burst once as many symbols as
  frames lost have come.
  - `luchctl audio repair code` turns it on for the next show (W 4, R 1); `code:W:R` names the window (1 to 32) and
    the symbols a packet (1 to 4), `code:W:R:MS` also how long the receiver's playout waits for a frame to come
    back (one frame's length unless told); `copies` goes back, `none` sends the frames alone. It is saved
    (`~/.config/luch/audio-repair`, the `AudioRepair` property, docs/dbus.md). `LUCH_AUDIO_REPAIR=code:8:2` in
    luchd's environment decides it over the saved choice.
  - Only to a receiver whose welcome has `hw.audio_code` for these W and R: luch-recv. Its `start` then says
    `audio.repair` (`{"mode":"code","window":4,"repairs":1}`; for copies and none too, so its stats name what was
    said). Any other receiver (Android, the Mac, Windows, the web page) gets copies if it reads them, a `start` as it
    always was, and luchd's log says so once: `the sound's repair code:4:1 was asked for; the receiver does not
    decode it (no hw.audio_code in its welcome): copies instead`.
  - In a group, only when every receiver of the sound decodes it (`repair::Mode::agree`), as the format is one all
    play; one that joins later gets the group's, or copies in place of a code it does not decode.
  - Each receiver has its own window of what was sent to it, as with copies. Raw PCM gets no symbol (no room), and
    an OpusHead neither carries one nor is summed.
- **The OpusHead's sequence number** is from the top half (bit 31 set, counting up), as PROTOCOL.md says. It used to
  take a frame's number, so every OpusHead (each video IDR, each member joining) left a gap that the receivers
  concealed as a lost frame.
- **OpusHead pre-skip** is 120 samples, the lookahead of the `restricted-lowdelay` encoder luchd runs. It was 312,
  the lookahead of the voip and audio modes, so a decoder that honoured it cut 4 ms and set its timing that far off. A
  test checks it against opusenc's own header.
- **In-step playback here** (`in_step.rs`) plays a branch of the same capture on this computer's output, each sample
  heard at its pts + D + offset.
  - A sink slaved to the pipeline's clock by GStreamer jumps when the drift between the clocks adds up (40 ms by
    default: a click every few minutes at 200 ppm).
  - So the branch ends in an appsink, and the output plays in its own pipeline, by its card's clock.
  - Between the two, `Follow` keeps every sample on time by the same rule as the receivers' playout: a PI regulator,
    and single samples dropped or repeated, each spread over 20 ms. A new D or offset is a faded jump.
  - When a sample is heard is read off both clocks at once: its time on the output's pipeline plus that pipeline's
    latency.
  - A test plays a tone for a simulated 30 minutes with the card 200 ppm off either way. It finds no discontinuity,
    no jump, about 17 300 samples taken up one at a time, and every sample within a millisecond of when it is due.
  - The group's stats give the local part a `follow` block: `error_ms`, `dropped`, `repeated`, `resyncs`,
    `underruns`.

## Playing (luch-recv, web receiver)

Both run one algorithm: `luch-recv/src/playout.rs`, and its copy in JavaScript in `luchd/src/web.html` (`PLAYOUT`, an
AudioWorklet). It is the same as the Android receiver's group playout (`AudioPlayout.java`).

- **Jitter buffer.** Each packet's lag behind its pts is measured against the floor, which is the lag of the fastest
  packets.
  - The floor follows them down at once. It rises at most 0.05 %, so it tracks the drift between the two clocks.
  - Packets that come within 0.5 ms of each other came at once: they are one arrival, as late as the first of them
    (the floor still takes each). A sender that sends four 5 ms frames at once every 20 ms (PCM cut from a
    capture's 20 ms buffers) makes the first of each four 15 ms later than the last. Counted one by one, the firsts
    were a quarter of the packets, and the 95th percentile covered only their 80th: PCM was concealed about once a
    second on the worse phases of the card.
  - The target is the 95th percentile of the jitter over the last 2 s, plus the card's cycle and a margin of 2 ms.
    A packet is needed when the frame before it is pulled: on a card's worse phase, a frame and 3 samples before it
    is heard. The regulator holds the wait to ±0.2 ms. So of the margin, about 1.7 ms are left for a packet later
    than the quantile; with 1 ms, a few tenths were, and PCM sent four frames at a time was concealed now and then.
  - The card's cycle is the most frames pulled at once (within 1.25 ms) over the last 2 s: one with a card that takes
    5 ms at a time, two or four with one that takes 10 or 20 ms (the 90th percentile of the cycles: a one-off, such
    as the first fill of the card's buffer or a late wake of the output thread, is left out; the frames it pulls at
    once are pulled later than their turn, not sooner). Those are all pulled at the first, the last of them
    a cycle before it is heard. The target used to cover one frame: with 5 ms frames each up to 9 ms late, a 10 ms
    card concealed up to 1000 frames in 30 s, depending on its phase. The regulator counts each frame as heard
    after those pulled before it in the cycle.
  - The target also covers the 95th percentile of each half second's latest packet over the last 30 s, as WebRTC's
    NetEq keeps it (the 4th latest of 60 slots): a late packet or a stall that recurs is covered for 30 s, then
    leaves the quantile. Never more than 30 ms of either (`--audio-wait`): what a longer stall would need is stretched
    over and caught up rather than waited out (below).
  - Until December 2026 late packets and stalls were held instead: a late packet's lateness (up to 5 ms past the
    quantile) and a stall's length (up to 250 ms) for a minute. On a Mac's Wi-Fi (stalls of 40 to 80 ms every 0.3 to
    1.2 s, 150 to 250 ms every 10 to 20 s) that kept the sound 250 to 300 ms behind the picture; before the hold,
    every stall ran it dry with a click at each end (100 clicks in 150 s).
  - A floor no packet comes within 2 ms of for half a second goes up to the least of them (a longer way, a sender
    that paused): with the wait capped, every packet would be too late for it otherwise.
  - The target grows at once and shrinks by at most 1 % of the time passed. Before the sound starts it is just
    what the moment wants: a one-off then (the card's buffer filled at once) leaves nothing behind.
  - A heap of packets at the start (those that queued in the socket while the sound was set up, read at once) lifts
    nothing: each is less late than the one before, so each lowers the floor it is measured against, and the start
    drops what waited beyond the target. A test reads the first 100 ms at once: no skip, and the steady wait within
    5 s. luch-recv sets the sound up before it opens the socket, and reads it on its own thread (at the default
    priority), apart from the thread that feeds the card.
  - The sound starts after 300 ms of watching, exactly at the target: the first packet's excess is trimmed from its
    start, which fades in. Until it starts, the target is a tenth of the quantile longer. The quantile of those few
    dozen arrivals is often lower than the next seconds', and the regulator follows a growing target at 1 ms a
    second; the target sheds the extra at that pace. On a steady network it is nothing.
- **Regulator.** Before each packet is decoded, its own wait is compared with the target.
  - A PI controller (KP 0.1/s, KI 0.005/s², dead zone 200 µs) turns the error into a rate of single samples to drop or
    repeat, at most 0.1 %.
  - Each drop or repeat is spread over 20 ms by Catmull-Rom interpolation (the fifo read a quarter sample a frame
    faster or slower), so a pure tone's phase moves 0.007 rad a ms. A sample cut at once would be a 0.13 rad jump.
  - Later than the target by a period of the sound (10 to 15 ms) and 1 ms, one period is left out, cross-faded from
    the sound's continuation into the sound a period later (the same, for any steady pitch): NetEq's "accelerate",
    at most every 100 ms (every 30 ms beyond 50 ms late), 10 to 15 % faster, 30 to 50 % beyond. What a stall left
    behind is played and caught up within a second, where the regulator's 0.1 % took a minute.
  - Beyond 120 ms late it skips at once, cross-faded; 20 ms too soon, it fades out and waits in silence.
- **Concealment.** A packet not there in time is concealed from the sound before it.
  - With nothing at all here (a stall, or a loss with nothing after it yet), the sound is stretched a whole period
    at a time (NetEq's "expand") and the packet is still waited for: what comes is played, not dropped as late, and
    what the stretch added is caught up by the accelerate above. With packets after it here, it was lost: concealed
    for its length, and skipped (the Opus decoder told of the loss).
  - A frame the code brought back (`push_code`) waits in its frame's place exactly as a copy does; the wait the
    playout is told is the session's (`audio.repair.wait_ms`, else one frame's length: the next packet's symbol), where
    a copy's is how far back it rides. So with W 4 and R 1 the target grows by 5 ms while losses come, not by 10.
  - Unless copies are sent and the packet carrying its nearest copy has not come either: then it is waited for the
    same way, the first loss of a stream too, for at most the copy's distance and the network's cap (10 + 30 ms;
    `copy_to_come`). The target covers that wait only while losses come and once the regulator has followed it
    (1 ms a second); before, with 4 to 5 ms of jitter, the packets behind a lost frame came before its turn and its
    copy just after: it was concealed and the copy thrown away as late, none of the first 19 losses of a stream played
    from its copy (now all 19, the wait p99 25 to 26 ms). On a steady network with a wider tail the target covers the
    copy's wait anyway, and nothing changed (below).
  - The concealment repeats the stretch 10 to 15 ms back that best matches the last 5 ms (its latest samples weighted
    most), the lag taken to a twentieth of a sample: a whole number of samples misses a tone's period by up to half a
    sample, a 0.065 rad step that a stretch of several periods repeats each period.
  - The last 2 ms of the sound before it (not heard yet) blend into the sound a period back, which the continuation
    goes on from, as G.711 Appendix I overlaps the last quarter period: no step where it starts.
  - It plays at full level for 30 ms, then fades out by 90 ms; then the sound has run dry (an underrun) and starts
    again at the target when packets come. Over 90 ms nothing passes for the sound.
  - The concealment's continuation is faded into the next real frame over that frame's second half. An Opus decoder
    that missed a packet blends the old sound into its first 2.5 ms.
- **No step.** The gain moves by 1/240 a sample at most: every start, stop, skip and concealment's fade takes 5 ms or
  more, and every jump is a cross-fade from the sound's continuation, as ALVR's playout does them (it fades out on an
  underrun, fades in after, and cross-fades an overflow's drain). Before, a start after a run dry faded in over what
  was left of a packet (a few samples, sometimes: a click), and skips faded over 3 ms.
- **Just after a start** (less than 40 ms of real sound, or a packet, since the sound began) a stall fades out rather
  than being stretched: the history is then the decoder's first milliseconds and the fade in, and a stretch from it
  repeated a step every period (-17 dB on a real run) or played it back and forth.
- **Real runs** (December 2026, 150 s each, a 997 Hz tone, the receiver's WAV through `luch-latency tone`; delay is
  arrival to the device's buffer, median and p99 of the receiver's 2 s figures):

  | Sender → receiver | Sound | Held (before) p50 / p99 | Now p50 / p99 | Clicks held / now | Gaps now (all soft) |
  |---|---|---|---|---|---|
  | Mac (AWDL on) → Linux laptop, 2 runs each | Opus 5 ms, copies | 249 / 268 ms | 52 / 162 ms | 0 / 0 | 20 |
  | the same | PCM | 235 / 256 ms | 40 / 109 ms | 2 / 0 | 12 |
  | the same, 2 runs before the start fix | Opus 20, 10, 5 ms, PCM | 187 to 269 ms | 47 to 62 ms | 83 / 10 | 57 of 59 soft |
  | Linux laptop (luchd) → luch-recv on the Mac, 2 runs each | Opus 5 ms | 55 / 91 ms | 39 / 80 ms | 5 / 0 | 0 |
  | the same | PCM | 69 / 233 ms | 39 / 82 ms | 2 / 0 | 0 |

  Pings over the same Wi-Fi meanwhile: p95 7 to 69 ms, up to 395 ms. The laptop sending (no AWDL on its side) had no
  long stall: nothing ran dry. The Mac's runs dry at its 150 ms and longer stalls, softly.
- **Mac Wi-Fi, simulated** (`playout::tests::wifi_table`, 150 s, two seeds; arrival to the device, the device's own
  buffer not counted): 5, 10 and 20 ms Opus, with copies and without, and PCM all play with no click, 8 to 11 gaps,
  all soft (the 150 to 250 ms stalls), at a p50 of 39 to 52 ms and a p99 of 65 to 72 ms. The hold played at
  250 to 257 ms; no hold and the old fades at 13 ms with 109 clicks. A cap of 0 plays at about 17 ms with many
  more gaps; 60 ms at 68 to 78 ms.

### Stats

luch-recv's `stats` carry an `audio` block, also seen in luchd's `Stats` under `receiver.audio` (docs/dbus.md). The
counts run from the session's start; the latency covers the last 2 s.

| Field | Meaning |
|-------|---------|
| `underruns` | times the sound ran dry and faded out |
| `overflow_dropped` | packets thrown away for being too far ahead: the start's trim, a burst after a stall, a skip |
| `plc` | frames concealed |
| `stretched` | of those, the ones the playout waited through (a stretch of a whole period) |
| `late` | packets that came after their slot |
| `repaired` | frames played from a copy in a later packet (the Android receiver's name) or from the code |
| `repaired_copy`, `repaired_code` | of those, from a copy and from the code |
| `repair` | how the sound is protected: `none`, `copies` or `code` (what `start` said; from a sender that says nothing, what the packets carry) |
| `repair_window`, `repair_repairs`, `repair_wait_ms` | with `code`: W, R and the wait the playout is told |
| `frames`, `frames_lost` | sound frames that came in their own packets, and those of the sequence so far that did not |
| `bytes_per_packet` | the sound datagrams' mean size, copies or symbols included |
| `code_symbols`, `code_recovered` | repair symbols that came, and frames the code brought back (played or too late) |
| `concealed_ms`, `stretched_ms` | sound made up for frames lost or late, and stretched while nothing was here |
| `lag_ms_p50`, `lag_ms_p95` | arrival to the device over the whole session (in whole ms) |
| `dropped`, `repeated` | single samples the regulator took out or put in |
| `resyncs` | jumps beyond 120 ms late or 20 ms soon, and new streams |
| `accelerated` | periods left out to catch up (luch-recv, web) |
| `target_ms`, `jitter_ms` | the jitter buffer's target, and the jitter's 95th percentile |
| `audio_ms_p50`, `audio_ms_p99` | arrival to the device: jitter buffer, decoded sound waiting, the device's buffer |

`lost` (the top level) counts packets that never came. `audio_latency_ms` is `audio_ms_p50`. The web page shows its
`audio_ms_p50` in the overlay.

luchd adds its own side as `sender.audio` in `Stats` (not on the wire): `repair` and its parameters, `frames` (sound
frames sent) and `bytes_per_packet`. Where the numbers show, for a test of the copies against the code:

- `luchctl stats`: the `sound:` line ends with them, both sides in one sentence: `repair code (window 4, 1 a packet,
  waits 5 ms); sent 1200 frames, 243.5 B a packet; received 1164 (243.4 B a packet), lost 36; played from a copy 0,
  from the code 35 (it brought back 36 with 1163 symbols); concealed 5 ms, stretched 0 ms, left out 0 periods,
  underruns 0; lag p50 18 ms, p95 24 ms`. `luchctl info` gives the choice and what the receiver decodes.
- The log, once when a session ends: luchd's `[luchd] <receiver>: sound: <that line>`, and luch-recv's
  `[luch-recv] <sender>: sound: <its own half>`.
- A problem report (`luchctl report`): the same line under the receiver's `session (now or last)` in `about.txt`,
  whose JSON has every field (the receiver's half as its last `stats` said it), and luchd's log with its line in
  `computer/luchd.log`. luch-recv hands no log over (it has no `logs` mode): its own line stays in its journal.
- Automatic error reports (docs/crash-reports.md): the tag `audio_repair` and the line as extra data `sound`.

## The test

A test tone, a recording of exactly what the speakers would play, and a detector that finds every crackle in it.

- **The tone.** `LUCH_TEST_TONE=997` makes luchd send a 997 Hz sine at half scale instead of the computer's sound.
  `LUCH_TEST_DRIFT_PPM=200` runs its pipeline on a clock that much fast (or slow, if negative), as a sender's sound
  card would be.
- **The tap.** `LUCH_RECV_AUDIO_TAP=file.wav` makes luch-recv write what it hands to the sink.
  - In the tests the sink is an `appsink`, played by a model sound card (`luch-recv/src/dac.rs`): 5 ms every 5 ms by
    the wall clock, silence for whatever is not there in time, a 4-buffer ring in front.
  - The WAV is what that card played. Its push-to-play latency goes to `file.json`.
- **The detector** is `luch-latency tone file.wav`.
  - It fits a sine to every 1 ms and, after a second of settling, flags three kinds of discontinuity: a jump of its
    phase beyond the trend by more than 0.05 rad, a dip of its level by more than 1 dB, or a residual above -30 dB.
  - It also gives THD+N.
  - A regulated drop of one sample moves the phase 0.007 rad per block, and a single sample cut moves it 0.13 rad.
    So the detector sees a cut sample and passes a regulated one.
- **The network** is a UDP shim in the test that does what `netem` would:
  - 1 % loss, 2 % reordering;
  - 5 ms of delay with 10 ms of Pareto jitter (α 3), seeded.
- **The runs** (`luchd/src/sound_path.rs`) go one of two ways.
  - **Live**, a good network and one clock, 8 s. luchd's tone goes through the shim to a real luch-recv, which plays
    it on the model card by the wall clock. The whole chain runs: session, player, sink.
    - A test machine too busy to keep time spoils such a take without any fault of the sound path. The card counts
      its late wakes.
    - So crackle is judged only when the card kept time (no late wake, no underrun). Otherwise only the tone's
      presence and level are checked.
  - **Recorded**: Opus with the sender 200 ppm fast, and PCM 200 ppm slow, 60 s each (`LUCH_SOUND_TEST_SECS`).
    - luchd's packets are recorded as it sent them: its encoder, packets and timestamps.
    - They are then played on a simulated clock: the sender's clock drifting, the same seeded network, luch-recv's
      playout, and a card taking 5 ms every 5 ms.
    - The take is the same every run, whatever else the machine does, and these runs assert 0 discontinuities.
      Under a load of twice as many busy loops as CPUs, the live runs used to crackle.
    - The Opus packets carry copies (luch-recv lists `hw.audio_red`). They are played twice: with the copies read
      and left unread, the same losses both times. The copies' take must have no discontinuity, and most lost frames
      must be played from copies.
    - `LUCH_SOUND_TEST_KEEP=dir` keeps the packets and the played WAV there, and the next run replays the packets
      kept (`LUCH_SOUND_TRACE=1` prints what the playout did, frame by frame).

    - The same packets recorded with the code asked for (`code:4:1`) are played the same two ways: the code's take
      must have no discontinuity, every packet must carry the code's flag and no copy, and most lost frames must be
      played from what the code brought back.
  - **Live, each repair**, 6 s of Opus through a shim that loses 3 %: none, copies, `code:4:1`, and `code:4:1` asked
    of a receiver whose welcome has no `hw.audio_code` (it must get copies, and luchd's log must say so). Both sides'
    counters are checked against each other and against the shim's own count of what it lost.
  - **The playout alone** (`luch-recv/src/playout.rs`, `awdl`): half a simulated minute at 5 % loss one at a time
    (the code must play as much as the copies do, more than 3 ms sooner) and at 10 % in bursts of 3 (the copies must
    beat `code:4:1`, and `code:16:3` the copies). `luch_proto::fec`'s own tests count the same without a playout.

  They run in CI with `cargo test`. Ten minutes of each, the tables and the long sweeps are ignored tests, each with
  its reason.

```sh
cargo test -p luchd sound_path -- --nocapture                    # the three runs
LUCH_SOUND_TEST_KEEP=/tmp cargo test -p luchd sound_path -- --nocapture   # keep the packets and WAVs
cargo test -p luchd sound_path -- --ignored --nocapture          # 10 minutes each
cargo test -p luchd -- --ignored repairs_table --nocapture       # every way of repair at 1, 3 and 5 % loss
cargo test -p luch-recv --release balance -- --ignored --nocapture   # the playout's long sweep (NET=lost: the lossy nets)
node --test luchd/tests/web-audio.test.mjs                       # the web playout, the same tone through a network
```

### Results

Over 60 s, on the model card, in a container:

| | Before (pcm-audio) | After |
|---|---|---|
| Opus, +200 ppm, bad network | 2117 discontinuities, THD+N -18 dB, 2633 card underruns | 0, THD+N -53 dB, 0 underruns |
| PCM, -200 ppm, bad network | 1807 discontinuities, THD+N -17 dB, 333 card underruns | 0, THD+N -54 dB, 0 underruns |
| Opus, good network (7 s) | 1 to 10 | 0 |
| Latency, bad network (arrival to the sink, `audio_ms`) | not measured (5 ms reported: the sink was left out) | p50 30 ms, p99 37 ms |
| Latency, good network | | p50 12 to 14 ms, p99 15 to 17 ms |
| Concealed (bad network) | | about 480 a minute (4 %), `resyncs` 0 |

With copies of earlier frames (Opus, the same recorded packets and losses, read or left unread; the bad network
above at 1 % and 3 % loss, December 2026; `copies_table` in `luchd/src/sound_path.rs`):

| | Copies unread | Copies read |
|---|---|---|
| 60 s, 1 %: discontinuities, concealed, repaired | 0, 309, 0 | 0, 0, 248 |
| 60 s, 3 %: discontinuities, concealed, repaired | 0, 534, 0 | 0, 3, 473 |
| 10 min, 1 %: discontinuities, concealed, repaired | 0, 2944, 0 | 0, 3, 2308 |
| 10 min, 3 %: discontinuities, concealed, repaired | 2, 5346, 0 | 0, 15, 4710 |
| Target, arrival to the card p50 / p99 (10 min) | 37 ms, 55.2 / 57.1 ms | 44.5 ms, 62.5 / 64.6 ms |
| Stretched, accelerated | 0, 0 | 0, 0 |

Repaired is more than lost: copies also fill frames that came later than the target (the 2 % reordered and the
tail). The wait for a copy still on its way (`copy_to_come`) changed none of these numbers, to the frame: here the
target (44.5 ms) covers the copy's 10 ms anyway, and it is never waited for. It matters when losses begin on a network
with little jitter (above).

While late packets were held (until December 2026), this network's Pareto tail kept the target near the top of its
quantile plus 5 ms: over 60 s, concealed 307 (was about 430) without copies and none with them, at a target of 37.5
and 45 ms (was 27 and 34.6), arrival to the card p99 58 and 66 ms. Now the half-second slots cover that tail instead,
up to the 30 ms cap.

Concealed counts frames lost and frames later than the target; repaired ones are both kinds, played from a copy.

Copies against the code (Opus 5 ms, the same 60 s of recorded packets for every way, the bad network above with its
loss at 1, 3 and 5 %, the same losses for all; December 2026; `repairs_table` in `luchd/src/sound_path.rs`).
Discontinuities were 0 and nothing was stretched or left out in every row:

| | B a packet | Concealed at 1 / 3 / 5 % | Played from the repair | Target | Arrival to the card p50 / p95 |
|---|---|---|---|---|---|
| none | 104 | 1535 / 2655 / 3820 ms | 0 | 37 ms | 55 / 59 ms |
| copies n-2, n-4 | 313 | 0 / 15 / 25 ms | 247 / 470 / 707 | 44.5 ms | 62 / 66 ms |
| `code:4:1` | 215 | 0 / 0 / 15 ms | 260 / 491 / 723 | 42 ms | 60 / 64 ms |
| `code:8:2` | 321 | 0 / 0 / 5 ms | 260 / 491 / 725 | 42 ms | 60 / 64 ms |
| `code:16:3` | 427 | 0 / 0 / 0 ms | 260 / 491 / 726 | 42 ms | 59 / 64 ms |

Packets lost were 124, 364 and 612. On this network `code:4:1` conceals no more than the copies at two thirds of
their bytes, 2.5 ms sooner. That is one network, with losses one at a time: in the playout's simulation of bursts
(10 % in runs of 3) the copies beat `code:4:1`, and only a longer window with more symbols beats the copies. The
code's `code_recovered` is far above the losses here (about 2300 to 2900 a minute): it also brings back frames
whose own packet is only late, before that packet comes; `repaired_code` counts those of them that were played.
None of this was measured on real Wi-Fi.

The model card's own ring (4 buffers) adds 35 ms after the sink, in both columns; a real device adds its buffer
instead (20 ms in luch-recv). The bad network's jitter (p95 22 ms) sets the 30 ms. Before, the queue of 4 packets dropped its oldest, and the sound
ran dry whenever a packet was a little late.

The 95th percentile leaves about 3 % of packets late, and those are concealed. A 99th percentile would wait about
10 ms longer for almost no concealment. On real Wi-Fi the jitter is far less than in this test.

## What needs real hardware

- The capture on a real desktop, both pulsesrc and `LUCH_AUDIO_CAPTURE=pipewire`. A container's PipeWire has no
  real-time priority and a dummy driver, so it broke the tone before it was recorded, about 20 discontinuities a
  second either way.
- Device buffers: the 20 ms `--audio-buffer` of luch-recv's sink, and the web page's `outputLatency`.
- Real Wi-Fi, and Bluetooth sinks.
- In-step playback on a real output: the time a sample is heard comes from the output pipeline's clock and latency,
  which a real sound server reports; the offset (`SetOffset`) may need setting again after this change.
