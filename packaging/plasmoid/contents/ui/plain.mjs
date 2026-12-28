// luchd's refusals in plain words: what happened and what to do now, in the person's language (`tr`: {gettext, pgettext},
// GNOME Shell's gettext or KDE's i18n, the English here and the rest in .po files). luchd answers in short technical
// English ("receiver went away", "portal: ... Cancelled"), which says nothing to most people and nothing at
// all in a Russian or Ukrainian menu. The kinds are the same as the Mac app's (luch-mac's Sources/LuchEngine/Plain.swift): both are
// tested against tests/problems.json.
// SPDX-License-Identifier: GPL-3.0-or-later

/** In order: the first that matches wins. */
const KINDS = [
    // The person closed the screen picker: nothing to tell them.
    ['cancelled', /portal.*cancel|cancelled by the user/i],
    ['noService', /is luchd running|ServiceUnknown|NameHasNoOwner|was not provided by any \.service/i],
    // This computer's Wi-Fi Direct is not ready: wpa_supplicant restarting while its Wi-Fi reconnects (luchd's words,
    // and NetworkManager's own from an older luchd).
    ['p2pNotReady', /Wi-Fi Direct on this computer isn.t ready|because device is not available|management interface is currently unavailable/i],
    // An AirPlay TV's requests do not arrive: a firewall here ("did not answer" is in it too).
    ['firewall', /a firewall here may block it/i],
    ['castStall', /stopped taking the (picture|sound) over Google Cast/i],
    ['sleepOff', /sleep is off on the receiver/i],
    ['sleepOld', /too old to be put to sleep/i],
    // An AirPlay TV locked out after wrong codes, its wait said (before wrongCode: "wrong codes" is not a wrong code).
    ['pairLocked', /refuses new tries .*try again in \d+ (s|min)/i],
    ['wrongCode', /wrong code/i],
    ['pairWrongCode', /code or password is wrong \(M4\)/i],
    // An AirPlay TV's pairing that failed at a step of HomeKit's pair-setup or pair-verify: luchd's words name it, as
    // "(M6)", and so do these (`{step}`). A wrong code and the lockout keep their words, the step in them.
    ['pairPinStart', /did not show a code.*\(pin-start\)/i],
    ['pairBusy', /busy pairing with another device/i],
    ['pairUnavailable', /does not pair now/i],
    ['pairStart', /did not start the pairing/i],
    ['pairProof', /could not prove it knows the code/i],
    ['pairLastStep', /did not confirm itself at the last step/i],
    ['pairVerify', /no longer knows this .*\(V[1-4]\)/i],
    ['codeDigits', /the code is \d+ digits/i],
    ['codeLate', /no code was entered .* in time/i],
    ['refused', /refused the (direct )?connection/i],
    ['busy', / is busy\b/i],
    // A group: the receiver plays something of this computer's already, or cannot decode the group's picture.
    ['playingHere', / is playing already\b/i],
    ['codec', /cannot decode (HEVC|AV1)/i],
    ['already', /already (mirroring|connected)/i],
    ['update', /: update it\b|cannot \w+ yet: update/i],
    ['unreachable', /went away|did not answer| is not connected|channel closed|timed out|connection refused|no route to host|network is unreachable|host is down|connection reset|broken pipe/i],
];

/** The words in the language gettext picked (`tr`: {gettext}; the English here, the rest in .po files). */
export function problemWords({gettext: _}) {
    return {
        noService: _('Luch’s service is not running on this computer. Start it: systemctl --user start luchd'),
        p2pNotReady: _('Wi-Fi Direct on this computer isn\'t ready (its Wi-Fi is reconnecting). Try again in a moment.'),
        firewall: _('A firewall on this computer seems to block the TV. Allow UDP ports 47820–47839 from the local network, for example: sudo ufw allow 47820:47839/udp'),
        castStall: _('The TV stopped playing over Google Cast. Show again another way (AirPlay or Miracast), or turn the sound off for this TV.'),
        sleepOff: _('This TV cannot be turned off from here yet. On the TV, open Luch › Settings › Turn off from a computer.'),
        sleepOld: _('This TV cannot be turned off from here: it needs Android 9 or newer.'),
        wrongCode: _('Wrong code. The TV shows a new one: do it again and type that.'),
        pairLocked: _('The TV takes no new tries after wrong codes ({step}): try again in {wait}.'),
        pairWrongCode: _('The code or password did not fit ({step}). Try again.'),
        pairPinStart: _('The TV did not show a code ({step}). Try again.'),
        pairBusy: _('The TV is connecting another device now ({step}). Wait a moment and try again.'),
        pairUnavailable: _('The TV does not take new connections now ({step}). Try again later.'),
        pairStart: _('The TV did not start connecting ({step}). Try again.'),
        pairProof: _('The TV did not confirm the code ({step}). Try again: it will show a new code.'),
        pairLastStep: _('The TV did not confirm itself at the last step ({step}). Try again: it will show a new code.'),
        pairVerify: _('The TV no longer recognises this computer ({step}). Connect again: it will show a new code.'),
        codeDigits: _('The code is the 6 digits on the TV.'),
        codeLate: _('The code was not typed in time. Do it again: the TV shows a new code.'),
        refused: _('The TV said no. Try again and press Allow on the TV.'),
        busy: _('The TV is showing another device. Stop that there, or wait.'),
        playingHere: _('This TV is already showing something from this computer. Stop that first.'),
        codec: _('This TV cannot show the picture the way the others already get it. Stop, then start again with it ticked too: a way for all is chosen then.'),
        already: _('Already mirroring to this TV.'),
        update: _('Luch on the TV is too old for this: update it.'),
        unreachable: _('The TV does not answer. Check that it is on and Luch is open on it, then try again.'),
    };
}

/** What kind of trouble a refusal is, or 'other' for one told as it is. */
export function problemKind(text) {
    const s = String(text ?? '');
    return KINDS.find(([, re]) => re.test(s))?.[0] ?? 'other';
}

/** The pairing step an AirPlay TV's failure names ("pin-start", "M2" ... "M6", "V2", "V4"), or null. */
export function pairStep(text) {
    // The last one named: luchd puts it after the words, a TV's own name comes first.
    // With match: Qt's JavaScript has no matchAll (this file is the KDE widget's too).
    const all = String(text ?? '').match(/\((pin-start|M[246]|V[24])\)/g);
    return all ? all[all.length - 1].slice(1, -1) : null;
}

/** The refusal for a person: plain words and what to do, the text itself when it is not a known kind, null when
 * there is nothing to tell (they cancelled it themselves). */
export function plainProblem(text, tr) {
    const kind = problemKind(text);
    if (kind === 'cancelled')
        return null;
    const words = problemWords(tr)[kind];
    if (!words)
        return String(text ?? '');
    const step = pairStep(text);
    const [, n, unit] = String(text).match(/try again in (\d+) (s|min)/) ?? [];
    const units = {s: tr.pgettext('time unit', 's'), min: tr.pgettext('time unit', 'min')};
    // A lockout kept from before names no step: its words go without the brackets.
    return words.replace(step ? '{step}' : ' ({step})', step ?? '').replace('{wait}', n ? `${n} ${units[unit]}` : '');
}

export const KNOWN_KINDS = KINDS.map(([kind]) => kind);
