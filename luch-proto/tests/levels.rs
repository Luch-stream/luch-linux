//! Every row of luch-parity's `spec/levels.json` (copied here as `levels.json`): the text a sender shows next to a
//! TV for a welcome and the pushes after it, a Cast receiver status, a DLNA renderer's answers or a failed query
//! (PROTOCOL.md 4e), and whom the short query asks.

use std::time::Duration;

use luch_proto::levels::{should_ask, Levels};
use serde_json::Value;

fn spec() -> Value {
    serde_json::from_str(include_str!("levels.json")).unwrap()
}

#[test]
fn every_row_of_the_table_reads_the_same() {
    let spec = spec();
    let rows = spec["rows"].as_array().unwrap();
    assert!(rows.len() > 20);
    let mut wrong = Vec::new();
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let mut l = Levels::default();
        for input in row["in"].as_array().unwrap() {
            if let Some(w) = input.get("welcome") {
                l.apply_welcome(w);
            } else if let Some(m) = input.get("msg") {
                l.apply(m);
            } else if let Some(c) = input.get("cast") {
                l.apply_cast(c);
            } else if let Some(d) = input.get("dlna") {
                l.apply_dlna(d["CurrentVolume"].as_str(), d["CurrentMute"].as_str());
            } else if let Some(f) = input.get("failed") {
                l.query_failed(Duration::from_secs_f64(f["heard_s_ago"].as_f64().unwrap()));
            } else {
                panic!("unknown input in {name}");
            }
        }
        let text = row["text"].as_str().unwrap();
        let no_low = row["text_no_low"].as_str().unwrap_or(text);
        if l.text() != text {
            wrong.push(format!("{name}: {:?}, not {text:?}", l.text()));
        }
        if l.text_with(true) != text {
            wrong.push(format!(
                "{name} (🪫): {:?}, not {text:?}",
                l.text_with(true)
            ));
        }
        if l.text_with(false) != no_low {
            wrong.push(format!(
                "{name} (no 🪫): {:?}, not {no_low:?}",
                l.text_with(false)
            ));
        }
        if l.is_empty() && !text.is_empty() {
            wrong.push(format!("{name}: is_empty {}", l.is_empty()));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn whom_the_short_query_asks() {
    let spec = spec();
    let rows = spec["ask"].as_array().unwrap();
    assert!(rows.len() >= 8);
    let mut wrong = Vec::new();
    for r in rows {
        let ago = r["asked_s_ago"].as_f64().map(Duration::from_secs_f64);
        let ask = should_ask(
            r["tls"].as_bool().unwrap(),
            r["connected"].as_bool().unwrap(),
            ago,
        );
        if ask != r["ask"].as_bool().unwrap() {
            wrong.push(format!("{}: {ask}", r["name"]));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
