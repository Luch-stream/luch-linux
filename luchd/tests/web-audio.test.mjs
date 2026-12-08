// The web receiver's sound: the page lists what it plays, hands Opus (decoded) and raw PCM to one AudioWorklet
// playout, and that playout plays a tone through a bad network and a drifting clock without a single crackle.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const script = readFileSync(new URL('../src/web.html', import.meta.url), 'utf8').split('<script>')[1].split('</script>')[0];

function receiver({worklet = true, opus = true} = {}) {
  const sent = [], posted = [];
  const node = {style: {}, textContent: '', offsetParent: null, querySelector() {return this;}, focus() {}};
  class AudioWorkletNode {
    constructor(ctx, name, opts) { this.name = name; this.opts = opts; this.port = {postMessage: m => posted.push(m)}; }
    connect() {}
  }
  const window = {isSecureContext: true, VideoDecoder: class {}};
  if (opus) window.AudioDecoder = class {};
  if (worklet) window.AudioWorkletNode = AudioWorkletNode;
  const context = vm.createContext({
    navigator: {language: 'en', userAgent: 'Test/1'}, screen: {width: 1920, height: 1080}, devicePixelRatio: 1,
    location: {search: ''}, URLSearchParams, window, AudioWorkletNode, Blob: class {}, URL: {createObjectURL: () => 'blob:'},
    document: {visibilityState: 'visible', body: {}, getElementById: () => node, addEventListener() {}},
    addEventListener() {}, setInterval() {}, console: {warn() {}, error() {}}, Date, Float32Array, DataView,
    EncodedAudioChunk: class { constructor(o) { Object.assign(this, o); } },
  });
  vm.runInContext(script, context);
  Object.assign(context, {sent});
  vm.runInContext(`ws = {readyState: 1, send: s => sent.push(JSON.parse(s))};
    actx = {currentTime: 0, destination: {}, audioWorklet: {addModule: async () => {}}}`, context);
  const run = s => vm.runInContext(s, context);
  return {run, sent, posted, context};
}

// One 5 ms stereo PCM frame of a 997 Hz tone from sample `from`, as the wire carries it: header (kind 2) + S16LE.
function packet(seq, pts, from) {
  const b = new Uint8Array(24 + 960), v = new DataView(b.buffer);
  b[0] = 2;
  v.setUint32(8, seq);
  v.setUint32(12, pts);
  v.setUint32(16, 960);
  for (let i = 0; i < 240; i++) {
    const x = Math.round(Math.sin((from + i) * 2 * Math.PI * 997 / 48000) * 16000);
    v.setInt16(24 + i * 4, x, true);
    v.setInt16(26 + i * 4, x, true);
  }
  return b;
}

test('the hello lists the sound formats this browser plays, Opus first, none without a worklet', () => {
  for (const [opts, want] of [[{}, ['audio/opus', 'audio/pcm']], [{worklet: false}, []],
                              [{opus: false}, ['audio/pcm']]]) {
    const r = receiver(opts);
    r.run('reset()');
    const hello = r.sent.find(m => m.t === 'hello');
    assert.deepEqual([...hello.audio], want, JSON.stringify(opts));
    assert.equal(hello.audio_red, want.length > 0, 'copies are read wherever sound is played');
  }
});

// A sound packet as luchd sends it with copies (flags bit5, PROTOCOL.md 4): header, payload, a count, then each copy.
function withCopies(seq, payload, earlier = []) {
  const one = (s, flags, d) => {
    const b = new Uint8Array(24 + d.length), v = new DataView(b.buffer);
    b[0] = 2; b[1] = flags;
    v.setUint32(8, s); v.setUint32(12, s * 5000); v.setUint32(16, d.length);
    b.set(d, 24);
    return b;
  };
  const parts = [one(seq, 0x20, payload), Uint8Array.of(earlier.length), ...earlier.map(([s, d]) => one(s, 0x20, d))];
  const b = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (b.set(p, at), at + p.length), 0);
  return b;
}

test('PCM copies go to the playout as copies, with how far behind their packet they came', async () => {
  const r = receiver();
  r.run('reset()');
  r.run(`ctrl({t: 'start', audio: {codec: 'audio/pcm', rate: 48000, channels: 2, frame_ms: 5}})`);
  await r.run('playerLoading');
  const frame = n => new Uint8Array(960).fill(n);
  r.run('media')(withCopies(12, frame(1), [[10, frame(2)], [8, frame(3)]]));
  assert.deepEqual(r.posted.map(m => [m.seq, m.pts, m.back]), [[12, 60000, undefined], [10, 50000, 10000],
                                                              [8, 40000, 20000]]);
  assert.ok(Math.abs(r.posted[1].pcm[0] - 0x0202 / 32768) < 1e-9, 'the copy\'s own samples');
});

test('Opus is decoded in sequence: after a gap the packets wait for the copy, and only in a stream with copies', async () => {
  const r = receiver();
  const decoded = [];
  r.context.window.AudioDecoder = r.context.AudioDecoder = class {
    constructor(o) { this.state = 'unconfigured'; }
    configure() { this.state = 'configured'; }
    decode(chunk) { decoded.push([chunk.timestamp / 5000, chunk.data[0]]); }
  };
  r.run('reset()');
  r.run(`ctrl({t: 'start', audio: {codec: 'audio/opus', frame_ms: 5}})`);
  await r.run('playerLoading');
  const head = new Uint8Array(24 + 19);
  head[0] = 2; head[1] = 2; head[19] = 19;
  r.run('media')(head);
  const op = n => Uint8Array.of(n, n, n);
  r.run('media')(withCopies(10, op(10)));
  // 11 lost; 12 waits for it, and 13 brings its copy.
  r.run('media')(withCopies(12, op(12), [[10, op(10)]]));
  assert.deepEqual(decoded, [[10, 10]]);
  r.run('media')(withCopies(13, op(13), [[11, op(11)]]));
  assert.deepEqual(decoded, [[10, 10], [11, 11], [12, 12], [13, 13]]);
  // 14 and its copies lost: given up on when 18 is in (its copy would have been in 16 or 18).
  for (const n of [15, 16, 17]) r.run('media')(withCopies(n, op(n)));
  assert.equal(decoded.length, 4);
  r.run('media')(withCopies(18, op(18)));
  assert.deepEqual(decoded.slice(4).map(d => d[0]), [15, 16, 17, 18]);
  // A stream without copies is decoded as it comes.
  const plain = (n) => { const b = withCopies(n, op(n)).slice(0, 27); b[1] = 0; return b; };
  r.run('media')(plain(20));
  assert.deepEqual(decoded.at(-1), [20, 20]);
});

test('PCM goes to the playout as floats with its sequence and pts, once the worklet is there', async () => {
  const r = receiver();
  r.run('reset()');
  r.run(`ctrl({t: 'start', audio: {codec: 'audio/pcm', rate: 48000, channels: 2, frame_ms: 5}})`);
  r.context.p = packet;
  await r.run('playerLoading');
  assert.equal(r.run('player.name'), 'luch-play');
  assert.equal(r.run('player.opts.outputChannelCount[0]'), 2);
  r.run('media(p(7, 35000, 0))');
  const m = r.posted.at(-1);
  assert.equal(m.seq, 7);
  assert.equal(m.pts, 35000);
  assert.equal(m.pcm.length, 480);
  assert.ok(Math.abs(m.pcm[2] - Math.sin(2 * Math.PI * 997 / 48000) * 16000 / 32768) < 1e-4, 'the second sample, left');
});

test('Opus is decoded by WebCodecs and its PCM goes to the same playout, with the packet\'s sequence', async () => {
  const r = receiver();
  const decoders = [];
  r.context.window.AudioDecoder = r.context.AudioDecoder = class {
    constructor(o) { this.o = o; this.state = 'unconfigured'; decoders.push(this); }
    configure(c) { this.c = c; this.state = 'configured'; }
    decode(chunk) { this.chunk = chunk; }
  };
  r.run('reset()');
  r.run(`ctrl({t: 'start', audio: {codec: 'audio/opus'}})`);
  await r.run('playerLoading');
  const head = new Uint8Array(24 + 19);
  head[0] = 2; head[1] = 2; head[19] = 19;
  r.run('media')(head);
  assert.equal(decoders[0].c.codec, 'opus');
  const pkt = new Uint8Array(24 + 10);
  pkt[0] = 2; pkt[11] = 9; pkt[15] = 0x10; pkt[19] = 10;
  r.run('media')(pkt);
  const ts = decoders[0].chunk.timestamp;
  let closed = false;
  decoders[0].o.output({numberOfFrames: 240, numberOfChannels: 2, timestamp: ts, close: () => { closed = true; },
    copyTo: (dst, {planeIndex}) => dst.fill(planeIndex ? -0.25 : 0.5)});
  const m = r.posted.at(-1);
  assert.equal(m.seq, 9);
  assert.equal(m.pts, ts);
  assert.deepEqual([m.pcm[0], m.pcm[1], m.pcm[478], m.pcm[479]], [0.5, -0.25, 0.5, -0.25]);
  assert.ok(closed, 'the AudioData is closed');
});

// ---- the playout itself, on a fake audio thread ----

function playout() {
  let Processor;
  const context = vm.createContext({
    sampleRate: 48000, currentTime: 0, currentFrame: 0, Float32Array, Math, Map, Infinity, Array, Object,
    AudioWorkletProcessor: class { constructor() { this.port = {postMessage() {}}; } },
    registerProcessor: (name, cls) => { Processor = cls; },
  });
  const src = vm.runInNewContext(script.split('const PLAYOUT = ')[1].split(';\nlet player')[0]);
  vm.runInContext(src, context);
  return {p: new Processor(), context};
}

// A seeded xorshift, and a Pareto-tailed delay like the Rust tests' netem shim.
function rng(seed) {
  let s = seed >>> 0 || 1;
  return () => { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; return s / 4294967296; };
}

// The sender's 997 Hz tone through a network (loss, jitter, reorder) with its clock `ppm` off, played for `secs`.
// `pairs`: frames sent two at a time every 10 ms, as a sound card hands them out. `lateMs`: the sender's timer, each
// send up to that late (uniformly, never before the one before it), `per` frames a send, `netMs` on the way. `ms`:
// the frames' length (start.audio.frame_ms), with the copies a sender puts in for it. `stalls`: a list of
// [from, to] µs in which nothing gets through, what was held back coming at the end in a burst, 50 µs apart.
// `watch(now, playout)` is called after each block. `lossFrom`: nothing lost before this many seconds; `evenMs`: up to
// that much more on the way, uniformly.
function play(secs, {ppm = 0, loss = 0, jitterMs = 0, seed = 7, red = false, pairs = false, lateMs = 0, per = 1,
                     netMs = 5, ms = 5, stalls = [], watch = () => {}, lossFrom = 0, evenMs = 0} = {}) {
  const {p, context} = playout();
  const rand = rng(seed), out = [], pending = [];
  let burst = 0, lost = 0;
  const post = data => p.port.onmessage({data});
  if (ms !== 5) post({frameMs: ms});
  const frames = ms * 48, us = ms * 1000, backs = ms <= 5 ? [2, 4] : ms <= 10 ? [1, 2] : [1];
  const sendEvery = us * (1 - ppm * 1e-6);      // the sender's frame, by our clock
  let nextSend = 0, seq = 0, sentAt = 0;
  for (let n = 0; n * 128 < secs * 48000; n++) {
    const now = n * 128 / 48000 * 1e6;
    while (nextSend <= now) {
      sentAt = lateMs ? Math.max(sentAt, nextSend + rand() * lateMs * 1000) : nextSend;
      for (let k = 0; k < per; k++) {
        if (rand() >= loss || sentAt < lossFrom * 1e6) {
          const u = rand(), pareto = (Math.pow(1 - u, -1 / 3) - 1.5) / 0.866;  // α 3, mean 0, sd 1
          const held = pairs && seq % 2 === 0 ? sendEvery : 0;  // the first of a pair waits for the second
          let at = sentAt + held + k * 30 + Math.max(0, netMs * 1000 + pareto * jitterMs * 1000);
          if (evenMs) at += rand() * evenMs * 1000;
          const stall = stalls.find(([from, to]) => at > from && sentAt < to);
          if (stall) {
            if (at < stall[1]) burst++;
            at = Math.max(at, stall[1] + netMs * 1000 + 50 * burst);
          } else burst = 0;
          pending.push({at, seq, pcm: tone(seq * frames, frames)});
        } else lost++;
        seq++;
      }
      nextSend += sendEvery * per;
    }
    pending.sort((a, b) => a.at - b.at);
    while (pending.length && pending[0].at <= now) {
      const d = pending.shift();
      context.currentTime = now / 1e6;
      post({seq: d.seq, pts: d.seq * us, pcm: d.pcm});
      // Its copies (of frames n−2 and n−4 with 5 ms frames), as luchd sends them.
      for (const back of red ? backs : []) {
        const s = d.seq - back;
        if (s >= 0) post({seq: s, pts: s * us, pcm: tone(s * frames, frames), back: back * us});
      }
    }
    context.currentTime = now / 1e6; context.currentFrame = n * 128;
    const l = new Float32Array(128), r = new Float32Array(128);
    p.process([], [[l, r]]);
    out.push(...l);
    watch(now, p.playout);
  }
  return {out, stats: p.playout.report(), lost};
}

function tone(from, n = 240) {
  const f = new Float32Array(n * 2);
  for (let i = 0; i < n; i++) f[i * 2] = f[i * 2 + 1] = Math.sin((from + i) * 2 * Math.PI * 997 / 48000) * 0.5;
  return f;
}

// luch-latency's tone detector in short: a sine fitted to every 1 ms; after a second of settling, a jump of its phase
// beyond the trend by 0.05 rad, or a dip of its level by 1 dB, is a discontinuity.
function crackles(x) {
  const w = 2 * Math.PI * 997 / 48000, B = 48;
  const first = x.findIndex(v => Math.abs(v) > 0.05);
  if (first < 0) return {events: ['no sound'], blocks: 0};
  const fits = [];
  for (let b = first + 48000; b + B <= x.length - 960; b += B) {
    let cc = 0, ss = 0, cs = 0, xc = 0, xs = 0;
    for (let i = b; i < b + B; i++) {
      const c = Math.cos(w * i), s = Math.sin(w * i);
      cc += c * c; ss += s * s; cs += c * s; xc += x[i] * c; xs += x[i] * s;
    }
    const det = cc * ss - cs * cs, a = (xc * ss - xs * cs) / det, bb = (xs * cc - xc * cs) / det;
    fits.push({amp: Math.hypot(a, bb), ph: Math.atan2(-bb, a)});
  }
  const events = [], wrap = d => d - 2 * Math.PI * Math.round(d / (2 * Math.PI));
  const steps = fits.slice(1).map((f, i) => wrap(f.ph - fits[i].ph));
  const med = [...steps].sort((a, b) => a - b)[steps.length >> 1];
  const amp = [...fits.map(f => f.amp)].sort((a, b) => a - b)[fits.length >> 1];
  steps.forEach((d, i) => { if (Math.abs(wrap(d - med)) > 0.05) events.push(`phase ${d.toFixed(3)} at ${i} ms`); });
  const worstPhase = steps.reduce((w, d) => Math.max(w, Math.abs(wrap(d - med))), 0);
  fits.forEach((f, i) => { if (20 * Math.log10(f.amp / amp) < -1) events.push(`dip at ${i} ms`); });
  // As luch-latency's: a click is a sample the tone's own course does not lead to (x[n+1] − 2cos(w)·x[n] + x[n−1]) by
  // more than −30 dB of the tone; a gap is the tone 20 dB down for 1 ms blocks, soft when no click is at its edges.
  // (A fade or a stretch moves the phase and the level without a click.) Times in ms from the sound's start.
  const c2 = 2 * Math.cos(w), clicks = [], gaps = [], ms = n => (n - first) / 48;
  for (let n = first + 48000; n < x.length - 961; n++) {
    if (Math.abs(x[n + 1] - c2 * x[n] + x[n - 1]) / amp > 0.03) {
      if (!clicks.length || ms(n) - clicks[clicks.length - 1] >= 10) clicks.push(ms(n));
    }
  }
  let from = null;
  for (let b = first + 48000; b + 48 <= x.length - 960; b += 48) {
    let e = 0;
    for (let i = b; i < b + 48; i++) e += x[i] * x[i];
    const quiet = Math.sqrt(e / 48) < amp / Math.SQRT2 * 0.1;
    if (quiet && from === null) from = b;
    if (!quiet && from !== null) {
      const at = ms(from), to = ms(b);
      gaps.push({at, ms: to - at, soft: !clicks.some(k => Math.abs(k - at) < 5 || Math.abs(k - to) < 5)});
      from = null;
    }
  }
  return {events, blocks: fits.length, worstPhase, clicks, gaps};
}

test('a steady network: the tone untouched, at a short wait', () => {
  const {out, stats} = play(5, {jitterMs: 0.5});
  const c = crackles(out);
  assert.deepEqual(c.events, [], JSON.stringify(stats));
  assert.ok(c.blocks > 3500);
  // The audio thread sees arrivals a block (2.7 ms) at a time: now and then one is a little late at the start. It is
  // waited for (the sound stretched a period, 10 to 15 ms), not dropped, and the regulator takes that up at 0.1 %: the
  // wait stays a period over the target for a few seconds. (Before, the packet was concealed and dropped.)
  assert.ok(stats.target_ms < 12 && stats.audio_ms_p50 < stats.target_ms + 15, JSON.stringify(stats));
  assert.ok(stats.plc <= 3, JSON.stringify(stats));
});

for (const ppm of [200, -200]) {
  test(`a bad network (1 % lost, 5 ms of jitter) and a clock ${ppm} ppm off: no crackle`, () => {
    const {out, stats} = play(30, {ppm, loss: 0.01, jitterMs: 5});
    const c = crackles(out);
    assert.deepEqual(c.events, [], JSON.stringify(stats));
    assert.ok(stats.plc > 20, JSON.stringify(stats));
    assert.ok(stats.dropped + stats.repeated > 20, `the drift was taken up: ${JSON.stringify(stats)}`);
    assert.equal(stats.resyncs, 0);
    assert.ok(stats.audio_ms_p99 < 40, JSON.stringify(stats));
  });
}

test('with copies, a lost frame is played from its copy: no crackle, and almost nothing concealed', () => {
  const plain = play(30, {loss: 0.02, jitterMs: 2});
  const {out, stats} = play(30, {loss: 0.02, jitterMs: 2, red: true});
  assert.deepEqual(crackles(out).events, [], JSON.stringify(stats));
  assert.equal(plain.stats.repaired, 0);
  // About 120 of 6000 lost: nearly all repaired; concealed (lost or late) twenty times less.
  assert.ok(stats.repaired > 100, JSON.stringify(stats));
  assert.ok(stats.plc * 20 < plain.stats.plc, `${JSON.stringify(stats)} ${JSON.stringify(plain.stats)}`);
  assert.ok(stats.target_ms > plain.stats.target_ms + 9, 'the wait covers the nearest copy while losses come');
});

// A network that starts losing while the sound plays, with a little Pareto jitter (luch-recv's
// a_copy_on_its_way_is_waited_for_when_losses_begin): the frames right behind a lost one are here before its turn,
// its copy a few ms after. The copy is waited for, not given up for a concealment and then dropped as late. Before,
// with 1 ms of it, 4 of 13 were played from their copies; now 12 (14 with 2 ms: late ones too), the wait p99 25 to 28 ms.
test('a copy on its way is waited for when losses begin', () => {
  for (const jitterMs of [1, 2]) {
    const net = {loss: 0.03, lossFrom: 5, jitterMs};
    const {out, stats, lost} = play(8, {...net, red: true});
    const line = `${jitterMs} ms: ${lost} lost, ${JSON.stringify(stats)}`;
    assert.ok(lost > 10, line);
    assert.ok(stats.repaired * 10 >= lost * 8, line);
    assert.equal(stats.underruns, 0, line);
    assert.ok(stats.audio_ms_p99 < 32, line);
    assert.deepEqual(crackles(out).events, [], line);
  }
});

// Copies on a network that loses nothing change nothing, but for a packet that comes after the one behind it: its
// copy may still come, so it is waited for (stretched) instead of concealed and then dropped as late.
test('copies on a network that loses nothing change nothing but a wait for a reordered packet', () => {
  for (const seed of [3, 7, 11]) {
    // The sender's timer late by up to 9 ms, a little jitter on the way, nothing lost.
    const net = {lateMs: 9, netMs: 0.3, jitterMs: 0.2, seed};
    const plain = play(20, net), red = play(20, {...net, red: true});
    const line = `seed ${seed}: ${JSON.stringify(plain.stats)} ${JSON.stringify(red.stats)}`;
    assert.equal(red.stats.repaired, 0, line);
    if (plain.stats.late === 0) {
      assert.equal(JSON.stringify(red.stats), JSON.stringify(plain.stats), line);
      assert.ok(red.out.every((v, i) => v === plain.out[i]), `${line}: the same sound`);
    } else {
      assert.equal(red.stats.late, 0, line);
      assert.equal(red.stats.stretched, plain.stats.late, line);
      assert.equal(red.stats.plc, plain.stats.plc, line);
      assert.deepEqual(crackles(red.out).events, [], line);
    }
  }
});

test('frames that come together are one arrival for the quantile, as late as the first of them', () => {
  // Four 5 ms frames a send every 20 ms, each send up to 9 ms late: the frames behind the first change nothing.
  const jitter = keep => {
    const {p, context} = playout(), rand = rng(5);
    let sent = 0;
    for (let n = 0; n < 500; n++) {
      sent = Math.max(sent, n * 20000 + rand() * 9000);
      for (let k = 0; k < 4; k++) {
        if (!keep(k)) continue;
        context.currentTime = (sent + 300 + 30 * k) / 1e6;
        p.port.onmessage({data: {seq: n * 4 + k, pts: (n * 4 + k) * 5000, pcm: tone(0)}});
      }
    }
    return p.playout.stats.jitter_ms;
  };
  const all = jitter(() => true), ends = jitter(k => k === 0 || k === 3);
  assert.ok(Math.abs(all - ends) < 0.01 && all > 22.4, `${all} ${ends}`);
});

test('PCM sent four frames at once, each send up to 9 ms late: nothing late, nothing concealed', () => {
  for (const seed of [3, 5, 7, 11, 13]) {
    const {out, stats} = play(30, {per: 4, lateMs: 9, netMs: 0.3, seed});
    const name = `seed ${seed}: ${JSON.stringify(stats)}`;
    assert.equal(stats.plc, 0, name);
    assert.equal(stats.late, 0, name);
    assert.equal(stats.underruns + stats.resyncs, 0, name);
    assert.deepEqual(crackles(out).events, [], name);
    assert.ok(stats.audio_ms_p99 < 33, name);
  }
});

test('a late packet that recurs is covered: concealed only until the regulator has reached the new wait', () => {
  // One packet a second 7 ms later than the rest, by hand on the fake audio thread: 30 concealed in 30 s before.
  const run = secs => {
    const {p, context} = playout(), rand = rng(17), pending = [];
    for (let s = 0; s * 5000 < secs * 1e6; s++)
      pending.push({at: s * 5000 + 2400 + rand() * 1000 + (s % 200 === 100 ? 7000 : 0), s});
    pending.sort((a, b) => a.at - b.at);
    for (let n = 0; n * 128 < secs * 48000; n++) {
      const now = n * 128 / 48000 * 1e6;
      context.currentTime = now / 1e6;
      while (pending.length && pending[0].at <= now) {
        const d = pending.shift();
        p.port.onmessage({data: {seq: d.s, pts: d.s * 5000, pcm: tone(d.s * 240)}});
      }
      context.currentFrame = n * 128;
      p.process([], [[new Float32Array(128), new Float32Array(128)]]);
    }
    return p.playout.report();
  };
  const early = run(15), all = run(30);
  assert.ok(all.plc <= 8 && all.plc === early.plc, `${JSON.stringify(early)} ${JSON.stringify(all)}`);
  // Its lateness is in every other half-second slot: in their 95th percentile, as NetEq's. A frame and 2 ms more.
  assert.ok(all.target_ms < 17, JSON.stringify(all));
});

// Stalls of 80 to 250 ms every 5 to 20 s until `secs`, seeded, as [from, to] µs: Wi-Fi as a Mac's was on real runs.
function stallsOf(secs, seed) {
  const rand = rng(seed), v = [];
  for (let t = 5e6 + 15e6 * rand(); t < secs * 1e6; t += 5e6 + 15e6 * rand()) v.push([t, t + 80e3 + 170e3 * rand()]);
  return v;
}

// A stall is stretched over (a period at a time) as long as the concealment lasts (90 ms), what comes after it played
// and the delay it added caught up by leaving periods out. Only a longer one runs the sound dry, faded. No click
// anywhere, every gap soft, and the wait stays low: the 30 ms cap, a frame, 2 ms (and the copies' wait). Before
// (December 2026), each stall's length was held for a minute: up to 250 ms of delay.
for (const [ms, red] of [[5, false], [5, true], [10, false], [20, false]]) {
  test(`${ms} ms packets${red ? ' with copies' : ''} through Wi-Fi that stalls: no click, a low wait`, () => {
    const st = stallsOf(90, 23), SECS = 120, len = s => s[1] - s[0];
    const dry = [];
    let runs = 0;
    const {out, stats} = play(SECS, {ms, red, netMs: 4, jitterMs: 0.25, ppm: 50, stalls: st, watch: (now, p) => {
      if (p.stats.underruns > runs) { runs = p.stats.underruns; dry.push(now); }
    }});
    const c = crackles(out), name = `${JSON.stringify(stats)} dry at ${dry} clicks ${c.clicks} gaps ${JSON.stringify(c.gaps)}`;
    assert.deepEqual(c.clicks, [], name);
    assert.ok(c.gaps.every(g => g.soft), name);
    // Dry only in a stall longer than the cap and the concealment.
    assert.ok(dry.every(t => st.some(s => len(s) > 100e3 && t > s[0] && t < s[1] + 50e3)), name);
    assert.equal(stats.resyncs, 0, name);
    assert.ok(stats.target_ms < 30 + ms + 2 + 1 + (red ? 20 : 0), name);
    assert.ok(stats.audio_ms_p50 < stats.target_ms + 10, name);
  });
}

test('a new stream (reset) starts the playout over', () => {
  const {p} = playout();
  p.port.onmessage({data: {seq: 5, pts: 1, pcm: tone(0)}});
  assert.equal(p.playout.queue.size, 1);
  p.port.onmessage({data: {reset: true}});
  assert.equal(p.playout.queue.size, 0);
});

test('the detector itself finds a single sample missing, 2 dB less for 5 ms, and tells a cut from a fade', () => {
  const x = [];
  for (let i = 0; i < 48000 * 3; i++) x.push(Math.sin(i * 2 * Math.PI * 997 / 48000) * 0.5);
  assert.deepEqual(crackles(x).events, []);
  const cut = [...x.slice(0, 96000), ...x.slice(96001)];
  assert.ok(crackles(cut).events.length >= 1, 'one sample gone');
  const dip = x.map((v, i) => i >= 100000 && i < 100240 ? v * 0.79 : v);
  assert.ok(crackles(dip).events.some(e => e.startsWith('dip')), 'a dip');
  assert.deepEqual(crackles(x).clicks, []);
  assert.equal(crackles(cut).clicks.length, 1, 'a sample gone is a click');
  assert.equal(crackles(dip).clicks.length, 1, 'so is a step of 2 dB (in and out within 10 ms: one)');
  // 20 ms cut out: a hard gap; 20 ms faded out and in over 5 ms each: a soft one, no click.
  const hole = x.map((v, i) => i >= 100000 && i < 100960 ? 0 : v);
  const g = crackles(hole);
  assert.ok(g.clicks.length === 2 && g.gaps.length === 1 && !g.gaps[0].soft, JSON.stringify(g.gaps));
  const ramp = i => Math.min(1, Math.max(0, Math.abs(i - 100720) - 480) / 240);
  const f = crackles(x.map((v, i) => v * ramp(i)));
  assert.ok(f.clicks.length === 0 && f.gaps.length === 1 && f.gaps[0].soft, JSON.stringify(f));
});

// Heavy loss, with and without jitter, frames sent in pairs: a lost frame with nothing after it here yet (the second
// of a pair) is a loss, not a wait. Never an underrun, never a step in phase: the time made up while the target grows
// is whole lags of the sound, not 5 ms frames. A dip is the fade of a concealment past 20 ms, five frames in a row.
for (const loss of [0.05, 0.1]) for (const jitterMs of [0, 10]) for (const red of [false, true]) {
  test(`${loss * 100} % lost, 5±${jitterMs} ms, copies ${red}: no stall, no step in phase`, () => {
    const {out, stats} = play(60, {ppm: 200, loss, jitterMs, red, pairs: true});
    const c = crackles(out);
    const name = `${JSON.stringify(stats)} worst ${c.worstPhase.toFixed(3)} rad, ${c.events.slice(0, 5)}`;
    assert.equal(stats.underruns, 0, name);
    assert.equal(stats.resyncs, 0, name);
    // No click, no gap. A wait for a packet that was lost (a stretch, then the loss concealed after all) moves the
    // phase by up to 0.08 rad over the splice's 2 ms: no step. (Before stretches, it moved less than 0.02 rad.)
    assert.deepEqual([c.clicks, c.gaps], [[], []], name);
    assert.ok(c.worstPhase < 0.1, name);
  });
}

// ---- packets longer than 5 ms (a Mac sends 20 ms Opus) ----

test('a 20 ms Opus packet goes to the playout whole, not its first 5 ms; PCM of any length too', async () => {
  const r = receiver();
  const decoders = [];
  r.context.window.AudioDecoder = r.context.AudioDecoder = class {
    constructor(o) { this.o = o; this.state = 'unconfigured'; decoders.push(this); }
    configure(c) { this.c = c; this.state = 'configured'; }
    decode(chunk) { this.chunk = chunk; }
  };
  r.run('reset()');
  r.run(`ctrl({t: 'start', audio: {codec: 'audio/opus', frame_ms: 20}})`);
  await r.run('playerLoading');
  await new Promise(done => setTimeout(done, 0));
  assert.deepEqual(r.posted.map(m => m.frameMs), [20], 'the playout is told the frames\' length');
  const head = new Uint8Array(24 + 19);
  head[0] = 2; head[1] = 2; head[19] = 19;
  r.run('media')(head);
  const pkt = new Uint8Array(24 + 10);
  pkt[0] = 2; pkt[11] = 9; pkt[15] = 0x10; pkt[19] = 10;
  r.run('media')(pkt);
  decoders[0].o.output({numberOfFrames: 960, numberOfChannels: 2, timestamp: decoders[0].chunk.timestamp,
    close() {}, copyTo: (dst, {planeIndex}) => dst.fill(planeIndex ? -0.25 : 0.5)});
  const m = r.posted.at(-1);
  assert.equal(m.pcm.length, 1920);
  assert.deepEqual([m.pcm[1918], m.pcm[1919]], [0.5, -0.25]);
  assert.equal(r.run('pcmOf')(new Uint8Array(1920)).length, 960, '10 ms of PCM');
});

for (const ms of [10, 20, 40]) {
  test(`${ms} ms packets on a little jitter, the clock 100 ppm off: the tone untouched, no longer a wait`, () => {
    const {out, stats} = play(10, {ms, ppm: 100, jitterMs: 1}), five = play(10, {ppm: 100, jitterMs: 1}).stats;
    const c = crackles(out), name = `${JSON.stringify(stats)} ${JSON.stringify(five)} ${c.events.slice(0, 5)}`;
    assert.deepEqual(c.events, [], name);
    assert.equal(stats.underruns + stats.resyncs, 0, name);
    // The audio thread sees arrivals a block (2.7 ms) at a time: now and then one is a little late at the start.
    assert.ok(stats.plc <= 3, name);
    // The wait of 5 ms packets on the same network: never a packet's length more.
    assert.ok(stats.target_ms < five.target_ms + 3, name);
  });

  test(`${ms} ms packets on a bad network (1 % lost, 5 ms of jitter): never dry, no step in phase`, () => {
    const {out, stats} = play(30, {ms, ppm: 200, loss: 0.01, jitterMs: 5});
    const c = crackles(out), name = `${JSON.stringify(stats)} worst ${c.worstPhase.toFixed(3)} ${c.events.slice(0, 5)}`;
    assert.equal(stats.underruns + stats.resyncs, 0, name);
    assert.ok(stats.plc > 0, name);
    // A dip is a concealment past 30 ms (one lost 40 ms packet, two 20 ms ones in a row) fading; a stretch moves
    // the phase smoothly. Neither is a click or a gap.
    assert.deepEqual([c.clicks, c.gaps], [[], []], name);
  });

  test(`${ms} ms packets, 2 % lost, with copies: played from the copies, no crackle`, () => {
    const plain = play(30, {ms, loss: 0.02, jitterMs: 2});
    const {out, stats} = play(30, {ms, loss: 0.02, jitterMs: 2, red: true});
    const c = crackles(out), name = `${JSON.stringify(stats)} ${JSON.stringify(plain.stats)} ${c.events.slice(0, 5)}`;
    // The first loss comes before the wait covers its copy: concealed, and the concealment may fade past 30 ms (a
    // dip), but with no click and no gap.
    assert.deepEqual([c.clicks, c.gaps], [[], []], name);
    assert.ok(stats.repaired > 30000 / ms * 0.01, name);
    assert.ok(stats.plc * 5 < plain.stats.plc, name);
    assert.equal(stats.underruns + stats.resyncs, 0, name);
  });
}
