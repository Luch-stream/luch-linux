// "Receive on this computer": the switch reads luch-recv's user service and turns it on and off.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {UNIT, receiveState, stateArgv, toggleArgv} from '../luch@toxblh.github.io/receive.js';

test('the switch shows how the service stands, and is not there without it', () => {
    assert.equal(receiveState('LoadState=loaded\nActiveState=active\n'), true);
    assert.equal(receiveState('ActiveState=activating\nLoadState=loaded'), true);
    assert.equal(receiveState('LoadState=loaded\nActiveState=inactive\n'), false);
    assert.equal(receiveState('LoadState=loaded\nActiveState=failed\n'), false);
    assert.equal(receiveState('LoadState=not-found\nActiveState=inactive\n'), null);
    assert.equal(receiveState(''), null);
});

test('on starts it for this and every later login, off stops it for good', () => {
    assert.deepEqual(toggleArgv(true), ['systemctl', '--user', 'enable', '--now', UNIT]);
    assert.deepEqual(toggleArgv(false), ['systemctl', '--user', 'disable', '--now', UNIT]);
    assert.ok(stateArgv().includes(UNIT));
});

test('the unit the extension switches is the one contrib ships, and it runs luch-recv', () => {
    const unit = readFileSync(new URL(`../../contrib/${UNIT}`, import.meta.url), 'utf8');
    assert.match(unit, /^ExecStart=.*\/luch-recv$/m);
});
