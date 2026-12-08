// A TV's row in the menu, decided without GNOME: what a click on it does, and the ways of showing it offers under its
// arrow (the one a click uses marked). Kept apart so the choices are tested by node (tests/rows.test.mjs).
// SPDX-License-Identifier: GPL-3.0-or-later

/** The ways of showing a TV offers, in the order of its menu. `tv`: what extension.js knows of the row. */
export function sources(tv) {
    if (tv.airplay)
        return tv.screen === false ? ['audio'] : ['fast', 'monitor', 'window', 'audio'];
    if (!tv.canMirror)
        return [];
    const all = ['fast', 'monitor', 'window', 'virtual'];
    return tv.miracast ? all : [...all, 'audio'];
}

/** The way a click shows the screen: the one last picked for this TV while it still offers it, else its first. */
export function preferred(tv, picked) {
    const offered = sources(tv);
    return offered.includes(picked) ? picked : offered[0] ?? null;
}

/**
 * What a click on the row does: stop what it shows (or leave the group), join the group being shown, show the screen
 * the preferred way, or, with nothing to show the screen with (a TV for files only), open the row's options.
 */
export function click(tv, picked) {
    if (tv.mirroring)
        return tv.inGroup ? {do: 'leave'} : {do: 'stop'};
    if (tv.groupCandidate)
        return {do: 'join'};
    const source = preferred(tv, picked);
    return source ? {do: 'mirror', source} : {do: 'open'};
}

/** The choices kept between sessions, from the file's text: id -> source; anything unreadable is no choice. */
export function parsePicked(text) {
    try {
        const o = JSON.parse(text);
        return new Map(Object.entries(o ?? {}).filter(([, v]) => typeof v === 'string'));
    } catch {
        return new Map();
    }
}

export function serializePicked(map) {
    return JSON.stringify(Object.fromEntries(map));
}

/**
 * The row's line: the TV, its model and what it does now, then its volume and battery as luchd's Devices says them
 * (`levels`, PROTOCOL.md 4e) once they are known.
 */
export function label(name, model, doing, device) {
    const line = [name, model, doing].filter(Boolean).join(' · ');
    const levels = device?.levels?.text;
    return typeof levels === 'string' && levels ? `${line} — ${levels}` : line;
}
