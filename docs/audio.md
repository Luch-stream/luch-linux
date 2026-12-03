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
  - A packet that came after its turn (it was concealed) has its lateness held: the target covers it for 60 s, then
    falls by 1 ms a second. A late one that recurs (a sender's timer that slips, a card's period) is then concealed
    until the regulator has reached the new target, not every time: on a replay with one packet a second 6 ms later
    than the rest, 30 concealed in 30 s before, at most 6 in the first 15 s and none after. That hold reaches only
    5 ms past the quantile: a long tail is concealment's, not a delay kept for a minute.
  - **A stall is held too.** Wi-Fi (a Mac's, on real runs) stops sending for 40 to 250 ms now and then, sometimes
    every few seconds, then sends all it kept at once. The sound runs dry, fades out and starts again when the burst
    comes; and nothing waited for the burst's packets, so they are not late, and nothing was held. The target stayed
    at the last 2 s's few ms, and every stall after ran it dry again (19 underruns and 91 clicks in 150 s of 20 ms
    Opus on a real link).
    - Several packets that come together, after nothing came for longer than the sound the arrival before brought,
      a late packet's hold and a packet, are a stall. A shorter one cannot be told from a packet late on its own.
    - Its length is held for 60 s, as a late packet's lateness is: no more than the quiet before the burst, nor than
      the burst's lateness and a packet (the first one held up may have been sent up to a packet after the stall
      began, and the next stall may begin just as one is sent). So the first stall runs dry, and those after it as
      long or shorter play through.
    - At most 250 ms. Over 15 minutes of pings over that Wi-Fi, stalls were 40 to 80 ms most of the time, one in ten
      150 ms or more, one in a hundred 250 ms or more (up to 420): those run dry rather than keep the sound that far
      behind for a minute.
    - The holds are kept as the most of the last minute's: a long stall is let go a minute after it, even while
      shorter ones come. Then the target falls at 1 ms a second, as always.
    - A simulation (5, 10 and 20 ms Opus with copies and without, and PCM; stalls of 80 to 250 ms every 5 to 20 s,
      4 ms on the way otherwise) ran dry at every stall before (8 in 90 s); now at the first only, with clicks only at
      the stalls longer than any of the minute before.
    - What it costs: the wait is the longest stall of the last minute, and while the stalls go on, the sound is that
      much later than the picture.
  - The target grows at once and shrinks by at most 0.1 % of the time passed. Before the sound starts it is just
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
  - Beyond 20 ms of error, the playout jumps instead, with 3 ms fades: a skip or a moment of silence.
- **Concealment.** A packet not there in time is concealed from the sound before it.
  - The concealment repeats the stretch 10 to 15 ms back that best matches the last 5 ms (its latest samples weighted
    most), the lag taken to a fraction of a sample: a whole number of samples misses a tone's period by up to half a
    sample, a 0.065 rad step at the splice.
  - It plays at full level for 20 ms, then fades out by 60 ms, as G.711 Appendix I does.
  - The concealment's continuation is faded into the next real frame over that frame's second half. An Opus decoder
    that missed a packet blends the old sound into its first 2.5 ms.
  - A packet that comes after its slot is dropped (`late`).
- **Copies.** A frame that has not come is played from its copy in a later packet (`repaired`), if the copy is there
  by its time.
  - A copy is not measured as jitter: it was meant to come late.
  - While losses come (in the last 30 s a copy came before its frame), the target also covers the wait for the
    nearest copy: 10 ms with 5 ms frames. Without losses it costs nothing. A gap in the sequence used to count, so on
    a lossless network a single reordering raised the target by 10 ms for 30 s, only in a stream with copies.
  - The primary frame, if it comes after its copy, takes the copy's place. A copy of a frame already played or
    concealed is ignored, also while the sound is stopped after an underrun.
  - The web receiver decodes Opus in sequence: after a gap, the packets wait for the missing one's copy while one can
    still come (4 packets with 5 ms frames), and only in a stream that carries copies.
  - When nothing at all is there and the sound plays sooner than the target, the packet is waited for instead: the
    wait grows by one whole lag of the concealment, 10 to 15 ms (`stretched`). A 5 ms frame put in would step a tone's
    phase (997 Hz: 4.99 periods), a whole lag does not.
  - Only 40 ms of nothing fades the sound out (an underrun).
- **Frame length.** Senders' frames may be 2.5 to 60 ms (`start.audio.frame_ms`: luchd sends 5, the Mac 20). Each
  packet is decoded and played whole, at its own length (Opus from its TOC byte, PCM from its size); a packet that
  never came is as long as the last one. Skips, the start's drop, concealment and `audio_ms` go by the packet's length;
  the card is still fed 5 ms at a time, and a jump shorter than a packet leaves part of one out. Until December 2026
  both playouts took every packet for 5 ms: a 20 ms one did not fit, was concealed from silence, and the sound was
  concealment and jumps (305 concealed, 614 resyncs in 30 s on a real link). After a gap in long frames libopus takes
  longer to come back (-10 dB off in its first ms after 20 ms frames, -32 dB after 5 ms ones; 40 ms frames stay -20 dB
  off for a whole packet), so the concealment fades into a packet of 20 ms or more over 10 ms, not 5. Losses are
  heard more with long frames without copies; with copies the tone stays clean at every length.
- **Opus** is decoded by libopus itself, opened at run time (`luch-recv/src/opus.rs`). Nothing more to install: it is
  the library GStreamer's Opus plugin uses.
  - libopus's own concealment was clean for one lost packet. But with two losses within two packets it fell to near
    silence, and the packets after came back 10 dB down for tens of ms.
  - So the playout conceals, and the decoder is given the last packet again, its output unused. That keeps its state
    in step with the encoder's, and the packets after the gap decode cleanly.
  - The web receiver decodes with WebCodecs (no concealment there) into the same worklet. There is one worklet for
    both formats and no AudioBufferSourceNode per frame.
- **Output.** luch-recv's output thread pushes each 5 ms frame into `appsrc block=true` (one frame of room) in front
  of the sink with its 20 ms buffer (`--audio-buffer`): the sink sets the pace.
  - The web page asks for `AudioContext({sampleRate: 48000, latencyHint: 'interactive'})`.
  - Packets reach the worklet over its MessagePort, transferred, not copied.
  - A SharedArrayBuffer ring (which needs cross-origin isolation) is not done.

### Stats

luch-recv's `stats` carry an `audio` block, also seen in luchd's `Stats` under `receiver.audio` (docs/dbus.md). The
counts run from the session's start; the latency covers the last 2 s.

| Field | Meaning |
|-------|---------|
| `underruns` | times the sound ran dry and faded out |
| `overflow_dropped` | packets thrown away for being too far ahead: the start's trim, a burst after a stall, a skip |
| `plc` | frames concealed |
| `stretched` | of those, the ones the playout waited through (the wait grew a whole lag) |
| `late` | packets that came after their slot |
| `repaired` | frames played from a copy in a later packet (the Android receiver's name) |
| `dropped`, `repeated` | single samples the regulator took out or put in |
| `resyncs` | jumps beyond 20 ms, and new streams |
| `target_ms`, `jitter_ms` | the jitter buffer's target, and the jitter's 95th percentile |
| `audio_ms_p50`, `audio_ms_p99` | arrival to the device: jitter buffer, decoded sound waiting, the device's buffer |

`lost` (the top level) counts packets that never came. `audio_latency_ms` is `audio_ms_p50`. The web page shows its
`audio_ms_p50` in the overlay.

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

  They run in CI with `cargo test`. Ten minutes of each is an ignored test.

```sh
cargo test -p luchd sound_path -- --nocapture                    # the three runs
LUCH_SOUND_TEST_KEEP=/tmp cargo test -p luchd sound_path -- --nocapture   # keep the packets and WAVs
cargo test -p luchd sound_path -- --ignored --nocapture          # 10 minutes each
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

With copies of earlier frames (Opus, the same recorded packets and losses, read or left unread):

| | Copies unread | Copies read |
|---|---|---|
| 60 s: discontinuities, concealed, repaired | 0, 511, 0 | 0, 1, 333 |
| 10 min: discontinuities, concealed, repaired | 4 (0.4 a minute), 5105, 0 | 0, 20, 3305 |
| Target, arrival to the card p99 (10 min) | 26.2 ms, 45.7 ms | 33.7 ms, 53.2 ms |

Since late packets are held (above), this network's Pareto tail keeps the target near the top of its quantile plus
5 ms: over 60 s, concealed 307 (was about 430) without copies and none with them, at a target of 37.5 and 45 ms
(was 27 and 34.6), arrival to the card p99 58 and 66 ms.

Concealed counts frames lost and frames later than the target; repaired ones are both kinds, played from a copy.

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
