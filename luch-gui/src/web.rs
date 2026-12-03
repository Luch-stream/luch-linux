//! The web receiver: a browser opens luchd's address and watches, once the person allows it (`WebClients`).

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Browser {
    /// The request while waiting, the browser's id once allowed.
    pub id: String,
    pub name: String,
    pub address: String,
    /// Shown on its page too, while it waits.
    pub code: Option<String>,
}

pub fn parse(json: &str) -> Vec<Browser> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
    v.as_array()
        .into_iter()
        .flatten()
        .map(|b| Browser {
            id: text(&b["id"]),
            name: text(&b["name"]),
            address: text(&b["address"]),
            code: (b["waiting"] == true).then(|| text(&b["code"])),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_waiting_and_one_allowed() {
        let b = parse(
            r#"[{"id":"r1","name":"TV browser","address":"192.0.2.9","code":"4821","waiting":true},
                {"id":"a1","name":"Tablet","address":"192.0.2.8","allowed":1,"used":2}]"#,
        );
        assert_eq!(b[0].code.as_deref(), Some("4821"));
        assert_eq!(b[1].code, None);
    }
}
