// The extension's translations (po/*.po, compiled into locale/): every text the code asks gettext for is in the
// template, every language has all of them with the same placeholders, the shipped .mo files are those .po files, and
// every word the menu uses exists in English.
// SPDX-License-Identifier: GPL-3.0-or-later
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync, readdirSync, existsSync} from 'node:fs';
import {PO_DIR, EXT_DIR, DOMAIN, languages, parsePo, parseMo, key, translator} from './gettext.mjs';
import {words} from '../luch@toxblh.github.io/words.js';
import * as Group from '../luch@toxblh.github.io/group.js';
import * as Update from '../luch@toxblh.github.io/update.js';

const read = url => readFileSync(url, 'utf8');
const sources = readdirSync(EXT_DIR).filter(f => f.endsWith('.js')).map(f => read(new URL(f, EXT_DIR)));
const LIT = String.raw`('(?:[^'\\]|\\.)*'|"(?:[^"\\]|\\.)*")`;
const lit = s => new Function(`return ${s};`)();

/** What the code asks gettext for: keys (context EOT text), as xgettext -k_ -kngettext:1,2 -kpgettext:1c,2 finds. */
function asked() {
    const found = new Set();
    for (const src of sources) {
        for (const m of src.matchAll(new RegExp(String.raw`(?<![\w.$])_\(\s*${LIT}\s*\)`, 'g')))
            found.add(lit(m[1]));
        for (const m of src.matchAll(new RegExp(String.raw`\bpgettext\(\s*${LIT}\s*,\s*${LIT}\s*\)`, 'g')))
            found.add(key(lit(m[1]), lit(m[2])));
        for (const m of src.matchAll(new RegExp(String.raw`\bngettext\(\s*${LIT}\s*,`, 'g')))
            found.add(lit(m[1]));
    }
    return found;
}

const pot = parsePo(read(new URL(`${DOMAIN}.pot`, PO_DIR))).filter(e => e.id !== '');
const placeholders = s => [...s.matchAll(/%%|%[sd]|\{\w+\}/g)].map(m => m[0]).sort().join(' ');

test('the template holds what the code asks for, nothing more (run `make po` after changing a text)', () => {
    assert.deepEqual([...asked()].sort(), pot.map(e => key(e.ctx, e.id)).sort());
});

test('every language has every text, translated, with the same placeholders', () => {
    const langs = languages();
    assert.deepEqual(langs, ['ru', 'uk']);
    assert.deepEqual(read(new URL('LINGUAS', PO_DIR)).split(/\s+/).filter(Boolean).sort(), langs);
    for (const lang of langs) {
        const po = parsePo(read(new URL(`${lang}.po`, PO_DIR)));
        const header = po.find(e => e.id === '').strs[0];
        assert.match(header, /charset=UTF-8/, lang);
        assert.match(header, /Plural-Forms: nplurals=3;/, lang);
        const entries = new Map(po.filter(e => e.id !== '').map(e => [key(e.ctx, e.id), e]));
        assert.deepEqual([...entries.keys()].sort(), pot.map(e => key(e.ctx, e.id)).sort(), lang);
        for (const [k, e] of entries) {
            assert.ok(!e.flags.includes('fuzzy'), `${lang}: fuzzy ${k}`);
            assert.equal(e.strs.length, e.plural === undefined ? 1 : 3, `${lang}: forms of ${k}`);
            for (const s of e.strs) {
                assert.ok(s, `${lang}: untranslated ${k}`);
                assert.equal(placeholders(s), placeholders(e.plural ?? e.id), `${lang}: placeholders of ${k}`);
            }
        }
    }
});

test('the shipped .mo files are the .po files, where GNOME Shell looks for them', () => {
    const meta = JSON.parse(read(new URL('metadata.json', EXT_DIR)));
    assert.equal(meta['gettext-domain'], DOMAIN);
    for (const lang of languages()) {
        const mo = new URL(`locale/${lang}/LC_MESSAGES/${DOMAIN}.mo`, EXT_DIR);
        assert.ok(existsSync(mo), `${lang}: run \`make po\``);
        const compiled = parseMo(readFileSync(mo));
        const po = parsePo(read(new URL(`${lang}.po`, PO_DIR)));
        assert.equal(compiled.size, po.length, `${lang}: run \`make po\``);
        for (const e of po) {
            const k = key(e.ctx, e.id) + (e.plural === undefined ? '' : `\0${e.plural}`);
            const strs = e.id === '' ? null : e.strs;
            assert.ok(compiled.has(k), `${lang}: ${k} is not in the .mo, run \`make po\``);
            if (strs)
                assert.deepEqual(compiled.get(k), strs, `${lang}: ${k}`);
        }
    }
});

test('every word the menu uses is there, in every language', () => {
    const ext = read(new URL('extension.js', EXT_DIR));
    for (const lang of ['en', ...languages()]) {
        const tr = translator(lang);
        for (const [name, table] of [['T', words(tr)], ['G', Group.words(tr, lang)], ['U', Update.words(tr)]]) {
            const used = new Set([...ext.matchAll(new RegExp(String.raw`(?<![\w.])${name}\.(\w+)`, 'g'))].map(m => m[1]));
            assert.ok(used.size > 0, name);
            for (const k of used)
                assert.ok(k in table, `${lang}: ${name}.${k}`);
        }
    }
});
