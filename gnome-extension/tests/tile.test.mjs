// The tile in GNOME's quick settings decides as Phosh's does: the cases both read (phosh-plugin/tests/tile-cases.json).
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {tileTarget, tileLabel} from '../luch@toxblh.github.io/rows.js';

const {cases} = JSON.parse(readFileSync(new URL('../../phosh-plugin/tests/tile-cases.json', import.meta.url), 'utf8'));
const receivers = n => n === 0 ? 'No receivers' : `${n} receiver${n === 1 ? '' : 's'}`;
const noDaemon = 'Luch’s service is not running';

for (const c of cases) {
    test(c.name, () => {
        // As luchd's Receivers() gives them, as the extension keeps them.
        const rows = c.rows.map(r => [r.id, r.name, '', '192.168.1.2', 'wlan0', 7777, false, r.mirroring]);
        const devices = new Map((c.devices ?? []).map(d => [d.id, d]));
        // GNOME draws the menu with the service's absence as its note.
        const note = c.daemon ? c.note : noDaemon;
        assert.equal(rows.some(r => r[7]), c.active);
        assert.equal(tileLabel(rows, note, receivers), c.label);
        assert.equal(tileTarget(rows, devices, c.last)?.[0] ?? null, c.target);
    });
}

test('every case is read', () => {
    assert.ok(cases.length >= 10);
});

test('every method the Phosh tile calls is one luchd serves', () => {
    const tile = readFileSync(new URL('../../phosh-plugin/src/luch-quick-setting.c', import.meta.url), 'utf8');
    const luchd = readFileSync(new URL('../../luchd/src/main.rs', import.meta.url), 'utf8');
    const methods = [...tile.matchAll(/(?:call_luchd \(s|g_dbus_proxy_call \([^,]+), "(\w+)"/g)].map(m => m[1]);
    assert.ok(['Receivers', 'Devices', 'Sources', 'Mirror', 'StopMirror', 'Refresh', 'RefreshLevels']
        .every(m => methods.includes(m)), methods.join());
    for (const m of methods) {
        const snake = m.replace(/[A-Z]/g, (c, i) => (i ? '_' : '') + c.toLowerCase());
        assert.match(luchd, new RegExp(`async fn ${snake}\\(`), m);
    }
});
