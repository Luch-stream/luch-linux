//! What a pairing state (luchd's `Pairing` and `PairChanged`, its `step`) asks the person to type, and where a lone
//! number typed (`luchctl pair 1234`) may go. Shared by luchctl and luchd's parity driver (luch-parity's
//! spec/pair_codes.json, `asks`).

/// What a step asks to be typed here: "code" (the TV shows it) or "password" (an AirPlay device's, set by its owner);
/// None for any other step ("none", "allow", "paired", "failed"), which asks for nothing typed.
pub fn asked(step: &str) -> Option<&'static str> {
    match step {
        "code" => Some("code"),
        "password" => Some("password"),
        _ => None,
    }
}

/// Whether a lone number typed may go to a TV at `step`: only to one showing its code. A password is given only by
/// name (`pair <id> <password>`) or in a password field: a lone number at step "password" would be kept as an
/// AirPlay 1 password.
pub fn takes_lone_number(step: &str) -> bool {
    asked(step) == Some("code")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lone_number_goes_only_to_a_code_on_the_tv() {
        assert!(takes_lone_number("code"));
        for step in ["password", "none", "allow", "paired", "failed", ""] {
            assert!(!takes_lone_number(step), "{step}");
        }
        assert_eq!(asked("password"), Some("password"));
        assert_eq!(asked("code"), Some("code"));
        assert_eq!(asked("allow"), None);
    }
}
