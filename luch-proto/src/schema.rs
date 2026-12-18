//! protocol/schema (luch-android's, copied into `luch-proto/protocol` with its `sync.sh`): checks a message against
//! its JSON Schema, for the tests of every program that sends one (luch-recv, luchd, luch-win). Only with the `schema`
//! feature; nothing of it goes into a program.

use jsonschema::{Retrieve, Uri, Validator};
use serde_json::Value;

const BASE: &str = "https://luch.altlinux.team/protocol/schema/";

/// The schemas, by message.
pub const SCHEMAS: [(&str, &str); 22] = [
    ("common", include_str!("../protocol/schema/common.json")),
    ("welcome", include_str!("../protocol/schema/welcome.json")),
    ("hello", include_str!("../protocol/schema/hello.json")),
    ("display", include_str!("../protocol/schema/display.json")),
    ("start", include_str!("../protocol/schema/start.json")),
    ("error", include_str!("../protocol/schema/error.json")),
    ("device", include_str!("../protocol/schema/device.json")),
    (
        "screen_request",
        include_str!("../protocol/schema/screen_request.json"),
    ),
    (
        "screen_answer",
        include_str!("../protocol/schema/screen_answer.json"),
    ),
    (
        "show_state",
        include_str!("../protocol/schema/show_state.json"),
    ),
    (
        "media_cmd",
        include_str!("../protocol/schema/media_cmd.json"),
    ),
    (
        "report_started",
        include_str!("../protocol/schema/report_started.json"),
    ),
    ("calls", include_str!("../protocol/schema/calls.json")),
    ("call_cmd", include_str!("../protocol/schema/call_cmd.json")),
    ("contacts", include_str!("../protocol/schema/contacts.json")),
    (
        "calls_setup",
        include_str!("../protocol/schema/calls_setup.json"),
    ),
    ("calls_bt", include_str!("../protocol/schema/calls_bt.json")),
    (
        "call_voice",
        include_str!("../protocol/schema/call_voice.json"),
    ),
    (
        "sender_stats",
        include_str!("../protocol/schema/sender_stats.json"),
    ),
    (
        "camera_start",
        include_str!("../protocol/schema/camera_start.json"),
    ),
    (
        "camera_state",
        include_str!("../protocol/schema/camera_state.json"),
    ),
    (
        "camera_set",
        include_str!("../protocol/schema/camera_set.json"),
    ),
];

/// The schema of `message` ("welcome"), as JSON.
pub fn schema(message: &str) -> Value {
    let (_, text) = SCHEMAS
        .iter()
        .find(|(m, _)| *m == message)
        .unwrap_or_else(|| panic!("no schema for {message}"));
    serde_json::from_str(text).expect("a schema is JSON")
}

/// The other schemas a schema's `$ref`s name, from the copy here, never from the network.
struct Here;

impl Retrieve for Here {
    fn retrieve(
        &self,
        uri: &Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let name = uri
            .as_str()
            .strip_prefix(BASE)
            .and_then(|n| n.strip_suffix(".json"))
            .ok_or_else(|| format!("not one of the protocol's schemas: {uri}"))?;
        Ok(schema(name))
    }
}

fn validator(message: &str) -> Validator {
    jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .with_retriever(Here)
        .build(&schema(message))
        .expect("the schema compiles")
}

/// What is wrong with `value` as a `message` ("welcome"): one line per fault, with where it is; empty when it
/// validates.
pub fn errors(message: &str, value: &Value) -> Vec<String> {
    validator(message)
        .iter_errors(value)
        .map(|e| format!("{}: {e}", e.instance_path()))
        .collect()
}

/// Panics, saying what is wrong, unless `value` validates as `message`.
#[track_caller]
pub fn assert_valid(message: &str, value: &Value) {
    let e = errors(message, value);
    assert!(
        e.is_empty(),
        "not a valid {message} (protocol/schema/{message}.json):\n  {}\n{}",
        e.join("\n  "),
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
}
