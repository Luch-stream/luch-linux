// luchd's refusals in plain words: what happened and what to do now, in English, Russian or Ukrainian. luchd answers in short
// technical English ("receiver went away", "portal: ... Cancelled"), which says nothing to most people and nothing at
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

const WORDS = {
    ru: {
        noService: 'Служба Луча на этом компьютере не запущена. Включите её: systemctl --user start luchd',
        p2pNotReady: 'Wi-Fi Direct на этом компьютере ещё не готов (его Wi-Fi переподключается). Повторите чуть позже.',
        sleepOff: 'Этот ТВ пока нельзя выключать с компьютера. На ТВ откройте Луч → Настройки → «Выключение с компьютера».',
        sleepOld: 'Этот ТВ не выключается по команде: нужен Android 9 или новее.',
        wrongCode: 'Код не подошёл. На ТВ уже новый код: повторите действие и введите его.',
        pairLocked: 'ТВ не принимает новые попытки после неверных кодов ({step}): попробуйте снова через {wait}.',
        pairWrongCode: 'Код или пароль не подошёл ({step}). Попробуйте снова.',
        pairPinStart: 'ТВ не показал код ({step}). Попробуйте снова.',
        pairBusy: 'ТВ сейчас подключает другое устройство ({step}). Подождите немного и попробуйте снова.',
        pairUnavailable: 'ТВ сейчас не принимает новые подключения ({step}). Попробуйте позже.',
        pairStart: 'ТВ не начал подключение ({step}). Попробуйте снова.',
        pairProof: 'ТВ не подтвердил код ({step}). Попробуйте снова: он покажет новый код.',
        pairLastStep: 'ТВ не подтвердил себя на последнем шаге ({step}). Попробуйте снова: он покажет новый код.',
        pairVerify: 'ТВ больше не узнаёт этот компьютер ({step}). Подключитесь снова: он покажет новый код.',
        codeDigits: 'Код — это 6 цифр с экрана ТВ.',
        codeLate: 'Код не ввели вовремя. Повторите действие: ТВ покажет новый код.',
        refused: 'На ТВ отказали. Повторите и нажмите на ТВ «Разрешить».',
        busy: 'ТВ сейчас занят показом с другого устройства. Остановите его там или подождите.',
        playingHere: 'Этот ТВ уже показывает что-то с этого компьютера. Сначала остановите там показ.',
        codec: 'Этот ТВ не умеет показывать картинку в том виде, в каком её уже получают остальные. Остановите показ и начните снова, отметив и его: тогда выберется вид для всех.',
        already: 'Показ на этот ТВ уже идёт.',
        update: 'Луч на ТВ слишком старый для этого: обновите его.',
        unreachable: 'ТВ не отвечает. Проверьте, что он включён и Луч на нём открыт, и повторите.',
    },
    uk: {
        noService: 'Служба Luch на цьому комп’ютері не запущена. Запустіть її: systemctl --user start luchd',
        p2pNotReady: 'Wi-Fi Direct на цьому комп’ютері ще не готовий (його Wi-Fi перепідключається). Повторіть трохи згодом.',
        sleepOff: 'Цей ТБ поки не можна вимикати з комп’ютера. На ТБ відкрийте Luch → Налаштування → «Вимкнення з комп’ютера».',
        sleepOld: 'Цей ТБ не вимикається за командою: потрібен Android 9 або новіший.',
        wrongCode: 'Код не підійшов. На ТБ уже новий код: повторіть дію й введіть його.',
        pairLocked: 'ТБ не приймає нових спроб після неправильних кодів ({step}): спробуйте знову через {wait}.',
        pairWrongCode: 'Код або пароль не підійшов ({step}). Спробуйте знову.',
        pairPinStart: 'ТБ не показав код ({step}). Спробуйте знову.',
        pairBusy: 'ТБ зараз підключає інший пристрій ({step}). Зачекайте трохи й спробуйте знову.',
        pairUnavailable: 'ТБ зараз не приймає нових підключень ({step}). Спробуйте пізніше.',
        pairStart: 'ТБ не почав підключення ({step}). Спробуйте знову.',
        pairProof: 'ТБ не підтвердив код ({step}). Спробуйте знову: він покаже новий код.',
        pairLastStep: 'ТБ не підтвердив себе на останньому кроці ({step}). Спробуйте знову: він покаже новий код.',
        pairVerify: 'ТБ більше не впізнає цей комп’ютер ({step}). Підключіться знову: він покаже новий код.',
        codeDigits: 'Код — це 6 цифр з екрана ТБ.',
        codeLate: 'Код не ввели вчасно. Повторіть дію: ТБ покаже новий код.',
        refused: 'На ТБ відмовили. Повторіть і натисніть на ТБ «Дозволити».',
        busy: 'ТБ зараз зайнятий показом з іншого пристрою. Зупиніть його там або зачекайте.',
        playingHere: 'Цей ТБ уже показує щось із цього комп’ютера. Спершу зупиніть там показ.',
        codec: 'Цей ТБ не вміє показувати картинку в тому вигляді, в якому її вже отримують інші. Зупиніть показ і почніть знову, позначивши і його: тоді вибереться вигляд для всіх.',
        already: 'Показ на цей ТБ уже йде.',
        update: 'Luch на ТБ застарий для цього: оновіть його.',
        unreachable: 'ТБ не відповідає. Перевірте, що він увімкнений і Luch на ньому відкритий, і повторіть.',
    },
    en: {
        noService: 'Luch’s service is not running on this computer. Start it: systemctl --user start luchd',
        p2pNotReady: 'Wi-Fi Direct on this computer isn\'t ready (its Wi-Fi is reconnecting). Try again in a moment.',
        sleepOff: 'This TV cannot be turned off from here yet. On the TV, open Luch › Settings › Turn off from a computer.',
        sleepOld: 'This TV cannot be turned off from here: it needs Android 9 or newer.',
        wrongCode: 'Wrong code. The TV shows a new one: do it again and type that.',
        pairLocked: 'The TV takes no new tries after wrong codes ({step}): try again in {wait}.',
        pairWrongCode: 'The code or password did not fit ({step}). Try again.',
        pairPinStart: 'The TV did not show a code ({step}). Try again.',
        pairBusy: 'The TV is connecting another device now ({step}). Wait a moment and try again.',
        pairUnavailable: 'The TV does not take new connections now ({step}). Try again later.',
        pairStart: 'The TV did not start connecting ({step}). Try again.',
        pairProof: 'The TV did not confirm the code ({step}). Try again: it will show a new code.',
        pairLastStep: 'The TV did not confirm itself at the last step ({step}). Try again: it will show a new code.',
        pairVerify: 'The TV no longer recognises this computer ({step}). Connect again: it will show a new code.',
        codeDigits: 'The code is the 6 digits on the TV.',
        codeLate: 'The code was not typed in time. Do it again: the TV shows a new code.',
        refused: 'The TV said no. Try again and press Allow on the TV.',
        busy: 'The TV is showing another device. Stop that there, or wait.',
        playingHere: 'This TV is already showing something from this computer. Stop that first.',
        codec: 'This TV cannot show the picture the way the others already get it. Stop, then start again with it ticked too: a way for all is chosen then.',
        already: 'Already mirroring to this TV.',
        update: 'Luch on the TV is too old for this: update it.',
        unreachable: 'The TV does not answer. Check that it is on and Luch is open on it, then try again.',
    },
};

/** What kind of trouble a refusal is, or 'other' for one told as it is. */
export function problemKind(text) {
    const s = String(text ?? '');
    return KINDS.find(([, re]) => re.test(s))?.[0] ?? 'other';
}

/** The pairing step an AirPlay TV's failure names ("pin-start", "M2" ... "M6", "V2", "V4"), or null. */
export function pairStep(text) {
    // The last one named: luchd puts it after the words, a TV's own name comes first.
    const all = [...String(text ?? '').matchAll(/\((pin-start|M[246]|V[24])\)/g)];
    return all.length ? all[all.length - 1][1] : null;
}

/** The refusal for a person: plain words and what to do, the text itself when it is not a known kind, null when
 * there is nothing to tell (they cancelled it themselves). */
export function plainProblem(text, lang) {
    const kind = problemKind(text);
    if (kind === 'cancelled')
        return null;
    const words = (WORDS[lang] ?? WORDS.en)[kind];
    if (!words)
        return String(text ?? '');
    const step = pairStep(text);
    const [, n, unit] = String(text).match(/try again in (\d+) (s|min)/) ?? [];
    const units = {ru: {s: 'с', min: 'мин'}, uk: {s: 'с', min: 'хв'}}[lang] ?? {s: 's', min: 'min'};
    // A lockout kept from before names no step: its words go without the brackets.
    return words.replace(step ? '{step}' : ' ({step})', step ?? '').replace('{wait}', n ? `${n} ${units[unit]}` : '');
}

export const KNOWN_KINDS = KINDS.map(([kind]) => kind);
export const PROBLEM_WORDS = WORDS;
