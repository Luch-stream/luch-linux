// "Search Miracast screens" and the rows that only may be screens.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {canSearch, searchLabel, possibleApart} from '../luch@toxblh.github.io/miracast.js';

const T = {miracastSearch: 'Search Miracast screens', miracastSearching: 'Searching for Miracast screens…'};

test('the search is offered where this computer can search, whatever the list holds', () => {
    assert.equal(canSearch({caps: {find: 'NetworkManager'}}), true);
    assert.equal(canSearch({caps: {find: null, reasons: ['no P2P in the driver']}}), false);
    assert.equal(canSearch(undefined), false); // an older luchd
});

test('it says when luchd searches, by itself or asked', () => {
    assert.equal(searchLabel({state: 'searching'}, false, T), T.miracastSearching);
    assert.equal(searchLabel({state: 'waiting', next_s: 30}, true, T), T.miracastSearching);
    assert.equal(searchLabel({state: 'idle'}, false, T), T.miracastSearch);
    assert.equal(searchLabel(null, false, T), T.miracastSearch);
});

test('a possible screen is listed apart, the rest keep their order', () => {
    const rows = [['cast:1', 'Kitchen'], ['miracast:02:00:00:00:00:88', 'Strict TV'], ['dlna:2', 'Bedroom']];
    const devices = new Map([['miracast:02:00:00:00:00:88', {possible: true}], ['cast:1', {}]]);
    assert.deepEqual(possibleApart(rows, devices), {
        rows: [['cast:1', 'Kitchen'], ['dlna:2', 'Bedroom']],
        possible: [['miracast:02:00:00:00:00:88', 'Strict TV']],
    });
});
