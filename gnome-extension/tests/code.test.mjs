// The code typed in the pairing dialog: how many digits it may have, what the field hints, what goes to luchd.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {codeRule, cleanCode, codeProblem} from '../luch@toxblh.github.io/code.js';

const T = {
    codeDigits: n => `${n} digits`, codeFromTv: 'Code from the TV',
    codeRange: (a, b) => `${a} to ${b} digits`, codeOnlyDigits: 'Digits only',
};
const airplay = {step: 'code', way: 'airplay', min_digits: 4, max_digits: 8};

test('an AirPlay TV\'s code is as long as the TV makes it: 4 and 6 go, 3 and 9 do not (GlitchTip 196)', () => {
    const rule = codeRule(airplay, T);
    assert.equal(cleanCode('1234', rule), '1234');
    assert.equal(cleanCode(' 12 34 ', rule), '1234');
    assert.equal(cleanCode('123-456', rule), '123456');
    assert.equal(cleanCode('1234 5678', rule), '12345678');
    for (const bad of ['', '123', '123456789', '12a4'])
        assert.equal(cleanCode(bad, rule), null, bad);
});

test('the hint says 4 digits where luchd knows the TV shows 4, else the code from the TV', () => {
    assert.equal(codeRule({...airplay, hint_digits: 4}, T).hint, '4 digits');
    assert.equal(codeRule(airplay, T).hint, 'Code from the TV');
});

test('a Luch receiver\'s code stays six digits, a Miracast sink\'s PIN eight', () => {
    const luch = codeRule({step: 'code', digits: 6}, T);
    assert.equal(cleanCode('123 456', luch), '123456');
    assert.equal(cleanCode('1234', luch), null);
    assert.equal(luch.hint, '123 456');
    const older = codeRule({step: 'code'}, T); // an older luchd
    assert.equal(cleanCode('123456', older), '123456');
    const pin = codeRule({step: 'code', digits: 8}, T);
    assert.equal(cleanCode('1234 5678', pin), '12345678');
    assert.equal(cleanCode('123456', pin), null);
    assert.equal(pin.hint, '1234 5678');
});

test('a code that cannot be the TV\'s says why under the field, one that can says nothing', () => {
    const rule = codeRule(airplay, T);
    for (const bad of ['', '123', '123456789'])
        assert.equal(codeProblem(bad, rule, T), '4 to 8 digits', bad);
    assert.equal(codeProblem('12a4', rule, T), 'Digits only');
    assert.equal(codeProblem('12 34', rule, T), null);
    const luch = codeRule({step: 'code', digits: 6}, T);
    assert.equal(codeProblem('1234', luch, T), '6 digits');
    assert.equal(codeProblem('123 456', luch, T), null);
});
