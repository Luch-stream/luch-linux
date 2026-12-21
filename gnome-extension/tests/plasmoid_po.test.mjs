// The KDE widget's translations (packaging/plasmoid/translate/*.po, compiled into contents/locale/ as
// plasma_applet_toxblh.luch.panel, where Plasma looks for a widget's own): every text main.qml asks i18n() for and
// plain.mjs asks gettext for is in the template, every language has all of them with the same placeholders, and the
// shipped .mo files are those .po files.
// SPDX-License-Identifier: GPL-3.0-or-later
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync, existsSync} from 'node:fs';
import {languages, parsePo, parseMo, key, translator} from './gettext.mjs';

const PLASMOID = new URL('../../packaging/plasmoid/', import.meta.url);
const PO = new URL('translate/', PLASMOID);
const UI = new URL('contents/ui/', PLASMOID);
const read = url => readFileSync(url, 'utf8');
const meta = JSON.parse(read(new URL('metadata.json', PLASMOID)));
const DOMAIN = `plasma_applet_${meta.KPlugin.Id}`;
const LIT = String.raw`("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')`;
const lit = s => new Function(`return ${s};`)();

function asked() {
    const found = new Set();
    const qml = read(new URL('main.qml', UI));
    for (const m of qml.matchAll(new RegExp(String.raw`\bi18n\(\s*${LIT}`, 'g')))
        found.add(lit(m[1]));
    for (const m of qml.matchAll(new RegExp(String.raw`\bi18nc\(\s*${LIT}\s*,\s*${LIT}`, 'g')))
        found.add(key(lit(m[1]), lit(m[2])));
    const plain = read(new URL('plain.mjs', UI));
    for (const m of plain.matchAll(new RegExp(String.raw`(?<![\w.$])_\(\s*${LIT}\s*\)`, 'g')))
        found.add(lit(m[1]));
    for (const m of plain.matchAll(new RegExp(String.raw`\bpgettext\(\s*${LIT}\s*,\s*${LIT}\s*\)`, 'g')))
        found.add(key(lit(m[1]), lit(m[2])));
    return found;
}

const pot = parsePo(read(new URL('template.pot', PO))).filter(e => e.id !== '');
const placeholders = s => [...s.matchAll(/%\d|\{\w+\}/g)].map(m => m[0]).sort().join(' ');

test('the widget has no words of its own outside i18n()', () => {
    const qml = read(new URL('main.qml', UI));
    assert.doesNotMatch(qml, /\btr\(/);
    assert.doesNotMatch(qml, /[а-яіїєґ]/i);
});

test('the widget\'s template holds what it asks for, nothing more (run `make po` after changing a text)', () => {
    assert.deepEqual([...asked()].sort(), pot.map(e => key(e.ctx, e.id)).sort());
});

test('every language of the widget has every text, translated, with the same placeholders', () => {
    const langs = languages(PO);
    assert.deepEqual(langs, ['ru', 'uk']);
    assert.deepEqual(read(new URL('LINGUAS', PO)).split(/\s+/).filter(Boolean).sort(), langs);
    for (const lang of langs) {
        const entries = new Map(parsePo(read(new URL(`${lang}.po`, PO))).filter(e => e.id !== '')
            .map(e => [key(e.ctx, e.id), e]));
        assert.deepEqual([...entries.keys()].sort(), pot.map(e => key(e.ctx, e.id)).sort(), lang);
        for (const [k, e] of entries) {
            assert.ok(!e.flags.includes('fuzzy') && e.strs[0], `${lang}: ${k}`);
            assert.equal(placeholders(e.strs[0]), placeholders(e.id), `${lang}: placeholders of ${k}`);
        }
    }
});

test('the widget\'s shipped .mo files are its .po files', () => {
    for (const lang of languages(PO)) {
        const mo = new URL(`contents/locale/${lang}/LC_MESSAGES/${DOMAIN}.mo`, PLASMOID);
        assert.ok(existsSync(mo), `${lang}: run \`make po\``);
        const compiled = parseMo(readFileSync(mo));
        const po = parsePo(read(new URL(`${lang}.po`, PO)));
        assert.equal(compiled.size, po.length, `${lang}: run \`make po\``);
        for (const e of po.filter(e => e.id !== ''))
            assert.deepEqual(compiled.get(key(e.ctx, e.id)), e.strs, `${lang}: ${e.id}, run \`make po\``);
    }
});

test('the widget\'s plain words are the GNOME menu\'s', () => {
    for (const lang of languages(PO)) {
        const widget = translator(lang, PO), menu = translator(lang);
        for (const e of pot.filter(e => e.ctx !== undefined || /\{step\}|systemctl|Android 9/.test(e.id)))
            assert.equal(widget.pgettext(e.ctx, e.id), menu.pgettext(e.ctx, e.id), `${lang}: ${e.id}`);
    }
});
