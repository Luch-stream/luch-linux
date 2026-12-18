// The call card's logic (callCard.js draws it): from luchd's Calls (dev.luch.Calls1, a JSON array of every call of
// every phone) to what the card shows and which buttons it has. Plain JavaScript, tested in node.
// SPDX-License-Identifier: GPL-3.0-or-later

const WORDS = {
    en: {
        ringing: 'Incoming call', dialing: 'Calling…', active: 'On a call', held: 'On hold',
        unknown: 'Unknown caller', answer: 'Answer', decline: 'Decline', hangup: 'Hang up', mute: 'Mute',
        unmute: 'Unmute', keypad: 'Keypad', on: 'on', voiceHere: 'Voice here', voicePhone: 'Voice on the phone',
        more: n => `and ${n} more`,
    },
    ru: {
        ringing: 'Входящий звонок', dialing: 'Вызов…', active: 'Разговор', held: 'На удержании',
        unknown: 'Неизвестный номер', answer: 'Ответить', decline: 'Отклонить', hangup: 'Положить',
        mute: 'Без звука', unmute: 'Со звуком', keypad: 'Клавиатура', on: 'на', voiceHere: 'Звук здесь',
        voicePhone: 'Звук на телефоне', more: n => `и ещё ${n}`,
    },
    uk: {
        ringing: 'Вхідний дзвінок', dialing: 'Виклик…', active: 'Розмова', held: 'На утриманні',
        unknown: 'Невідомий номер', answer: 'Відповісти', decline: 'Відхилити', hangup: 'Покласти',
        mute: 'Без звуку', unmute: 'Зі звуком', keypad: 'Клавіатура', on: 'на', voiceHere: 'Звук тут',
        voicePhone: 'Звук на телефоні', more: n => `і ще ${n}`,
    },
};

export function words(lang) {
    return WORDS[lang] ?? WORDS.en;
}

/** The keypad's keys, in rows. */
export const KEYS = [['1', '2', '3'], ['4', '5', '6'], ['7', '8', '9'], ['*', '0', '#']];

const ORDER = {ringing: 0, active: 1, dialing: 2, held: 3};

/** m:ss, or h:mm:ss past an hour. */
export function clock(secs) {
    const s = Math.max(0, Math.floor(secs));
    const two = n => String(n).padStart(2, '0');
    const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60;
    return h > 0 ? `${h}:${two(m)}:${two(s % 60)}` : `${m}:${two(s % 60)}`;
}

/**
 * Keeps when each call became active, for the timer: one Talk for the card's life.
 */
export class Talk {
    constructor() {
        this.since = new Map();
    }

    /** The calls' rows seen at `now` (ms): an active call is timed from the first time it was seen active. */
    seen(rows, now) {
        const live = new Set();
        for (const r of rows) {
            const key = `${r.phone}/${r.id}`;
            live.add(key);
            if (r.state === 'active' && !this.since.has(key))
                this.since.set(key, now);
        }
        for (const k of [...this.since.keys()])
            if (!live.has(k))
                this.since.delete(k);
    }

    secs(row, now) {
        const t = this.since.get(`${row.phone}/${row.id}`);
        return t === undefined ? null : (now - t) / 1000;
    }
}

/**
 * What the card shows now, or null for no card: the call that matters most (ringing first, then the one being
 * talked in, then one being dialled), with its buttons.
 *
 * @param json   luchd's Calls
 * @param talk   a Talk
 * @param now    ms
 * @param w      words(lang)
 */
export function view(json, talk, now, w) {
    let rows;
    try {
        rows = JSON.parse(json);
    } catch {
        return null;
    }
    if (!Array.isArray(rows))
        return null;
    talk.seen(rows, now);
    const live = rows.filter(r => r.state in ORDER);
    if (live.length === 0)
        return null;
    live.sort((a, b) => ORDER[a.state] - ORDER[b.state]);
    const c = live[0];
    const who = c.name || c.number || w.unknown;
    const second = c.name && c.number ? c.number : '';
    const secs = talk.secs(c, now);
    const status = c.state === 'active' && secs !== null ? clock(secs) : w[c.state];
    const where = [c.phone_name ? `${w.on} ${c.phone_name}` : '', c.line ?? ''].filter(Boolean).join(', ');
    const buttons = c.state === 'ringing'
        ? ['decline', 'answer']
        : ['mute', 'keypad', 'hangup'];
    return {
        phone: c.phone, id: c.id, state: c.state, who, second, status, where,
        muted: c.muted === true,
        voice: c.voice === 'phone' ? w.voicePhone : c.voice ? w.voiceHere : '',
        buttons,
        more: live.length > 1 ? w.more(live.length - 1) : '',
    };
}
