// The web receiver's raw PCM sound: the page lists what it plays, plays audio/pcm through an AudioWorklet when the
// computer sends it, and a frame that never came or a late one is a fade, never a click.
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
    addEventListener() {}, setInterval() {}, console: {warn() {}, error() {}}, Date,
  });
  vm.runInContext(script, context);
  Object.assign(context, {sent});
  vm.runInContext(`ws = {readyState: 1, send: s => sent.push(JSON.parse(s))};
    actx = {currentTime: 0, destination: {}, audioWorklet: {addModule: async () => {}}}`, context);
  const run = s => vm.runInContext(s, context);
  return {run, sent, posted, context};
}

// One 5 ms stereo frame of a 750 Hz tone from sample `from`, as the wire carries it: header (kind 2, `seq`) + S16LE.
function packet(seq, from) {
  const b = new Uint8Array(24 + 960), v = new DataView(b.buffer);
  b[0] = 2;
  v.setUint32(8, seq);
  v.setUint32(16, 960);
  for (let i = 0; i < 240; i++) {
    const x = Math.round(Math.sin((from + i) * 2 * Math.PI * 750 / 48000) * 20000);
    v.setInt16(24 + i * 4, x, true);
    v.setInt16(26 + i * 4, x, true);
  }
  return b;
}

// The biggest step from one sample of the left channel to the next, in frames joined one after another.
function biggestStep(frames) {
  const left = frames.flatMap(f => [...f].filter((_, i) => i % 2 === 0));
  let most = 0;
  for (let i = 1; i < left.length; i++) most = Math.max(most, Math.abs(left[i] - left[i - 1]));
  return most;
}

test('the hello lists the sound formats this browser plays, Opus first', () => {
  for (const [opts, want] of [[{}, ['audio/opus', 'audio/pcm']], [{worklet: false}, ['audio/opus']],
                              [{opus: false}, ['audio/pcm']]]) {
    const r = receiver(opts);
    r.run('reset()');
    assert.deepEqual([...r.sent.find(m => m.t === 'hello').audio], want, JSON.stringify(opts));
  }
});

test('PCM plays through the worklet once it is loaded, and a missing frame is faded over', async () => {
  const r = receiver();
  r.run('reset()');
  r.run(`ctrl({t: 'start', audio: {codec: 'audio/pcm', rate: 48000, channels: 2, frame_ms: 5}})`);
  r.context.p = packet;
  r.run('media(p(1, 0))');
  assert.equal(r.posted.length, 0, 'nothing before the worklet is there');
  await r.run('pcmLoading');
  assert.equal(r.run('pcmNode.opts.outputChannelCount[0]'), 2);
  r.run('media(p(2, 240)); media(p(3, 480))');
  assert.equal(r.posted.length, 2);
  assert.equal(Math.abs(r.posted[0][0]), 0, 'the first frame fades in');
  const toneStep = biggestStep([r.posted[1]]);
  assert.ok(toneStep > 0.05, `a tone: ${toneStep}`);
  // Frame 4 never came: frame 3 again backwards, fading out, then frame 5 fading in.
  r.run('media(p(5, 960))');
  assert.equal(r.posted.length, 4);
  assert.equal(r.posted[2].length, 480, 'the fade out is one frame');
  assert.equal(r.posted[2][0], r.posted[1][478], 'backwards it goes on from the last sample');
  const step = biggestStep(r.posted.slice(1));
  assert.ok(step <= toneStep * 1.25, `no click: ${step} against the tone's ${toneStep}`);
  // A late or repeated frame is dropped.
  r.run('media(p(5, 960)); media(p(4, 720))');
  assert.equal(r.posted.length, 4);
});

test('Opus stays the way it was when the computer sends Opus', () => {
  const r = receiver();
  r.run('reset()');
  r.run(`ctrl({t: 'start', audio: {codec: 'audio/opus'}})`);
  assert.equal(r.run('sound'), 'audio/opus');
  assert.equal(r.run('pcmLoading'), null, 'no worklet loaded');
});

// The worklet itself, on a fake audio thread: 128-sample blocks at 48 kHz.
function worklet() {
  let Processor;
  const context = vm.createContext({
    sampleRate: 48000,
    AudioWorkletProcessor: class { constructor() { this.port = {}; } },
    registerProcessor: (name, cls) => { Processor = cls; },
  });
  vm.runInContext(vm.runInContext(script.split('const PCM_WORKLET = ')[1].split(';\nlet pcmNode')[0], context), context);
  const p = new Processor();
  const feed = f => p.port.onmessage({data: f});
  const block = () => {
    const l = new Float32Array(128), r = new Float32Array(128);
    p.process([], [[l, r]]);
    return l;
  };
  return {p, feed, block};
}

const tone = (from, n = 240) => {
  const f = new Float32Array(n * 2);
  for (let i = 0; i < n; i++) f[i * 2] = f[i * 2 + 1] = Math.sin((from + i) * 2 * Math.PI * 750 / 48000) * 0.6;
  return f;
};

test('the worklet starts with 15 ms in, glides to silence when it runs dry and fades back in', () => {
  const w = worklet();
  w.feed(tone(0));
  w.feed(tone(240));
  assert.ok(w.block().every(x => x === 0), 'waits for 15 ms');
  w.feed(tone(480));
  const out = [];
  for (let i = 0; i < 8; i++) out.push(...w.block()); // 1024 samples: 720 of sound, then dry
  const steps = out.slice(1).map((x, i) => Math.abs(x - out[i]));
  const toneStep = 2 * Math.PI * 750 / 48000 * 0.6;
  assert.ok(Math.max(...steps) <= toneStep * 1.1, `no jump: ${Math.max(...steps)}`);
  assert.ok(Math.abs(out[1023]) < 1e-3, 'silent after running dry');
  assert.ok(Math.abs(out[719]) > 0.01 || Math.abs(out[718]) > 0.01, 'the sound went on to its end');
});

test('the worklet drops the oldest sound past 80 ms: a burst after a stall does not lag for good', () => {
  const w = worklet();
  for (let i = 0; i < 40; i++) w.feed(tone(i * 240)); // 200 ms at once
  assert.ok(w.p.queued <= 48000 * 0.08, `${w.p.queued} samples queued`);
  assert.ok(w.p.queued > 48000 * 0.07);
});
