// A TV's row in the menu, decided without GNOME: what a click on it does, and the ways of showing it offers under its
// arrow (the one a click uses marked). Kept apart so the choices are tested by node (tests/rows.test.mjs).
// SPDX-License-Identifier: GPL-3.0-or-later

/** The ways of showing a TV offers, in the order of its menu. `tv`: what extension.js knows of the row. */
export function sources(tv) {
    // A speaker (AirPlay, a Cast speaker or group, a DLNA renderer of sound alone) takes this computer's sound only.
    if (tv.screen === false)
        return ['audio'];
    if (tv.airplay)
        return ['fast', 'monitor', 'window', 'audio'];
    // A TV that shows no screen may still play this computer's sound (DLNA, as a live stream).
    if (!tv.canMirror)
        return tv.canAudio ? ['audio'] : [];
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
    // A TV that shows no screen opens its options: its sound alone is there, never a click away by surprise.
    if (!tv.canMirror && tv.screen !== false && !tv.airplay)
        return {do: 'open'};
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

/**
 * The rows in the menu's order: TVs first, then speakers (`isSpeaker(id)`: a row without a screen), each as luchd
 * gave them.
 */
export function speakersLast(rows, isSpeaker) {
    const tvs = rows.filter(r => !isSpeaker(r[0]));
    const speakers = rows.filter(r => isSpeaker(r[0]));
    return {tvs, speakers};
}

/** "Sound only" for a row whose sound plays seconds late (luchd's `sound_ms`): how late, rounded to a second. */
export function soundWords(base, soundMs, late) {
    if (typeof soundMs !== 'number' || soundMs < 1000)
        return base;
    return late(Math.round(soundMs / 1000));
}
