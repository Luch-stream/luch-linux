//! Pairing with a receiver: the first show on it needs the code it puts on its screen.

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The person at the receiver has to allow the connection first.
    Allow,
    /// The receiver shows the code.
    Code,
    /// An AirPlay device asks for its password (set by its owner, not shown).
    Password,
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
            Some("password") => Step::Password,
            Some("paired") => Step::Paired,
            Some("failed") => Step::Failed(v["reason"].as_str().unwrap_or_default().into()),
            _ => Step::Idle,
        }
    }
}

/// How many digits the code `id`'s TV shows may have: a Luch receiver's six; an AirPlay TV's as many as the TV makes
/// it (4 on an Apple TV or an LG, more on others: luchd's airplay::CODE_DIGITS); a Miracast sink's PIN eight.
pub fn code_digits(id: &str) -> std::ops::RangeInclusive<usize> {
    match id.split_once(':').map(|(kind, _)| kind) {
        Some("airplay") => 4..=8,
        Some("miracast") => 8..=8,
        _ => 6..=6,
    }
}

/// How many digits a TV's code likely has, from its pairing state (`hint_digits`): a hint for the field, never a limit.
pub fn hint(json: &str) -> Option<usize> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v["hint_digits"].as_u64().map(|n| n as usize)
}

/// How long the TV still refuses tries before it takes the code on its screen (`wait_s` of its pairing state: an
/// LG in HomeKit's backoff), in seconds; None when it takes the code now.
pub fn wait(json: &str) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v["wait_s"].as_u64().filter(|s| *s > 0)
}

/// A TV reached by AirPlay: it has no Connect; it shows a new code when the show is asked for again.
pub fn airplay(id: &str) -> bool {
    id.starts_with("airplay:")
}

/// luchd refuses a call to a receiver it has not paired with yet: "… asks for pairing … (`luchctl pair <id>`)", or
/// an AirPlay device's "… asks for its AirPlay password: `luchctl pair <id> <password>`". Returns the id to pair with
/// and what it waits for: to be allowed first, its code, or its password.
pub fn refusal(message: &str) -> Option<(String, Step)> {
    let step = if message.contains("asks for its AirPlay password") {
        Step::Password
    } else if !message.contains("asks for pairing") {
        return None;
    } else if message.contains("allow it on the TV") {
        Step::Allow
    } else {
        Step::Code
    };
    let start = message.find("`luchctl pair ")? + "`luchctl pair ".len();
    let rest = &message[start..];
    let id = &rest[..rest.find(['`', ' '])?];
    Some((id.into(), step))
}

/// luchd's refusal of an AirPlay 1 password kept unchecked, at the next show ("… asks for its AirPlay password
/// again, the one typed did not work: `luchctl pair …`"): its words before the command, for the password field.
pub fn password_refused(message: &str) -> Option<&str> {
    if !message.contains("asks for its AirPlay password again") {
        return None;
    }
    let end = message.find(": `luchctl pair ").unwrap_or(message.len());
    Some(message[..end].trim())
}

/// Failures said in luchd's own words, the step in them: a wrong code, the lockout, and what the person can do
/// something about (what to allow on the TV, its paired devices, a busy TV), which "try again" would hide.
const KEEP_THEIR_WORDS: &[&str] = &[
    "code or password is wrong",
    "refuses new tries",
    "Anyone on the Same Network",
    "lets only the people of its Apple Home",
    "asks for a code first",
    "does not take the fixed code",
    "cannot take more paired devices",
    "busy playing for another device",
];

/// An AirPlay TV's pairing that failed at a step of HomeKit's pair-setup or pair-verify, as luchd's words name it
/// ("… (M6)"): the words for it (`pair-step-*` in lang/, with `$step`) and the step. None for any other failure, and
/// for the two said as before: a wrong code (pair-wrong, the step in luchd's words under it) and the lockout.
pub fn failed_step(reason: &str) -> Option<(&'static str, String)> {
    // The last one named: luchd puts it after its words, a TV's own name comes first.
    let (_, step) = ["pin-start", "M2", "M4", "M6", "V2", "V4"]
        .into_iter()
        .filter_map(|s| reason.rfind(&format!("({s})")).map(|at| (at, s)))
        .max_by_key(|(at, _)| *at)?;
    if KEEP_THEIR_WORDS.iter().any(|w| reason.contains(w)) {
        return None;
    }
    let key = if step == "pin-start" && reason.contains("did not show a code") {
        "pair-step-pin-start"
    } else if reason.contains("busy pairing with another device") {
        "pair-step-busy"
    } else if reason.contains("does not pair now") {
        "pair-step-unavailable"
    } else if reason.contains("did not start the pairing") {
        "pair-step-start"
    } else if reason.contains("could not prove it knows the code") {
        "pair-step-proof"
    } else if reason.contains("did not confirm itself at the last step") {
        "pair-step-last"
    } else if reason.contains("no longer knows this") && step.starts_with('V') {
        "pair-step-verify"
    } else {
        // Any other step it ended at (an error the TV answered, the connection gone): the step, not a wrong code.
        "pair-step-other"
    };
    Some((key, step.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// luchd's words for each step an AirPlay pairing failed at (as luchd's airplay tests make them), and the two
    /// failures that keep their own words.
    #[test]
    fn a_pairing_step_that_failed_is_named() {
        for (reason, key, step) in [
            (
                "LG TV: the TV did not show a code: it answered the request to show a code with 500 (pin-start)",
                "pair-step-pin-start",
                "pin-start",
            ),
            ("LG TV: it is busy pairing with another device (M2)", "pair-step-busy", "M2"),
            ("LG TV: it does not pair now (M2)", "pair-step-unavailable", "M2"),
            ("LG TV: the TV did not start the pairing: it sent no salt (M2)", "pair-step-start", "M2"),
            ("LG TV: the TV could not prove it knows the code (M4)", "pair-step-proof", "M4"),
            (
                "LG TV: the TV did not confirm itself at the last step: its answer did not open (M6)",
                "pair-step-last",
                "M6",
            ),
            (
                "LG TV: it no longer knows this computer: the TV is not the one paired with (V2); pair again",
                "pair-step-verify",
                "V2",
            ),
        ] {
            assert_eq!(failed_step(reason), Some((key, step.into())), "{reason}");
        }
        assert_eq!(
            failed_step("LG TV: the code or password is wrong (M4)"),
            None
        );
        assert_eq!(
            failed_step("LG TV: it refuses new tries for a while after wrong codes (M2): try again in 4 min"),
            None
        );
        assert_eq!(failed_step("wrong code"), None);
        assert_eq!(
            failed_step("LG TV: it refused this computer: ... \"Anyone on the Same Network\" ... (pin-start)"),
            None
        );
        assert_eq!(
            failed_step("LG TV: it cannot take more paired devices (M2)"),
            None
        );
        assert_eq!(
            failed_step("LG TV: it is busy playing for another device (M2)"),
            None
        );
        assert_eq!(
            failed_step("LG (M2): it answered /pair-setup with 500 (M6)"),
            Some(("pair-step-other", "M6".into()))
        );
    }

    #[test]
    fn the_hint_is_read_from_the_state() {
        assert_eq!(
            hint(
                r#"{"step":"code","way":"airplay","min_digits":4,"max_digits":8,"hint_digits":4}"#
            ),
            Some(4)
        );
        assert_eq!(
            hint(r#"{"step":"code","way":"airplay","min_digits":4,"max_digits":8}"#),
            None
        );
        assert_eq!(hint(r#"{"step":"code","digits":6}"#), None);
    }

    #[test]
    fn the_tvs_wait_is_read_from_the_state() {
        assert_eq!(
            wait(r#"{"step":"code","way":"airplay","min_digits":4,"max_digits":8,"wait_s":30}"#),
            Some(30)
        );
        assert_eq!(wait(r#"{"step":"code","way":"airplay","wait_s":0}"#), None);
        assert_eq!(wait(r#"{"step":"code","way":"airplay"}"#), None);
    }

    #[test]
    fn codes_are_as_long_as_the_tv_makes_them() {
        assert_eq!(code_digits("0b6f-tv"), 6..=6);
        assert_eq!(code_digits("airplay:a0b1c2d3e4f5"), 4..=8);
        assert_eq!(code_digits("miracast:3c-55"), 8..=8);
    }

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
        assert_eq!(
            Step::parse(r#"{"step":"password","way":"airplay"}"#),
            Step::Password
        );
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
        assert_eq!(
            refusal("Den speaker asks for its AirPlay password: `luchctl pair airplay:a0b1c2d3e4f5 <password>`"),
            Some(("airplay:a0b1c2d3e4f5".into(), Step::Password))
        );
    }
}
