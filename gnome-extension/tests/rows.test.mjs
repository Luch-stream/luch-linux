// A TV's row: a click shows the screen the way last picked for it, stops what it shows, or opens its options.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {sources, preferred, click, parsePicked, serializePicked, label, controls} from '../luch@toxblh.github.io/rows.js';

const luch = {canMirror: true};

test('a Luch receiver offers every way, a Miracast TV no sound only, an AirPlay speaker only sound', () => {
    assert.deepEqual(sources(luch), ['fast', 'monitor', 'window', 'virtual', 'audio']);
    assert.deepEqual(sources({canMirror: true, miracast: true}), ['fast', 'monitor', 'window', 'virtual']);
    assert.deepEqual(sources({airplay: true}), ['fast', 'monitor', 'window', 'audio']);
    assert.deepEqual(sources({airplay: true, screen: false}), ['audio']);
    assert.deepEqual(sources({canMirror: false}), []);
});

test('a click shows the screen the way last picked, or the first way when that one is not offered', () => {
    assert.deepEqual(click(luch, undefined), {do: 'mirror', source: 'fast'});
    assert.deepEqual(click(luch, 'window'), {do: 'mirror', source: 'window'});
    assert.equal(preferred({canMirror: true, miracast: true}, 'audio'), 'fast');
    assert.deepEqual(click({airplay: true, screen: false}, undefined), {do: 'mirror', source: 'audio'});
});

test('a click on a row that is shown stops it, or leaves the group; one that can join the group joins', () => {
    assert.deepEqual(click({...luch, mirroring: true}, 'fast'), {do: 'stop'});
    assert.deepEqual(click({...luch, mirroring: true, inGroup: true}, 'fast'), {do: 'leave'});
    assert.deepEqual(click({...luch, groupCandidate: true}, 'fast'), {do: 'join'});
});

test('a TV that only takes files opens its options', () => {
    assert.deepEqual(click({canMirror: false}, 'fast'), {do: 'open'});
});

test('the choices survive a session, and a broken file is no choice', () => {
    const m = new Map([['tv1', 'window'], ['airplay:x', 'audio']]);
    assert.deepEqual(parsePicked(serializePicked(m)), m);
    assert.equal(parsePicked('{nope').size, 0);
    assert.equal(parsePicked('{"a": 3}').size, 0);
});

test('a row says the TV, its model and what it does, then its volume and battery once they are known', () => {
    const tv = {levels: {text: '🔊 35% · 🔋 80%', volume: 35, muted: false, battery: 80, charging: false}};
    assert.equal(label('Living room TV', 'Projector', '', tv), 'Living room TV · Projector — 🔊 35% · 🔋 80%');
    assert.equal(label('Living room TV', '', 'Showing', {}), 'Living room TV · Showing');
    assert.equal(label('Living room TV', 'TV', '', undefined), 'Living room TV · TV');
    assert.equal(label('Living room TV', 'TV', '', {levels: {text: ''}}), 'Living room TV · TV');
});

test('what the TV shows follows its levels, and its controls are the ones luchd offers', () => {
    const show = {text: '▶ showing Film from Phone', buttons: [
        {do: 'pause', label: 'Pause'}, {do: 'skip', by: -10, label: 'Back 10 s'}, {do: 'volume', label: 'Louder'}, {do: 'seek', label: 'Start'},
        {do: 'stop'}]};
    assert.equal(label('Living room TV', 'TV', '', {levels: {text: '🔊 35%'}, show}),
        'Living room TV · TV — 🔊 35% · ▶ showing Film from Phone');
    assert.equal(label('Living room TV', '', '', {show}), 'Living room TV — ▶ showing Film from Phone');
    assert.deepEqual(controls({show}), [{label: 'Pause', do: 'pause', by: 0}, {label: 'Back 10 s', do: 'skip', by: -10}]);
    assert.deepEqual(controls({}), []);
    assert.deepEqual(controls({show: {text: 'x', buttons: 'stop'}}), []);
});
