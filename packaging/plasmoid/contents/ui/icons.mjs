// Which of Luch's symbolic icons (assets/transports, icons.json) a thing is drawn with, decided without GNOME so
// node tests it (tests/icons.test.mjs) against luch-parity's spec/icons.json, which every platform follows.
// SPDX-License-Identifier: GPL-3.0-or-later

/** The words a device's name or model is told by; short ones as whole words. The spec's `words`. */
export const WORDS = {
    console: ['steam deck', 'steamdeck', 'deck'],
    projector: ['projector', 'проектор', 'проєктор', 'xgimi', 'mogo'],
    computer: ['laptop', 'macbook', 'imac', 'mac mini', 'macmini', 'mac studio', 'macstudio', 'chromebook', 'pixelbook',
        'galaxy book', 'desktop', 'linux', 'windows', 'thinkpad', 'ноутбук', 'компьютер', 'комп’ютер',
        "комп'ютер", 'pc', 'mac'],
    phone: ['phone', 'smartphone', 'телефон', 'pixel', 'iphone', 'ipad', 'galaxy', 'tablet', 'планшет'],
    whole_words: ['pc', 'mac', 'deck', 'phone'],
    order: ['console', 'projector', 'computer', 'phone'],
};

const ORDER = ['attention', 'busy', 'paused', 'showing', 'receiving'];

/** The tray mark for what is going on: `now` has attention, busy, paused, showing, receiving; the first wins. */
export function tray(now) {
    const s = ORDER.find(k => now?.[k]);
    return s ? `tray-${s}` : 'tray-idle';
}

function has(text, words) {
    const t = text.toLowerCase();
    // Tokens: runs of 0-9, a-z, _ and Cyrillic letters (the spec's rule; no Unicode classes, which Qt may not know).
    const tokens = new Set(t.split(/[^0-9a-zа-яёіїєґ_]+/));
    return words.some(w => WORDS.whole_words.includes(w) ? tokens.has(w) : t.includes(w));
}

/** A device's kind: `row` has name, model, screen, group; `role` is 'receiver' or 'sender'. */
export function kind(row, role = 'receiver') {
    if (row.screen === false)
        return 'kind-speaker';
    if (row.group)
        return 'kind-group';
    const text = `${row.name ?? ''} ${row.model ?? ''}`;
    for (const k of WORDS.order) {
        if (has(text, WORDS[k]))
            return `kind-${k}`;
    }
    return role === 'receiver' ? 'kind-tv' : 'kind-computer';
}

/** The icon at a row's start: showing (paused), off on the network, a group, the way it would use, else its kind. */
export function rowIcon(row) {
    if (row.showing)
        return row.paused ? 'state-paused' : 'state-showing';
    if (row.asleep)
        return 'state-asleep';
    if (row.group)
        return 'kind-group';
    return row.way ? `way-${row.way}` : kind(row, 'receiver');
}

/** The file of an id in icons/. */
export function fileOf(id) {
    return `${id}-symbolic.svg`;
}
