//! `luchctl ask [list | <name>]`: another device's screen asked for, to be shown here (PROTOCOL.md 4n). luchd looks,
//! asks and says how it goes; here only which device, and Ctrl+C to withdraw.

use futures_util::StreamExt;
use serde_json::Value;

use crate::Luch1Proxy;

/// The rows of ScreenSources as lines.
fn list(rows: &[Value]) -> String {
    if rows.is_empty() {
        return "(no device to ask: Luch must run on it, on this network)\n".into();
    }
    rows.iter()
        .map(|r| {
            format!(
                "{:<38} {:<20} {}\n",
                r["id"].as_str().unwrap_or(""),
                r["name"].as_str().unwrap_or(""),
                r["hint"].as_str().unwrap_or("")
            )
        })
        .collect()
}

/// The devices `key` (a name or an id) can mean; every paired one without a key.
fn hits(rows: &[Value], key: Option<&str>) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    rows.iter()
        .filter(|r| match key {
            Some(k) => {
                r["id"] == k
                    || r["name"]
                        .as_str()
                        .is_some_and(|n| n.to_lowercase() == k.to_lowercase())
            }
            None => r["paired"] == true,
        })
        .map(|r| (text(&r["id"]), text(&r["name"])))
        .collect()
}

pub async fn run(p: &Luch1Proxy<'_>, key: Option<&str>) -> Result<(), String> {
    let e = |e: zbus::Error| e.to_string();
    let rows: Vec<Value> =
        serde_json::from_str(&p.screen_sources().await.map_err(e)?).unwrap_or_default();
    if key == Some("list") {
        print!("{}", list(&rows));
        return Ok(());
    }
    let hits = hits(&rows, key);
    let id = match (hits.as_slice(), key) {
        ([one], _) => one.0.clone(),
        ([], None) => {
            print!("{}", list(&rows));
            return Err("no paired device to ask".into());
        }
        ([], Some(k)) => return Err(format!("no device '{k}' to ask (see `luchctl ask list`)")),
        _ => {
            print!("{}", list(&rows));
            return Err("several devices can be asked: name one".into());
        }
    };
    // Listened to before the request: it says how it goes only by this signal.
    let mut states = p.receive_screen_request_changed().await.map_err(e)?;
    p.request_screen(&id).await.map_err(e)?;
    loop {
        let signal = tokio::select! {
            s = states.next() => s.ok_or("luchd is gone")?,
            _ = tokio::signal::ctrl_c() => {
                return p.cancel_screen_request(&id).await.map_err(e);
            }
        };
        let Ok(a) = signal.args() else { continue };
        if a.id != id {
            continue;
        }
        let v: Value = serde_json::from_str(a.state).unwrap_or_default();
        let text = v["text"].as_str().unwrap_or_default().to_string();
        match v["state"].as_str() {
            Some("connecting" | "asking" | "yes") => println!("{text}"),
            Some("started") => {
                println!("{text}");
                return Ok(());
            }
            _ => return Err(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_device_is_named_by_its_name_or_id_and_only_a_paired_one_goes_unnamed() {
        let rows = [
            json!({"id": "a", "name": "Телефон", "paired": true}),
            json!({"id": "b", "name": "New laptop", "paired": false, "hint": "Show something first"}),
        ];
        let of = |key| {
            hits(&rows, key)
                .into_iter()
                .map(|h| h.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(of(None), ["a"]);
        assert_eq!(of(Some("телефон")), ["a"]);
        assert_eq!(of(Some("b")), ["b"]);
        assert!(of(Some("c")).is_empty());
        let said = list(&rows);
        assert!(said.contains("New laptop") && said.contains("Show something first"));
        assert!(list(&[]).contains("no device"));
    }
}
