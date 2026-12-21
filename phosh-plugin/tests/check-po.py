#!/usr/bin/env python3
# The tile's translations (po/): the template holds every word of the files in POTFILES.in (xgettext, as meson's
# phosh-plugin-luch-pot writes it), and every language of LINGUAS has exactly the template's words, each with the
# same printf arguments, and compiles (msgfmt --check).
# SPDX-License-Identifier: GPL-3.0-or-later
import os
import re
import subprocess
import sys
import tempfile

root = sys.argv[1]
po_dir = os.path.join(root, 'po')
DOMAIN = 'phosh-plugin-luch'


def entries(path):
    """msgid -> msgstr of a .po/.pot, without the header."""
    out, key, cur = {}, None, None
    for line in open(path, encoding='utf-8'):
        line = line.rstrip('\n')
        m = re.match(r'(msgid|msgstr) "(.*)"$', line)
        if m:
            key = m.group(1)
            if key == 'msgid':
                cur = [m.group(2), '']
            else:
                cur[1] = m.group(2)
                out[cur[0]] = cur[1]
        elif line.startswith('"') and cur is not None:
            if key == 'msgid':
                cur[0] += line[1:-1]
            else:
                cur[1] += line[1:-1]
                out[cur[0]] = cur[1]
    out.pop('', None)
    return out


def args(s):
    return re.findall(r'%[-+ #0]*\d*(?:\.\d+)?[a-zA-Z]', s.replace('%%', ''))


failed = []
sources = [l.strip() for l in open(os.path.join(po_dir, 'POTFILES.in')) if l.strip() and not l.startswith('#')]
with tempfile.TemporaryDirectory() as tmp:
    fresh = os.path.join(tmp, 'fresh.pot')
    subprocess.run(['xgettext', '--from-code=UTF-8', '--keyword=_', '--keyword=N_', '--add-comments',
                    '-o', fresh, *sources], cwd=root, check=True)
    code = set(entries(fresh))
    pot = set(entries(os.path.join(po_dir, DOMAIN + '.pot')))
    if code != pot:
        failed.append(f'{DOMAIN}.pot is not the code\'s words (meson compile phosh-plugin-luch-pot): '
                      f'missing {sorted(code - pot)}, gone {sorted(pot - code)}')
    for lang in open(os.path.join(po_dir, 'LINGUAS')).read().split():
        po = os.path.join(po_dir, lang + '.po')
        words = entries(po)
        if set(words) != code:
            failed.append(f'{lang}.po: missing {sorted(code - set(words))}, gone {sorted(set(words) - code)}')
        for msgid, msgstr in words.items():
            if not msgstr:
                failed.append(f'{lang}.po: {msgid!r} has no translation')
            elif args(msgid) != args(msgstr):
                failed.append(f'{lang}.po: {msgid!r} -> {msgstr!r}: arguments {args(msgid)} != {args(msgstr)}')
        r = subprocess.run(['msgfmt', '--check', '-o', os.devnull, po], capture_output=True, text=True)
        if r.returncode != 0:
            failed.append(f'{lang}.po: msgfmt --check: {r.stderr.strip()}')

for f in failed:
    print(f)
sys.exit(1 if failed else 0)
