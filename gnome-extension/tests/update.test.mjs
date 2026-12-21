// "Update to 0.5.1": the menu item follows luchd's Update property, and the extension asks luchd only what it has.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import * as Update from '../luch@toxblh.github.io/update.js';
import {translator} from './gettext.mjs';

const t = Update.words(translator('en'));
const base = {current: '0.5.0', latest: '0.5.1', available: true, kind: 'release', can_install: true, state: 'idle',
    how: '', setcap: '', check: true};

test('a new release is offered, and the button does what this install allows', () => {
    assert.deepEqual(Update.item(base, t), {label: 'Update to 0.5.1', active: true, action: 'install'});
    const pkg = {...base, kind: 'package', can_install: false, how: 'Update it with the system'};
    assert.deepEqual(Update.item(pkg, t), {label: 'Update to 0.5.1…', active: true, action: 'how'});
    assert.equal(Update.item({...base, available: false}, t), null);
    assert.equal(Update.item(null, t), null);
});

test('while it updates the item says how far, and cannot be pressed again', () => {
    assert.deepEqual(Update.item({...base, state: 'downloading', percent: 40}, t),
        {label: 'Downloading 0.5.1… 40%', active: false});
    assert.equal(Update.item({...base, state: 'installing'}, t).active, false);
    assert.match(Update.item({...base, state: 'waiting'}, t).label, /starts when the show ends/);
    // Installed and restarting: the running luchd is still the old one, so "available" is still true.
    assert.equal(Update.item({...base, state: 'restarting'}, t).label, 'Restarting Luch…');
    assert.deepEqual(Update.item({...base, state: 'failed'}, t),
        {label: 'Update to 0.5.1 failed: try again', active: true, action: 'install'});
});

test('the JSON from an older luchd, or none, shows nothing', () => {
    assert.equal(Update.parse(''), null);
    assert.equal(Update.parse(null), null);
    assert.equal(Update.parse('not json'), null);
    assert.equal(Update.parse('"a string"'), null);
    assert.equal(Update.parse(JSON.stringify(base)).latest, '0.5.1');
});

test('every language has every word', () => {
    for (const lang of ['ru', 'uk']) {
        assert.deepEqual(Object.keys(Update.words(translator(lang))).sort(), Object.keys(t).sort(), lang);
        assert.notEqual(Update.words(translator(lang)).check, t.check, lang);
    }
});

test('the fast mode is allowed again through polkit, by the full path', () => {
    // Root's own file as it is, when there is no copy: by the full path. Never a file the user owns.
    assert.deepEqual(Update.setcapArgv('/usr/sbin/setcap', '/usr/local/libexec/luch/luch-kms', '', {exists: true}),
        ['pkexec', '/usr/sbin/setcap', 'cap_sys_admin+ep', '/usr/local/libexec/luch/luch-kms']);
    assert.equal(Update.setcapArgv('/usr/sbin/setcap', '/home/a/.local/bin/luch-kms', '', {exists: true}), null);
    assert.ok(Update.SETCAP.every(p => p.startsWith('/')));
    assert.equal(Update.softwareArgv('source'), null);
    assert.deepEqual(Update.softwareArgv('package'), ['gnome-software', '--mode=updates']);
});

test('the fast mode\'s permission goes to root\'s copy, made from the user\'s, never to the user\'s own file', () => {
    const argv = Update.setcapArgv('/usr/sbin/setcap', '/usr/local/libexec/luch/luch-kms', '/home/a/.local/bin/luch-kms',
        {fromThere: true});
    assert.deepEqual(argv, ['pkexec', '/bin/sh', '-c', Update.KMS_ROOT_SH, 'sh', '/home/a/.local/bin/luch-kms',
        '/usr/local/libexec/luch/luch-kms', '/usr/sbin/setcap']);
    const install = readFileSync(new URL('../../install.sh', import.meta.url), 'utf8');
    assert.ok(install.includes(`KMS_ROOT_SH='${Update.KMS_ROOT_SH}'`), 'the same lines as install.sh');
});

test('an older luchd that kept only setcap: root\'s copy from the user\'s luch-kms found here, never setcap on a file that is not there', () => {
    const v = '/var/lib/luch-kms/luch-kms';
    const mine = '/home/a/.local/bin/luch-kms';
    const viaRoot = from => ['pkexec', '/bin/sh', '-c', Update.KMS_ROOT_SH, 'sh', from, v, '/usr/sbin/setcap'];
    // Root's file was never made, luchd names no copy: the one found here.
    assert.deepEqual(Update.setcapArgv('/usr/sbin/setcap', v, '', {exists: false, copy: mine}), viaRoot(mine));
    // None found: nothing to run, the menu says to install again.
    assert.equal(Update.setcapArgv('/usr/sbin/setcap', v, '', {exists: false, copy: null}), null);
    assert.equal(Update.setcapArgv('/usr/sbin/setcap', v, undefined, {exists: false}), null);
    // Named but gone since: the one found here, else nothing.
    assert.deepEqual(Update.setcapArgv('/usr/sbin/setcap', v, '/gone/luch-kms', {fromThere: false, copy: mine}), viaRoot(mine));
    assert.equal(Update.setcapArgv('/usr/sbin/setcap', v, '/gone/luch-kms', {fromThere: false}), null);
    // Named and there: it wins over the one found here.
    assert.deepEqual(Update.setcapArgv('/usr/sbin/setcap', v, '/opt/luch-kms', {fromThere: true, copy: mine}),
        viaRoot('/opt/luch-kms'));
    // Root's file there and a copy found: made again from the copy, not the old file re-capped.
    assert.deepEqual(Update.setcapArgv('/usr/sbin/setcap', v, '', {exists: true, copy: mine}), viaRoot(mine));
    // Not one of root's places: never.
    assert.equal(Update.setcapArgv('/usr/sbin/setcap', '/tmp/luch-kms', '', {exists: true, copy: mine}), null);
    assert.equal(Update.setcapArgv('/usr/sbin/setcap', mine, mine, {exists: true, fromThere: true}), null);
    assert.ok(Update.KMS_ROOT_SH.includes(`case $2 in ${Update.ROOT_KMS.join('|')})`));
    for (const lang of ['en', 'ru', 'uk'])
        assert.match(Update.words(translator(lang)).setcapNoCopy, /install\.sh/, lang);
    assert.match(Update.words(translator('ru')).setcapNoCopy, /Луч/);
});

test('the property and the methods are the ones luchd serves', () => {
    const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');
    const luchd = readFileSync(new URL('../../luchd/src/main.rs', import.meta.url), 'utf8');
    const rs = readFileSync(new URL('../../luchd/src/update.rs', import.meta.url), 'utf8');
    assert.match(ext, /<property name="Update" type="s" access="read"\/>/);
    assert.match(ext, /<property name="UpdateCheck" type="b" access="readwrite"\/>/);
    assert.match(luchd, /async fn update\(&self\) -> String/);
    assert.match(luchd, /async fn update_check\(&self\) -> bool/);
    assert.match(luchd, /async fn set_update_check\(&self, on: bool\)/);
    // Every field the menu reads is one update.rs writes.
    for (const f of ['latest', 'available', 'can_install', 'state', 'percent', 'how', 'kind', 'setcap'])
        assert.match(rs, new RegExp(`"${f}":`), f);
    for (const s of ['downloading', 'installing', 'waiting', 'restarting', 'failed'])
        assert.match(luchd + rs, new RegExp(`"${s}"`), s);
});
