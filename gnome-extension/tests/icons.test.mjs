// Which icon the extension draws: luch-parity's spec/icons.json (copied as icons_cases.json), as every platform.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync, existsSync} from 'node:fs';
import {tray, kind, rowIcon, WORDS, fileOf} from '../luch@toxblh.github.io/icons.js';

const spec = JSON.parse(readFileSync(new URL('./icons_cases.json', import.meta.url)));
const dir = new URL('../luch@toxblh.github.io/icons/', import.meta.url);

test('the tray mark for what is going on', () => {
    for (const c of spec.tray)
        assert.equal(tray(c.now), c.want, c.id);
});

test("a device's kind from its row", () => {
    for (const c of spec.kind)
        assert.equal(kind(c.row, c.role), c.want, c.id);
});

test("the icon at a row's start", () => {
    for (const c of spec.row)
        assert.equal(rowIcon(c.row), c.want, c.id);
});

test('the words are the spec\'s', () => {
    assert.deepEqual(WORDS, spec.words);
});

test('every id has its drawing in icons/', () => {
    for (const id of Object.values(spec.ids).flat())
        assert.ok(existsSync(new URL(fileOf(id), dir)), id);
});

test('the KDE widget decides with the same code, and has the drawings it names', () => {
    const plasmoid = new URL('../../packaging/plasmoid/contents/ui/', import.meta.url);
    assert.equal(readFileSync(new URL('icons.mjs', plasmoid), 'utf8'),
        readFileSync(new URL('../luch@toxblh.github.io/icons.js', import.meta.url), 'utf8'));
    const qml = readFileSync(new URL('main.qml', plasmoid), 'utf8');
    assert.match(qml, /import "icons.mjs" as Icons/);
    assert.doesNotMatch(qml, /luch-outline|kindIcon/);
    for (const id of [...spec.ids.tray, ...spec.ids.kind, 'state-showing'])
        assert.ok(existsSync(new URL(`icons/${fileOf(id)}`, plasmoid)), id);
});
