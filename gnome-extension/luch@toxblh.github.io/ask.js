// Asking another device for its screen, to be shown here: what luchd's ScreenSources and ScreenRequestChanged say. No
// Shell imports: the tests load it in node.
// SPDX-License-Identifier: GPL-3.0-or-later

/** The devices that can be asked: {id, name, paired, hint}. */
export function sources(json) {
    try {
        return JSON.parse(json).filter(s => s.id && s.name);
    } catch (e) {
        return [];
    }
}

/** Where a request stands: `waiting` can still be withdrawn, `failed` is worth telling; `text` is luchd's words. */
export function asked(id, json) {
    let s = {};
    try {
        s = JSON.parse(json) ?? {};
    } catch (e) {}
    const waiting = ['connecting', 'asking', 'yes'].includes(s.state);
    return {id, text: s.text ?? '', waiting, failed: !waiting && !['started', 'cancelled'].includes(s.state)};
}
