// gettext in node for the tests: the .po files of ../po read as GNOME Shell reads their compiled locale/*.mo, and the
// .mo files themselves, to check they hold the same.
// SPDX-License-Identifier: GPL-3.0-or-later
import {readFileSync, readdirSync} from 'node:fs';

export const PO_DIR = new URL('../po/', import.meta.url);
export const EXT_DIR = new URL('../luch@toxblh.github.io/', import.meta.url);
export const DOMAIN = 'luch@toxblh.github.io';

/** The languages there are .po files for. */
export function languages(dir = PO_DIR) {
    return readdirSync(dir).filter(f => f.endsWith('.po')).map(f => f.slice(0, -3)).sort();
}

function unquote(s) {
    return JSON.parse(s.replace(/\\(?!["\\nt])/g, '\\\\'));
}

/** A .po file's entries, one per block between empty lines: [{ctx, id, plural, strs: [..], flags: [..]}]; the
 * header is the one with id ''. */
export function parsePo(text) {
    const entries = [];
    for (const block of text.split(/\n\s*\n/)) {
        const e = {strs: [], flags: []};
        let field = null;
        for (const raw of block.split('\n')) {
            const line = raw.trim();
            let m;
            if (line === '' || (line.startsWith('#') && !line.startsWith('#,')))
                continue;
            if (line.startsWith('#,'))
                e.flags.push(...line.slice(2).split(',').map(f => f.trim()));
            else if ((m = line.match(/^(msgctxt|msgid_plural|msgid|msgstr)(?:\[(\d+)\])?\s+(".*")$/))) {
                const v = unquote(m[3]);
                field = m[1] === 'msgctxt' ? 'ctx' : m[1] === 'msgid' ? 'id' : m[1] === 'msgid_plural' ? 'plural'
                    : Number(m[2] ?? 0);
                if (typeof field === 'number') e.strs[field] = v; else e[field] = v;
            } else if (line.startsWith('"') && field !== null) {
                if (typeof field === 'number') e.strs[field] += unquote(line); else e[field] += unquote(line);
            } else
                throw new Error(`cannot read the .po line: ${raw}`);
        }
        if (e.id !== undefined)
            entries.push(e);
    }
    return entries;
}

/** A .mo file's entries: Map of key (context EOT id) to [id, plural?, strs]. */
export function parseMo(buf) {
    const le = buf.readUInt32LE(0) === 0x950412de;
    const u32 = o => le ? buf.readUInt32LE(o) : buf.readUInt32BE(o);
    const n = u32(8), orig = u32(12), trans = u32(16);
    const str = (table, i) => buf.subarray(u32(table + i * 8 + 4), u32(table + i * 8 + 4) + u32(table + i * 8))
        .toString('utf8');
    const map = new Map();
    for (let i = 0; i < n; i++)
        map.set(str(orig, i), str(trans, i).split('\0'));
    return map;
}

/** The key gettext looks a text up by: its context, EOT, the text (and the plural after a NUL in a .mo). */
export const key = (ctx, id) => ctx === undefined ? id : `${ctx}\u0004${id}`;

/** {gettext, ngettext, pgettext} in one language, from its .po file; English for 'en' or a language without one. */
export function translator(lang, dir = PO_DIR) {
    let entries = [];
    try {
        entries = parsePo(readFileSync(new URL(`${lang}.po`, dir), 'utf8'));
    } catch (e) {
        if (e.code !== 'ENOENT')
            throw e;
    }
    const header = entries.find(e => e.id === '' && e.ctx === undefined)?.strs[0] ?? '';
    const pluralExpr = header.match(/plural=([^;]+);/)?.[1] ?? 'n != 1';
    const plural = new Function('n', `return Number(${pluralExpr});`);
    const found = new Map(entries.filter(e => e.id !== '' && !e.flags.includes('fuzzy') && e.strs.every(s => s))
        .map(e => [key(e.ctx, e.id), e]));
    const one = (ctx, id) => found.get(key(ctx, id))?.strs[0] ?? id;
    return {
        lang,
        gettext: id => one(undefined, id),
        pgettext: (ctx, id) => one(ctx, id),
        ngettext: (id, many, n) => found.get(key(undefined, id))?.strs[plural(n)] ?? (n === 1 ? id : many),
    };
}
