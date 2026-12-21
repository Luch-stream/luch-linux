// Showing on several TVs at once (luchd's groups, PROTOCOL.md 4k), in words for people who know nothing about it:
// three ready choices instead of roles and modes, the TVs to tick, and while it plays who is in it, how far behind
// the screen it is, and Remove / Add. Only the logic and the words are here, so that they are tested; the dialog is
// groupDialog.js, the menu items extension.js.
// SPDX-License-Identifier: GPL-3.0-or-later

import {fill} from './words.js';

/**
 * The ready choices. `screen`: this screen and its sound on every TV, all at one delay (rooms, a wall of TVs).
 * `music`: this computer's sound on every TV, as speakers in every room. `split`: the picture on one TV right away
 * and its sound on the others (a TV and a speaker), the sound waiting for the picture.
 */
export const PRESETS = {
    screen: {source: 'fast', mode: 'watch'},
    music: {source: 'audio', mode: 'watch'},
    split: {source: 'fast', mode: 'interactive'},
};

export const PRESET_ORDER = ['screen', 'music', 'split'];

/**
 * The words in the language gettext picked (`tr`: {gettext}, the Shell's or the tests'; the English here, the rest in
 * ../po/*.po); `lang` ('en', 'ru' or 'uk') gives the decimal mark.
 */
export function words({gettext: _}, lang = 'en') {
    return {
        lang,
        entry: _('Show on several TVs…'),
        title: _('Show on several TVs'),
        what: _('What to show'),
        presets: {
            screen: [_('This screen on all TVs'), _('Picture and sound everywhere, all in step')],
            music: [_('Music in every room'), _('Only this computer’s sound, the TVs as speakers')],
            split: [_('Screen here, sound there'),
                _('The picture on one TV at once, its sound on the others, matched to it')],
        },
        which: _('On which TVs'),
        picture: _('picture'),
        sound: _('sound'),
        more: _('More options'),
        timing: _('When the TVs lag behind each other:'),
        timings: {watch: _('All in step (rooms, a wall of TVs)'), interactive: _('Picture without delay (work, games)')},
        start: _('Show'),
        cancel: _('Cancel'),
        tickTwo: _('Tick two TVs or more'),
        tickLuch: _('A TV with Luch shows the picture: tick one too, or choose Music in every room'),
        together: names => fill(_('Together: %s'), names.join(', ')),
        starting: _('Matching the TVs to each other…'),
        inStep: s => fill(_('All in step, %s s behind this screen'), s),
        pictureNow: _('Picture and sound right away'),
        soundWaits: ms => fill(_('Picture right away, sound waits %s ms for it'), ms),
        role: {video: _('picture'), audio: _('sound'), both: _('picture and sound')},
        remove: (name, role) => fill(_('Remove %s (%s)'), name, role),
        add: name => fill(_('Add %s'), name),
        addTo: _('Add to the show on several TVs'),
        leave: _('Remove from the show on several TVs'),
        stopAll: _('Stop mirroring on all TVs'),
        hereInStep: _('This computer plays in step'),
    };
}

/** An AirPlay speaker, TV or Mac (luchd's "airplay:" ids): in a group it plays the sound, never the picture. */
export function isAirPlay(id) {
    return /^airplay:/.test(id);
}

/**
 * Receivers that can play in a group: Luch receivers and AirPlay devices (as speakers; not other TVs without Luch,
 * not a browser), as [id, name].
 */
export function candidates(rows) {
    return rows.filter(r => !/^(cast|dlna|web)[:-]/.test(r[0])).map(r => [r[0], r[1]]);
}

/** Whether a group can start from these: two of them or more (AirPlay devices alone play its sound, this computer
 * leading them). */
export function startable(receivers) {
    return receivers.length >= 2;
}

/**
 * What the dialog's choice asks luchd for (MirrorGroup's ids, roles, source, mode), or {error} to show instead.
 * `ticked`: the ids in the order of the list; `picture`: the one that shows the picture in `split`; `timing`:
 * the "More options" choice, null for the preset's own.
 */
export function plan(preset, ticked, picture, timing, t) {
    const p = PRESETS[preset];
    if (!p)
        throw new Error(`no preset ${preset}`);
    if (ticked.length < 2)
        return {error: t.tickTwo};
    const luch = ticked.filter(id => !isAirPlay(id));
    // AirPlay devices only: they play this computer's sound in step with it, nothing shows the picture.
    if (luch.length === 0 && preset === 'music')
        return {ids: ticked, roles: ticked.map(() => 'audio'), source: 'audio', mode: 'watch'};
    if (luch.length === 0)
        return {error: t.tickLuch};
    let ids, roles;
    if (preset === 'split') {
        // The picture's TV leads (luchd: the first one shows it); it plays no sound, the others are its speakers.
        const lead = luch.includes(picture) ? picture : luch[0];
        ids = [lead, ...ticked.filter(id => id !== lead)];
        roles = ids.map((_, i) => i === 0 ? 'video' : 'audio');
    } else {
        // A TV with Luch leads; an AirPlay device plays the sound only.
        ids = [luch[0], ...ticked.filter(id => id !== luch[0])];
        roles = ids.map(id => preset === 'music' || isAirPlay(id) ? 'audio' : 'both');
    }
    return {ids, roles, source: p.source, mode: preset === 'music' ? 'watch' : timing ?? p.mode};
}

/** The group part of a receiver's Stats, or null when it does not play in one. */
export function groupOf(stats) {
    let s = stats;
    if (typeof stats === 'string') {
        try {
            s = JSON.parse(stats);
        } catch (e) {
            return null;
        }
    }
    const g = s?.group;
    return g && Array.isArray(g.members) ? g : null;
}

/** How far behind the screen the group plays, in plain words. */
export function delayLine(g, t) {
    const dv = Number(g.d_video_ms ?? 0), da = Number(g.d_audio_ms ?? 0);
    if (g.mode === 'watch') {
        if (da <= 0)
            return t.starting;
        return t.inStep((Math.round(da / 10) / 100).toLocaleString(t.lang ?? 'en')); // the decimal mark
    }
    if (da - dv < 5)
        return t.pictureNow;
    return t.soundWaits(Math.round((da - dv) / 10) * 10);
}

/** The group's item in the menu: its members' names. */
export function title(g, t) {
    return t.together(g.members.map(m => m.name));
}

/** Each member with its Remove item's words: [id, label]. */
export function removals(g, t) {
    return g.members.map(m => [m.id, t.remove(m.name, t.role[m.role] ?? m.role)]);
}

/** The receivers that could join: Luch receivers and AirPlay devices on the list and not in it already, as [id, name]. */
export function addable(rows, g) {
    const inside = new Set(g.members.map(m => m.id));
    return candidates(rows).filter(([id]) => !inside.has(id));
}

/** Whether two group parts list the same members in the same roles: the menu is built again only when not. */
export function sameMembers(a, b) {
    const key = g => g ? g.members.map(m => `${m.id}=${m.role}`).join(',') : '';
    return key(a) === key(b);
}

/**
 * The dialog's state: the ready choice, the TVs ticked (all, to begin with: the usual wish is "everywhere"), which
 * one shows the picture in `split`, and the timing under "More options". The dialog only draws `view()` and passes
 * clicks here.
 */
export class Choice {
    constructor(receivers, t) {
        this.t = t;
        this.receivers = receivers;
        this.preset = 'screen';
        this.ticked = new Set(receivers.map(r => r[0]));
        this.picture = receivers.find(r => !isAirPlay(r[0]))?.[0] ?? null;
        this.timing = null;
    }

    setPreset(p) {
        this.preset = p;
    }

    tick(id, on) {
        if (on)
            this.ticked.add(id);
        else
            this.ticked.delete(id);
        // The picture's TV unticked: the first one still ticked takes it.
        if (!this.ticked.has(this.picture))
            this.picture = this._order().find(x => this.ticked.has(x) && !isAirPlay(x)) ?? this.picture;
    }

    /** The TV that shows the picture in `split`: not an AirPlay device, which plays sound only. */
    setPicture(id) {
        if (isAirPlay(id))
            return;
        this.picture = id;
        this.ticked.add(id);
    }

    setTiming(mode) {
        this.timing = mode;
    }

    _order() {
        return this.receivers.map(r => r[0]);
    }

    _plan() {
        return plan(this.preset, this._order().filter(id => this.ticked.has(id)), this.picture, this.timing, this.t);
    }

    /** What the dialog shows: the rows, whether the picture's choice and the timing are there, and Show's state. */
    view() {
        const split = this.preset === 'split';
        const p = this._plan();
        return {
            rows: this.receivers.map(([id, name]) => ({id, name, ticked: this.ticked.has(id),
                picture: split ? id === this.picture : null})),
            timing: this.preset === 'music' ? null : this.timing ?? PRESETS[this.preset].mode,
            ok: !p.error,
            error: p.error ?? null,
        };
    }

    /** The MirrorGroup call, or null while it cannot start. */
    result() {
        const p = this._plan();
        return p.error ? null : p;
    }
}
