// Asking another device for its screen (ask.js).
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {asked, sources} from '../luch@toxblh.github.io/ask.js';

test('the devices luchd found, none from an answer that is not a list', () => {
    const phone = {id: 'p', name: 'Phone', paired: true, hint: ''};
    assert.deepEqual(sources(JSON.stringify([phone, {id: 'x'}])), [phone]);
    assert.deepEqual(sources('null'), []);
    assert.deepEqual(sources('not json'), []);
});

test('every state luchd sends either waits, has failed or needs no words', () => {
    const of = state => asked('p', JSON.stringify({state, text: 'words'}));
    for (const s of ['connecting', 'asking', 'yes'])
        assert.deepEqual(of(s), {id: 'p', text: 'words', waiting: true, failed: false});
    for (const s of ['no', 'failed', 'no_receiver', 'not_started'])
        assert.deepEqual(of(s), {id: 'p', text: 'words', waiting: false, failed: true});
    for (const s of ['started', 'cancelled'])
        assert.deepEqual(of(s), {id: 'p', text: 'words', waiting: false, failed: false});
    const luchd = readFileSync(new URL('../../luchd/src/asker.rs', import.meta.url), 'utf8');
    for (const s of ['connecting', 'asking', 'yes', 'started', 'not_started', 'no', 'failed', 'no_receiver', 'cancelled'])
        assert.ok(luchd.includes(`"${s}"`), s);
});
