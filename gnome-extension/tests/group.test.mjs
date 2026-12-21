// Showing on several TVs: the dialog's ready choices become the right MirrorGroup call, and a playing group reads in
// plain words with Remove and Add.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import * as G from '../luch@toxblh.github.io/group.js';
import {translator} from './gettext.mjs';

const en = G.words(translator('en'), 'en'), ru = G.words(translator('ru'), 'ru'), uk = G.words(translator('uk'), 'uk');
const tvs = [['a1', 'Living room'], ['b2', 'Kitchen'], ['c3', 'Bedroom']];

test('receivers with Luch and AirPlay devices can play together, other TVs not', () => {
    const rows = [['a1', 'Living room'], ['cast:1c4f', 'Chromecast'], ['dlna:5f1c', 'Old TV'],
        ['web-3f0c', 'Web'], ['b2', 'Kitchen'], ['airplay:a28cc9004060', 'HomePod']];
    assert.deepEqual(G.candidates(rows), [['a1', 'Living room'], ['b2', 'Kitchen'],
        ['airplay:a28cc9004060', 'HomePod']]);
    // AirPlay devices alone start one too: their sound, this computer leading them.
    assert.ok(G.startable([['a1', 'Living room'], ['airplay:a28cc9004060', 'HomePod']]));
    assert.ok(G.startable([['airplay:a28cc9004060', 'HomePod'], ['airplay:0011223344aa', 'Kitchen speaker']]));
    assert.ok(!G.startable([['a1', 'Living room']]));
});

const withAirPlay = [['airplay:a28cc9004060', 'HomePod'], ...tvs];

test('an AirPlay device is a speaker in every choice, and a TV with Luch leads', () => {
    const c = new G.Choice(withAirPlay, en);
    assert.deepEqual(c.result(), {ids: ['a1', 'airplay:a28cc9004060', 'b2', 'c3'],
        roles: ['both', 'audio', 'both', 'both'], source: 'fast', mode: 'watch'});
    c.setPreset('music');
    assert.deepEqual(c.result().roles, ['audio', 'audio', 'audio', 'audio']);
    c.setPreset('split');
    // It cannot take the picture.
    assert.deepEqual(c.view().rows.map(r => r.picture), [false, true, false, false]);
    c.setPicture('airplay:a28cc9004060');
    assert.deepEqual(c.result(), {ids: ['a1', 'airplay:a28cc9004060', 'b2', 'c3'],
        roles: ['video', 'audio', 'audio', 'audio'], source: 'fast', mode: 'interactive'});
    // Only AirPlay devices ticked: no TV to lead them.
    const two = new G.Choice([...withAirPlay, ['airplay:0011223344aa', 'Kitchen speaker']], en);
    for (const id of ['a1', 'b2', 'c3'])
        two.tick(id, false);
    assert.equal(two.view().error, en.tickLuch);
    assert.equal(two.result(), null);
    // As music in every room they play this computer's sound by themselves.
    two.setPreset('music');
    assert.deepEqual(two.result(), {ids: ['airplay:a28cc9004060', 'airplay:0011223344aa'],
        roles: ['audio', 'audio'], source: 'audio', mode: 'watch'});
});

test('an AirPlay device can be added to a playing group, and removed as its sound', () => {
    const g = {...group, members: [...group.members,
        {id: 'airplay:a28cc9004060', name: 'HomePod', role: 'audio', present: true, need_ms: 300, offset_ms: 0}]};
    assert.deepEqual(G.addable([...withAirPlay, ['airplay:0011223344aa', 'Kitchen speaker']], group),
        [['airplay:a28cc9004060', 'HomePod'], ['c3', 'Bedroom'], ['airplay:0011223344aa', 'Kitchen speaker']]);
    assert.deepEqual(G.removals(g, en).at(-1), ['airplay:a28cc9004060', 'Remove HomePod (sound)']);
});

test('every TV is ticked to begin with, and this screen goes to all of them, in step', () => {
    const c = new G.Choice(tvs, en);
    assert.deepEqual(c.result(), {ids: ['a1', 'b2', 'c3'], roles: ['both', 'both', 'both'], source: 'fast',
        mode: 'watch'});
    assert.deepEqual(c.view().rows.map(r => r.picture), [null, null, null], 'no roles shown');
});

test('music in every room: sound only, every TV a speaker, always in step', () => {
    const c = new G.Choice(tvs, en);
    c.setPreset('music');
    c.setTiming('interactive');
    assert.deepEqual(c.result(), {ids: ['a1', 'b2', 'c3'], roles: ['audio', 'audio', 'audio'],
        source: 'audio', mode: 'watch'});
    assert.equal(c.view().timing, null, 'no timing to choose');
});

test('screen here, sound there: the chosen TV leads with the picture, the others are its speakers', () => {
    const c = new G.Choice(tvs, en);
    c.setPreset('split');
    assert.deepEqual(c.view().rows.map(r => r.picture), [true, false, false]);
    c.setPicture('c3');
    assert.deepEqual(c.result(), {ids: ['c3', 'a1', 'b2'], roles: ['video', 'audio', 'audio'], source: 'fast',
        mode: 'interactive'});
    // Its TV unticked: the first one still ticked takes the picture.
    c.tick('c3', false);
    assert.deepEqual(c.result().ids, ['a1', 'b2']);
    assert.equal(c.result().roles[0], 'video');
});

test('one TV is not a group: Show waits for a second one', () => {
    const c = new G.Choice(tvs, ru);
    c.tick('b2', false);
    c.tick('c3', false);
    assert.equal(c.view().ok, false);
    assert.equal(c.view().error, ru.tickTwo);
    assert.equal(c.result(), null);
    c.tick('c3', true);
    assert.ok(c.view().ok);
});

test('the timing under More options changes the screen choices, not their defaults', () => {
    const c = new G.Choice(tvs, en);
    assert.equal(c.view().timing, 'watch');
    c.setTiming('interactive');
    assert.equal(c.result().mode, 'interactive');
    c.setPreset('split');
    assert.equal(c.result().mode, 'interactive');
});

const group = {id: 'g', mode: 'watch', d_video_ms: 240, d_audio_ms: 240, sound_only: false, members: [
    {id: 'a1', name: 'Living room', role: 'both', present: true},
    {id: 'b2', name: 'Kitchen', role: 'audio', present: true}]};

test('a playing group in plain words: who, how far behind, Remove and Add', () => {
    assert.equal(G.title(group, en), 'Together: Living room, Kitchen');
    assert.equal(G.delayLine(group, en), 'All in step, 0.24 s behind this screen');
    assert.equal(G.delayLine(group, ru), 'Все в такт, отстают от экрана на 0,24 с');
    assert.equal(G.delayLine(group, uk), 'Усі в такт, відстають від екрана на 0,24 с');
    assert.equal(G.delayLine({...group, d_audio_ms: 0}, en), en.starting);
    assert.equal(G.delayLine({...group, mode: 'interactive', d_video_ms: 0, d_audio_ms: 2}, en),
        'Picture and sound right away');
    assert.equal(G.delayLine({...group, mode: 'interactive', d_video_ms: 0, d_audio_ms: 34}, en),
        'Picture right away, sound waits 30 ms for it');
    assert.deepEqual(G.removals(group, en), [['a1', 'Remove Living room (picture and sound)'],
        ['b2', 'Remove Kitchen (sound)']]);
    assert.deepEqual(G.addable([...tvs, ['dlna:x', 'Old TV']], group), [['c3', 'Bedroom']]);
});

test('the group is read from Stats, and the menu is built again only when its members change', () => {
    assert.equal(G.groupOf('{}'), null);
    assert.equal(G.groupOf('not json'), null);
    const g = G.groupOf(JSON.stringify({est_ms: 20, group}));
    assert.equal(g.members.length, 2);
    assert.ok(G.sameMembers(g, {...group, d_audio_ms: 260}));
    assert.ok(!G.sameMembers(g, {...group, members: group.members.slice(1)}));
    assert.ok(!G.sameMembers(g, null));
    assert.ok(G.sameMembers(null, null));
});

test('the words are the same set in every language, without jargon', () => {
    const keys = t => Object.keys(t).sort();
    for (const t of [ru, uk]) {
        assert.deepEqual(keys(t), keys(en));
        assert.deepEqual(keys(t.presets), keys(en.presets));
        assert.deepEqual(keys(t.timings), keys(en.timings));
        assert.deepEqual(keys(t.role), keys(en.role));
    }
    for (const t of [ru, uk, en]) {
        const texts = v => typeof v === 'string' ? [v]
            : typeof v === 'function' ? [v.name === 'together' ? v(['X']) : v('X', 'Y')]
                : Object.values(v).flatMap(texts);
        const all = texts(t).join(' ');
        assert.doesNotMatch(all, /\brole\b|interactive|watch\b|group|sync|latency|codec|кодек|групп|груп|синхрон/i);
    }
});

test('the methods the menu calls for groups are luchd’s, with the arguments it takes', () => {
    const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');
    const luchd = readFileSync(new URL('../../luchd/src/main.rs', import.meta.url), 'utf8');
    for (const m of ['MirrorGroup', 'AddToGroup', 'RemoveFromGroup'])
        assert.match(ext, new RegExp(`<method name="${m}">`));
    assert.match(luchd, /async fn add_to_group\(\s*&self,\s*member: String,\s*id: String,\s*role: String,/);
    assert.match(luchd, /async fn remove_from_group\(\s*&self,\s*id: String,/);
});
