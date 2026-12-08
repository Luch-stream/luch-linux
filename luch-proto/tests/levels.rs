//! Every row of luch-parity's `spec/levels.json` (copied here as `levels.json`): the text a sender shows next to a
//! TV for a welcome and the pushes after it, a Cast receiver status or a DLNA renderer's answers (PROTOCOL.md 4e).

use luch_proto::levels::Levels;
use serde_json::Value;

#[test]
fn every_row_of_the_table_reads_the_same() {
    let spec: Value = serde_json::from_str(include_str!("levels.json")).unwrap();
    let rows = spec["rows"].as_array().unwrap();
    assert!(rows.len() > 20);
    for row in rows {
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
            } else {
                panic!("unknown input in {}", row["name"]);
            }
        }
        assert_eq!(l.text(), row["text"].as_str().unwrap(), "{}", row["name"]);
        assert_eq!(l.is_empty(), l.text().is_empty(), "{}", row["name"]);
    }
}
