# The protocol as JSON Schema

`PROTOCOL.md` says what the control messages mean; `schema/` says exactly what they look like, one JSON Schema
(draft 2020-12) per message, and is the source every implementation's types and checks come from. A message with a
schema here is checked in every repository: what a receiver or sender sends must validate, and every reader must take
the examples here and what older versions sent.

| Path | What |
|---|---|
| `schema/<message>.json` | the message: `welcome`, `hello`, `display`, `start`, `error`, `screen_request`, `screen_answer`, `report_started`, `show_state`, `media_cmd`, `camera_start`, `camera_state`, `camera_set`, `calls`, `call_cmd`, `call_voice`, `calls_setup`, `calls_bt`, `contacts` (and the rest of the schema directory); `common.json` holds the shared pieces (sizes, modes, MIME types, the `show` of 4o) |
| `examples/<message>/` | messages that must validate: what each receiver or sender sends today |
| `legacy/<message>/` | what older versions really sent: must **not** validate (nobody may send it again), but every reader must still read it (`legacy/welcome/README.md` says how) |
| `invalid/<message>/` | messages that must not validate, so that every validator is seen to refuse them for the same reasons |
| `check.py` | the full check with Python's `jsonschema` (CI); `check.py <message> FILE...` checks messages an implementation wrote |
| `sync.sh` | copies all of this into another repository (luch-linux `luch-proto/protocol`, luch-mac `protocol`), with the commit it came from |

## Rules

- **Senders and receivers send what validates.** Objects whose fields are all known say `additionalProperties:
  false`, so a field nobody wrote down here fails the check: add it to the schema (and `PROTOCOL.md`) with the code.
- **Readers are lenient field by field.** A field of the wrong type reads as absent, the rest of the message as usual;
  an unknown field is ignored (PROTOCOL.md 3). A reader also takes every file in `legacy/` and gets the meaning its
  README gives.
- **Optional unless required.** `required` lists what every version has always sent; everything else may be missing,
  and a missing flag is "unknown", not `false`.
- **Units** are in the field's name (`_ms`, `_mah`, `_port`) or its `description`.
- **Keywords**: only those `check.py` lists in `KEYWORDS` (types, `const`, `enum`, `pattern`, lengths and bounds (`minItems`/`maxItems` too),
  `properties`, `required`, `additionalProperties`, `patternProperties`, `propertyNames`, `items`, `uniqueItems`,
  `oneOf`, `anyOf`, `allOf`, `not`, `if`/`then`, local and `common.json` `$ref`s). The Swift tests validate with a
  small validator of their own that knows exactly these; `check.py` fails on any other.

## Who checks what

| Repository | Types | Check |
|---|---|---|
| luch-android | `org.json` by hand | `WelcomeSchemaTest` (JVM, networknt json-schema-validator): the welcome `ControlServer` builds and the `display` message validate; CI runs `check.py` |
| luch-linux | `luch-proto` `msg` (serde), copy in `luch-proto/protocol` | `luch-proto` tests: every example and legacy file reads, examples round-trip, the `jsonschema` crate agrees with `check.py`; `luch-recv`'s welcome, `luch-proto`'s `hello`/`start`, `luchd`'s start for a group's member and its browser receiver's welcome validate; `luchd` reads the welcome as `msg::Welcome`; CI checks the copy is this one at `SOURCE` |
| luch-win | `luch-proto` `msg` (the welcome is built as `msg::Welcome`) | the receiver's welcome and `display` (`receiver::tests`) and a group member's `start` (`sync::tests`) validate, with `luch-proto`'s `schema` feature |
| luch-mac | `ControlProtocol.swift` from `Tools/gen-protocol.py`, which reads `protocol/schema` | `SchemaTests`: `ReceiveCaps`' welcome and the `start`s `StartMessage` makes validate, every example and legacy file decodes with nothing left over; CI checks the copy is this one at `SOURCE` and the generated file is up to date |

## Adding a message

Write `schema/<t>.json` (`$id` `https://luch.altlinux.team/protocol/schema/<t>.json`, `title` the type's name in code),
put what each implementation sends in `examples/<t>/`, a few wrong ones in `invalid/<t>/`, run `check.py`, then
`sync.sh` into luch-linux and luch-mac and use the types there.
