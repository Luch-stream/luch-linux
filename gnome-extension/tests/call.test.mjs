// The call card's logic: which call it shows, its buttons, its words, the timer.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import * as Call from '../luch@toxblh.github.io/call.js';

const W = Call.words('en');
const row = (o) => ({phone: 'p1', phone_name: 'Pixel 8', id: '7', state: 'ringing', number: '+15550100', name: 'Alice', ...o});

test('no call, no card; nonsense, no card', () => {
    assert.equal(Call.view('[]', new Call.Talk(), 0, W), null);
    assert.equal(Call.view('not json', new Call.Talk(), 0, W), null);
    assert.equal(Call.view(JSON.stringify([row({state: 'ended'})]), new Call.Talk(), 0, W), null);
});

test('ringing: the name, the number under it, Decline and Answer', () => {
    const v = Call.view(JSON.stringify([row({line: 'SIM 1', voice: 'hfp'})]), new Call.Talk(), 0, W);
    assert.equal(v.who, 'Alice');
    assert.equal(v.second, '+15550100');
    assert.equal(v.status, 'Incoming call');
    assert.deepEqual(v.buttons, ['decline', 'answer']);
    assert.equal(v.where, 'on Pixel 8, SIM 1');
    assert.equal(v.voice, 'Voice here');
});

test('a withheld number is an unknown caller, and a number alone stands for the name', () => {
    assert.equal(Call.view(JSON.stringify([row({name: undefined, number: undefined})]), new Call.Talk(), 0, W).who,
        'Unknown caller');
    const v = Call.view(JSON.stringify([row({name: undefined})]), new Call.Talk(), 0, W);
    assert.equal(v.who, '+15550100');
    assert.equal(v.second, '');
});

test('in a call: Mute, Keypad, Hang up, and the time talked from when it was first seen active', () => {
    const t = new Call.Talk();
    const json = JSON.stringify([row({state: 'active', voice: 'phone'})]);
    assert.equal(Call.view(json, t, 1000, W).status, '0:00');
    const v = Call.view(json, t, 1000 + 75_000, W);
    assert.equal(v.status, '1:15');
    assert.deepEqual(v.buttons, ['mute', 'keypad', 'hangup']);
    assert.equal(v.voice, 'Voice on the phone');
    assert.equal(Call.clock(3725), '1:02:05');
});

test('a second call ringing comes first, the other is counted', () => {
    const v = Call.view(JSON.stringify([row({state: 'active', id: '1'}), row({id: '2', name: 'Bob'})]),
        new Call.Talk(), 0, W);
    assert.equal(v.id, '2');
    assert.equal(v.who, 'Bob');
    assert.equal(v.more, 'and 1 more');
});

test('a call that ended forgets its timer', () => {
    const t = new Call.Talk();
    Call.view(JSON.stringify([row({state: 'active'})]), t, 0, W);
    Call.view('[]', t, 5000, W);
    assert.equal(t.since.size, 0);
});

test('the words are there in every language', () => {
    for (const l of ['en', 'ru', 'uk'])
        for (const k of Object.keys(Call.words('en')))
            assert.ok(Call.words(l)[k], `${l} ${k}`);
    assert.equal(Call.words('xx'), Call.words('en'));
});
