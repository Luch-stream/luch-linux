// luchd's refusals in plain words (plain.js), and the menu's words: the same in every language, no jargon where
// everyone looks. problems.json is shared with the Mac app's PlainTests, so both senders tell the same trouble alike.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {problemKind, plainProblem, pairStep, KNOWN_KINDS, PROBLEM_WORDS} from '../luch@toxblh.github.io/plain.js';

const vectors = JSON.parse(readFileSync(new URL('./problems.json', import.meta.url), 'utf8'));
const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');

test('each refusal is told as the kind it is', () => {
    for (const [text, kind] of vectors)
        assert.equal(problemKind(text), kind, text);
});

test('every kind has words in every language, and the cancelled one none', () => {
    for (const kind of KNOWN_KINDS.filter(k => k !== 'cancelled')) {
        for (const lang of ['en', 'ru', 'uk'])
            assert.ok(PROBLEM_WORDS[lang][kind], `${lang} ${kind}`);
    }
    assert.equal(plainProblem("portal: Portal request didn't succeed: Cancelled", 'uk'), null);
});

test('a known refusal says what to do; an unknown one is shown as it is', () => {
    assert.match(plainProblem('receiver went away', 'ru'), /включён/);
    assert.match(plainProblem('receiver went away', 'uk'), /увімкнений/);
    assert.match(plainProblem('receiver went away', 'en'), /is on/);
    assert.equal(plainProblem('no document on that receiver', 'en'), 'no document on that receiver');
    assert.equal(plainProblem(undefined, 'en'), '');
});

test('an AirPlay pairing that failed at a step says which, in every language; a lockout keeps its countdown', () => {
    const m6 = 'Living room TV: the TV did not confirm itself at the last step: it sent no identifier (M6)';
    assert.equal(pairStep(m6), 'M6');
    assert.equal(plainProblem(m6, 'ru'), 'ТВ не подтвердил себя на последнем шаге (M6). Попробуйте снова: он покажет новый код.');
    assert.equal(plainProblem(m6, 'uk'), 'ТБ не підтвердив себе на останньому кроці (M6). Спробуйте знову: він покаже новий код.');
    assert.equal(plainProblem(m6, 'en'), 'The TV did not confirm itself at the last step (M6). Try again: it will show a new code.');
    assert.match(plainProblem('Den: it no longer knows this computer: the TV is not the one paired with (V2); pair again', 'ru'), /\(V2\)/);
    assert.match(plainProblem('Den: the TV did not show a code: it answered the request to show a code with 500 (pin-start)', 'en'), /\(pin-start\)/);
    assert.equal(plainProblem('Den: the code or password is wrong (M4)', 'ru'),
        'Код или пароль не подошёл (M4). Попробуйте снова.');
    assert.equal(pairStep('LG (M2) TV: the TV could not prove it knows the code (M4)'), 'M4');
    // A refused request to show a code keeps its own words (what to allow), with the step.
    assert.equal(problemKind('Den: it refused this computer: on a Mac, set System Settings (pin-start)'), 'other');
    for (const kind of KNOWN_KINDS.filter(k => k.startsWith('pair'))) {
        for (const lang of ['en', 'ru', 'uk'])
            assert.match(PROBLEM_WORDS[lang][kind], /\(\{step\}\)/, `${lang} ${kind}`);
    }
    const locked = 'Den: it refuses new tries for a while after wrong codes (M2): try again in 4 min';
    assert.equal(plainProblem(locked, 'ru'), 'ТВ не принимает новые попытки после неверных кодов (M2): попробуйте снова через 4 мин.');
    assert.equal(plainProblem(locked, 'uk'), 'ТБ не приймає нових спроб після неправильних кодів (M2): спробуйте знову через 4 хв.');
    assert.equal(plainProblem('Den: it refuses new tries for a while after wrong codes: try again in 45 s', 'en'),
        'The TV takes no new tries after wrong codes: try again in 45 s.');
    assert.equal(pairStep('Den is busy'), null);
});

/** The three word tables of extension.js, evaluated (their functions are only defined, not called). */
function tables() {
    const body = ext.match(
        /const T = LANG === 'ru' \? \{([\s\S]*?)\n\} : LANG === 'uk' \? \{([\s\S]*?)\n\} : \{([\s\S]*?)\n\};/);
    const make = src => new Function('reason', `return {${src}};`)(String);
    return {ru: make(body[1]), uk: make(body[2]), en: make(body[3])};
}

test('the menus have the same words in every language', () => {
    const {ru, uk, en} = tables();
    const keys = t => Object.keys(t).sort();
    for (const t of [ru, uk]) {
        assert.deepEqual(keys(t), keys(en));
        for (const table of ['quietModes', 'soundFormats', 'rungs', 'directSteps', 'mirrorSteps'])
            assert.deepEqual(keys(t[table]), keys(en[table]), table);
    }
    assert.deepEqual(keys(uk.moveReasons), keys(ru.moveReasons));
    assert.deepEqual(keys(en.quietModes), ['ask', 'off', 'on']);
});

test('the ways to show the screen speak no jargon', () => {
    const {ru, uk, en} = tables();
    for (const t of [ru, uk, en]) {
        for (const key of ['fast', 'monitor', 'window', 'extend', 'audio', 'stop', 'header', 'noDaemon'])
            assert.doesNotMatch(t[key], /portal|портал|latency|задержк|затримк|codec|кодек|luchd|mDNS|desktop|рабоч|робоч/i, key);
    }
});

test('the TV is asked with the word on its button', () => {
    // luch-android's pair_allow, in values-ru, values-uk and values.
    const {ru, uk, en} = tables();
    assert.ok(ru.allowOnTv('TV').includes('«Разрешить»'));
    assert.ok(uk.allowOnTv('TV').includes('«Дозволити»'));
    assert.ok(en.allowOnTv('TV').includes('Allow'));
    assert.ok(PROBLEM_WORDS.ru.refused.includes('«Разрешить»'));
    assert.ok(PROBLEM_WORDS.uk.refused.includes('«Дозволити»'));
});
