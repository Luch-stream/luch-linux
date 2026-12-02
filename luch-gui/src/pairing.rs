//! Pairing with a receiver: the first show on it needs the code it puts on its screen.

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The person at the receiver has to allow the connection first.
    Allow,
    /// The receiver shows the code.
    Code,
    Paired,
    /// With luchd's reason, in words.
    Failed(String),
    /// Nothing is under way.
    Idle,
}

impl Step {
    /// The state of `Pairing(id)` and `PairChanged`.
    pub fn parse(json: &str) -> Step {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        match v["step"].as_str() {
            Some("allow") => Step::Allow,
            Some("code") => Step::Code,
            Some("paired") => Step::Paired,
            Some("failed") => Step::Failed(v["reason"].as_str().unwrap_or_default().into()),
            _ => Step::Idle,
        }
    }
}

/// luchd refuses a call to a receiver it has not paired with yet: "… asks for pairing … (`luchctl pair <id>`)".
/// Returns the id to pair with and whether the receiver waits to be allowed first.
pub fn refusal(message: &str) -> Option<(String, Step)> {
    if !message.contains("asks for pairing") {
        return None;
    }
    let start = message.find("`luchctl pair ")? + "`luchctl pair ".len();
    let id = &message[start..start + message[start..].find('`')?];
    let step = if message.contains("allow it on the TV") {
        Step::Allow
    } else {
        Step::Code
    };
    Some((id.into(), step))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_luchd_names() {
        assert_eq!(Step::parse(r#"{"step":"allow"}"#), Step::Allow);
        assert_eq!(Step::parse(r#"{"step":"code","digits":6}"#), Step::Code);
        assert_eq!(Step::parse(r#"{"step":"paired"}"#), Step::Paired);
        assert_eq!(
            Step::parse(r#"{"step":"failed","reason":"wrong code"}"#),
            Step::Failed("wrong code".into())
        );
        assert_eq!(Step::parse(r#"{"step":"none"}"#), Step::Idle);
    }

    #[test]
    fn the_refusal_names_the_receiver() {
        assert_eq!(
            refusal(
                "Living room TV asks for pairing: enter the code it shows (`luchctl pair 0b6f-tv`)"
            ),
            Some(("0b6f-tv".into(), Step::Code))
        );
        assert_eq!(
            refusal("TV asks for pairing: allow it on the TV, then enter the code it shows (`luchctl pair a`)"),
            Some(("a".into(), Step::Allow))
        );
        assert_eq!(refusal("receiver went away"), None);
    }
}
