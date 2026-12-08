#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Checks the protocol's JSON Schemas (protocol/schema) with a full draft 2020-12 validator.

  check.py                       every schema is valid, uses only the keywords of README.md, takes every example in
                                 examples/<message>/ and refuses every file in invalid/<message>/ and legacy/<message>/
  check.py <message> FILE...     FILEs (messages an implementation sent, one JSON object each) validate as <message>

Needs `jsonschema` (pip install jsonschema, or: uv run --with jsonschema protocol/check.py).
"""
import json
import pathlib
import sys

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

HERE = pathlib.Path(__file__).resolve().parent
SCHEMA = HERE / "schema"

# The keywords the schemas may use: what every implementation's validator (the Swift one in luch-mac is a small one of
# its own) understands. Annotations (title, description, examples, $comment) mean nothing to validation.
KEYWORDS = {
    "$schema", "$id", "$ref", "$defs", "$comment", "title", "description", "examples",
    "type", "const", "enum", "pattern", "minLength", "maxLength", "minItems", "maxItems", "minimum", "maximum", "exclusiveMinimum",
    "properties", "required", "additionalProperties", "patternProperties", "propertyNames",
    "items", "uniqueItems", "oneOf", "anyOf", "allOf", "not", "if", "then",
}
# Where a schema keeps schemas by name rather than keywords.
NAMED = {"properties", "patternProperties", "$defs"}


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def registry():
    resources = []
    for p in sorted(SCHEMA.glob("*.json")):
        s = load(p)
        resources.append((s["$id"], Resource.from_contents(s)))
    return Registry().with_resources(resources)


def validator(message, reg):
    schema = load(SCHEMA / f"{message}.json")
    return Draft202012Validator(schema, registry=reg)


def unknown_keywords(node, where):
    bad = []
    if isinstance(node, dict):
        for k, v in node.items():
            if k not in KEYWORDS:
                bad.append(f"{where}: {k}")
            if k in NAMED:
                for name, sub in v.items():
                    bad += unknown_keywords(sub, f"{where}/{k}/{name}")
            elif k not in ("enum", "const", "examples", "required"):
                bad += unknown_keywords(v, f"{where}/{k}")
    elif isinstance(node, list):
        for i, v in enumerate(node):
            bad += unknown_keywords(v, f"{where}/{i}")
    return bad


def errors(v, instance):
    return [f"{'/'.join(map(str, e.absolute_path)) or '(top)'}: {e.message}" for e in v.iter_errors(instance)]


def check_all():
    reg = registry()
    failed = 0
    for p in sorted(SCHEMA.glob("*.json")):
        s = load(p)
        Draft202012Validator.check_schema(s)
        for b in unknown_keywords(s, p.name):
            print(f"FAIL {b}: not one of the keywords every validator knows (README.md)")
            failed += 1
    messages = sorted(p.stem for p in SCHEMA.glob("*.json") if p.stem != "common")
    for m in messages:
        v = validator(m, reg)
        for p in sorted((HERE / "examples" / m).glob("*.json")):
            e = errors(v, load(p))
            if e:
                failed += 1
                print(f"FAIL examples/{m}/{p.name} should validate:\n  " + "\n  ".join(e))
        for kind in ("invalid", "legacy"):
            for p in sorted((HERE / kind / m).glob("*.json")):
                if not errors(v, load(p)):
                    failed += 1
                    print(f"FAIL {kind}/{m}/{p.name} should not validate")
    print(f"{len(messages)} messages, {'all good' if not failed else f'{failed} failures'}")
    return 1 if failed else 0


def check_files(message, files):
    v = validator(message, registry())
    failed = 0
    for f in files:
        e = errors(v, load(f))
        if e:
            failed += 1
            print(f"FAIL {f}:\n  " + "\n  ".join(e))
    print(f"{len(files)} {message} messages, {'all valid' if not failed else f'{failed} invalid'}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(check_files(sys.argv[1], sys.argv[2:]) if len(sys.argv) > 2 else check_all())
