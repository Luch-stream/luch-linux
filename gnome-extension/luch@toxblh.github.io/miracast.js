// Miracast screens in the menu, decided without GNOME: whether "Search Miracast screens" is offered, what it says
// while luchd searches, and which rows only may be screens (heard over Wi-Fi Direct without a Wi-Fi Display answer:
// luchd's Devices marks them `possible`), listed apart under the search. Tested by node (tests/miracast.test.mjs).
// SPDX-License-Identifier: GPL-3.0-or-later

/** Whether this computer can search for Miracast screens at all (luchd's WifiDirect: something that finds). */
export function canSearch(wifiDirect) {
    return Boolean(wifiDirect?.caps?.find);
}

/**
 * The search's line: "Searching…" while a burst or an asked-for search runs, else the button's words. `search` is
 * WifiDirect's `search`, `finding` whether a Find climb with Miracast in it runs now.
 */
export function searchLabel(search, finding, T) {
    return search?.state === 'searching' || finding ? T.miracastSearching : T.miracastSearch;
}

/** The rows that are screens, and apart the ones that only may be (in their order). */
export function possibleApart(rows, devices) {
    const maybe = r => devices.get(r[0])?.possible === true;
    return {rows: rows.filter(r => !maybe(r)), possible: rows.filter(maybe)};
}
