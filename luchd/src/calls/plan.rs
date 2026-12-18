//! Where a call's commands and its voice go (PROTOCOL.md 4r, "Voice over Bluetooth"): through the computer's
//! hands-free link to the phone when there is one, so that the phone sends the voice here as to a headset, else over
//! Luch, the voice staying on the phone ("control only"). Decisions only, nothing done here.

use luch_proto::calls::{Call, ACTIVE, DIALING, HELD, RINGING};

/// A call as the hands-free service (telephony.rs) tells it.
#[derive(Clone, PartialEq, Default)]
pub struct HfCall {
    /// Its D-Bus object.
    pub path: String,
    /// oFono's words, PipeWire's too: `incoming`, `waiting`, `dialing`, `alerting`, `active`, `held`, `disconnected`.
    pub state: String,
    /// CLIP's number, when the phone gave one.
    pub number: Option<String>,
}

/// A phone this computer is the hands-free of.
#[derive(Clone, PartialEq, Default)]
pub struct Gateway {
    pub path: String,
    /// The phone's Bluetooth name, when the service says it.
    pub name: Option<String>,
    pub calls: Vec<HfCall>,
}

/// What the hands-free service has now.
#[derive(Clone, PartialEq, Default)]
pub struct Hands {
    /// `pipewire` or `ofono`; None: no telephony service runs.
    pub service: Option<&'static str>,
    pub gateways: Vec<Gateway>,
}

/// A step for the caller to take.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Answer or hang up this hands-free call.
    HfCall(String),
    /// Dial, send tones or hang up everything on this gateway.
    HfGateway(String),
    /// `call_cmd` over Luch: the voice stays on the phone, for the reason given.
    Luch(String),
}

pub const NO_SERVICE: &str =
    "control only: no Bluetooth telephony service runs on this computer (PipeWire 1.4 with \
                              the hands-free role, or oFono), so the voice stays on the phone";
pub const NO_LINK: &str =
    "control only: this computer is not the phone's Bluetooth hands-free now, so the voice \
                           stays on the phone";

/// Two numbers that are one: the same digits, or the same last ones (10 at most, 7 at least) where one has a
/// country code or a trunk prefix the other has not (`+7 912…` and `8 912…`).
pub fn same_number(a: &str, b: &str) -> bool {
    let d = |s: &str| -> Vec<char> { s.chars().filter(char::is_ascii_digit).collect() };
    let (a, b) = (d(a), d(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let n = a.len().min(b.len()).min(10);
    n >= 7 && a[a.len() - n..] == b[b.len() - n..]
}

/// Whether a hands-free call's state is the Luch call's.
fn same_state(luch: &str, hf: &str) -> bool {
    match luch {
        RINGING => matches!(hf, "incoming" | "waiting"),
        DIALING => matches!(hf, "dialing" | "alerting"),
        // An Android phone says `active` for a call it dials too (4r).
        ACTIVE => matches!(hf, "active" | "dialing" | "alerting"),
        HELD => hf == "held",
        _ => false,
    }
}

fn names(g: &Gateway, bt_name: Option<&str>) -> bool {
    matches!((g.name.as_deref(), bt_name), (Some(a), Some(b)) if a.trim().eq_ignore_ascii_case(b.trim()))
}

/// The phone's gateway: the one of its Bluetooth name, else the only one there is when none is named otherwise.
pub fn gateway<'a>(hands: &'a Hands, bt_name: Option<&str>) -> Option<&'a Gateway> {
    if let Some(g) = hands.gateways.iter().find(|g| names(g, bt_name)) {
        return Some(g);
    }
    match hands.gateways.as_slice() {
        // Another phone's by its name: not this one's.
        [g] if g.name.is_none() || bt_name.is_none() => Some(g),
        _ => None,
    }
}

/// The hands-free call that is `call`: in its state with its number; else, when a number is unknown on either side,
/// the only call in that state on the phone's own gateway, or anywhere when that leaves one.
pub fn hf_call<'a>(hands: &'a Hands, bt_name: Option<&str>, call: &Call) -> Option<&'a HfCall> {
    let in_state = |g: &'a Gateway| -> Vec<&'a HfCall> {
        g.calls
            .iter()
            .filter(|c| same_state(&call.state, &c.state))
            .collect()
    };
    let all: Vec<&'a HfCall> = hands.gateways.iter().flat_map(in_state).collect();
    if let Some(n) = call.number.as_deref() {
        let same: Vec<&&'a HfCall> = all
            .iter()
            .filter(|c| c.number.as_deref().is_some_and(|m| same_number(n, m)))
            .collect();
        if let [c] = same.as_slice() {
            return Some(**c);
        }
    }
    // A number on both sides that differs is another call.
    let one = |of: Vec<&'a HfCall>| -> Option<&'a HfCall> {
        let fit: Vec<&'a HfCall> = of
            .into_iter()
            .filter(|c| call.number.is_none() || c.number.is_none())
            .collect();
        match fit.as_slice() {
            [c] => Some(*c),
            _ => None,
        }
    };
    if let Some(g) = hands.gateways.iter().find(|g| names(g, bt_name)) {
        return one(in_state(g));
    }
    one(all)
}

fn why_not(hands: &Hands) -> String {
    match hands.service {
        None => NO_SERVICE.into(),
        Some(_) => NO_LINK.into(),
    }
}

/// Answer, decline or hang up `call`: on the hands-free link when the call is seen there.
pub fn on_call(hands: &Hands, bt_name: Option<&str>, call: &Call) -> Step {
    match hf_call(hands, bt_name, call) {
        Some(c) => Step::HfCall(c.path.clone()),
        None => Step::Luch(why_not(hands)),
    }
}

/// Dial: through the phone's gateway when it is known, so that the voice comes here.
pub fn dial(hands: &Hands, bt_name: Option<&str>) -> Step {
    match gateway(hands, bt_name) {
        Some(g) => Step::HfGateway(g.path.clone()),
        None => Step::Luch(why_not(hands)),
    }
}

/// Tones: the phone's own way when it has one (`can` lists `tones`), else the hands-free link, else nothing can.
/// The state to tell of `call`: Android says `active` for a call it dials from the start (4r), the hands-free link
/// tells it truly (`dialing`, `alerting` until the other end answers): a call the link has still going out is
/// `dialing`.
pub fn state<'a>(hands: &Hands, bt_name: Option<&str>, call: &'a Call) -> &'a str {
    match hf_call(hands, bt_name, call) {
        Some(c) if call.state == ACTIVE && matches!(c.state.as_str(), "dialing" | "alerting") => {
            DIALING
        }
        _ => &call.state,
    }
}

pub fn tones(
    hands: &Hands,
    bt_name: Option<&str>,
    can_tones: bool,
    call: &Call,
) -> Result<Step, String> {
    if can_tones {
        return Ok(Step::Luch(String::new()));
    }
    // The link refuses tones before the other end answers (PipeWire: InvalidState); said plainly instead.
    if state(hands, bt_name, call) == DIALING {
        return Err("the call is not answered yet: tones go once it is".into());
    }
    let of_call = hands
        .gateways
        .iter()
        .find(|g| hf_call(hands, bt_name, call).is_some_and(|c| g.calls.contains(c)));
    match of_call.or_else(|| gateway(hands, bt_name)) {
        Some(g) => Ok(Step::HfGateway(g.path.clone())),
        None => Err(format!(
            "this phone sends tones only as a Bluetooth hands-free's ({})",
            why_not(hands).trim_start_matches("control only: ")
        )),
    }
}

/// Where the voice of `call` is, for Calls: `hfp` when the hands-free link has the call (or would take it when
/// answered here), `luch` when its voice runs over Luch, else `phone` with why.
pub fn voice(
    hands: &Hands,
    bt_name: Option<&str>,
    call: &Call,
    over_luch: bool,
) -> (&'static str, String) {
    if over_luch {
        return ("luch", "experimental: the voice runs over Luch".into());
    }
    match hf_call(hands, bt_name, call) {
        Some(_) => (
            "hfp",
            format!(
                "over Bluetooth hands-free ({})",
                hands.service.unwrap_or("?")
            ),
        ),
        None => ("phone", why_not(hands)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A call Android says is active while the link still has it going out is told as dialing, and takes no tones
    /// until it is answered (seen with a Pixel: PipeWire refused AT+VTS before the answer).
    #[test]
    fn a_dialled_call_is_dialing_until_the_link_says_answered() {
        let out = call(ACTIVE, Some("+15550100"));
        let mut hands = Hands {
            service: Some("pipewire"),
            gateways: vec![Gateway {
                path: "/ag1".into(),
                name: None,
                calls: vec![hf("/ag1/call1", "alerting", Some("+15550100"))],
            }],
        };
        assert_eq!(state(&hands, None, &out), DIALING);
        assert!(tones(&hands, None, false, &out)
            .unwrap_err()
            .contains("not answered"));
        hands.gateways[0].calls[0].state = "active".into();
        assert_eq!(state(&hands, None, &out), ACTIVE);
        assert_eq!(
            tones(&hands, None, false, &out),
            Ok(Step::HfGateway("/ag1".into()))
        );
        // No link: Android's word stands.
        assert_eq!(state(&Hands::default(), None, &out), ACTIVE);
    }

    fn call(state: &str, number: Option<&str>) -> Call {
        Call {
            id: "1".into(),
            state: state.into(),
            number: number.map(String::from),
            ..Default::default()
        }
    }

    fn hf(path: &str, state: &str, number: Option<&str>) -> HfCall {
        HfCall {
            path: path.into(),
            state: state.into(),
            number: number.map(String::from),
        }
    }

    fn gw(path: &str, name: Option<&str>, calls: Vec<HfCall>) -> Gateway {
        Gateway {
            path: path.into(),
            name: name.map(String::from),
            calls,
        }
    }

    fn hands(g: Vec<Gateway>) -> Hands {
        Hands {
            service: Some("pipewire"),
            gateways: g,
        }
    }

    #[test]
    fn numbers_are_the_same_with_and_without_a_prefix() {
        assert!(same_number("+15550100", "15550100"));
        assert!(same_number("+7 912 345-67-89", "89123456789"));
        assert!(!same_number("+15550100", "+15550101"));
        assert!(!same_number("100", "5550100"));
        assert!(!same_number("", ""));
    }

    #[test]
    fn a_call_is_answered_on_the_hands_free_link_that_has_it() {
        let h = hands(vec![
            gw(
                "/ag0",
                Some("Tablet"),
                vec![hf("/ag0/call1", "incoming", Some("+15550177"))],
            ),
            gw(
                "/ag1",
                Some("Pixel 8"),
                vec![hf("/ag1/call1", "incoming", Some("15550100"))],
            ),
        ]);
        // By its number, whichever phone the gateway is.
        assert_eq!(
            on_call(&h, None, &call("ringing", Some("+15550100"))),
            Step::HfCall("/ag1/call1".into())
        );
        // No number here (no permission on the phone): the one ringing on the phone's own gateway.
        assert_eq!(
            on_call(&h, Some("pixel 8"), &call("ringing", None)),
            Step::HfCall("/ag1/call1".into())
        );
        // No number and no name: two are ringing, neither is taken.
        assert_eq!(
            on_call(&h, None, &call("ringing", None)),
            Step::Luch(NO_LINK.into())
        );
        // Another number rings there: not this call.
        assert_eq!(
            on_call(&h, Some("Pixel 8"), &call("ringing", Some("+15550999"))),
            Step::Luch(NO_LINK.into())
        );
        // An active one is not answered as a ringing one.
        let talking = hands(vec![gw(
            "/ag0",
            None,
            vec![hf("/ag0/call1", "active", None)],
        )]);
        assert_eq!(
            on_call(&talking, None, &call("ringing", None)),
            Step::Luch(NO_LINK.into())
        );
        assert_eq!(
            on_call(&talking, None, &call("active", Some("+15550100"))),
            Step::HfCall("/ag0/call1".into())
        );
    }

    #[test]
    fn without_a_link_the_command_goes_over_luch_and_says_why() {
        let none = Hands::default();
        assert_eq!(
            on_call(&none, Some("Pixel 8"), &call("ringing", None)),
            Step::Luch(NO_SERVICE.into())
        );
        assert_eq!(dial(&none, Some("Pixel 8")), Step::Luch(NO_SERVICE.into()));
        let empty = hands(vec![]);
        assert_eq!(dial(&empty, Some("Pixel 8")), Step::Luch(NO_LINK.into()));
        let (way, why) = voice(&empty, None, &call("ringing", None), false);
        assert_eq!((way, why.as_str()), ("phone", NO_LINK));
        assert!(why.starts_with("control only"));
    }

    #[test]
    fn dialling_takes_the_phones_gateway() {
        let two = hands(vec![
            gw("/ag0", Some("Tablet"), vec![]),
            gw("/ag1", Some("Pixel 8"), vec![]),
        ]);
        assert_eq!(dial(&two, Some("Pixel 8")), Step::HfGateway("/ag1".into()));
        assert_eq!(dial(&two, Some("Phone 3")), Step::Luch(NO_LINK.into()));
        assert_eq!(dial(&two, None), Step::Luch(NO_LINK.into()));
        // The only gateway, when either side has no name to tell by.
        let one = hands(vec![gw("/ag0", None, vec![])]);
        assert_eq!(dial(&one, Some("Pixel 8")), Step::HfGateway("/ag0".into()));
        let named = hands(vec![gw("/ag0", Some("Tablet"), vec![])]);
        assert_eq!(dial(&named, None), Step::HfGateway("/ag0".into()));
        // But not another phone's by its name.
        assert_eq!(dial(&named, Some("Pixel 8")), Step::Luch(NO_LINK.into()));
    }

    #[test]
    fn tones_go_the_phones_way_else_the_links_else_nowhere() {
        let c = call("active", Some("+15550100"));
        let h = hands(vec![gw(
            "/ag0",
            None,
            vec![hf("/ag0/call1", "active", Some("+15550100"))],
        )]);
        assert_eq!(tones(&h, None, true, &c), Ok(Step::Luch(String::new())));
        assert_eq!(
            tones(&h, None, false, &c),
            Ok(Step::HfGateway("/ag0".into()))
        );
        let e = tones(&Hands::default(), None, false, &c).unwrap_err();
        assert!(e.contains("Bluetooth hands-free"), "{e}");
    }

    #[test]
    fn the_voice_is_said_as_it_is() {
        let c = call("active", Some("+15550100"));
        let h = hands(vec![gw(
            "/ag0",
            None,
            vec![hf("/ag0/call1", "active", Some("+15550100"))],
        )]);
        assert_eq!(voice(&h, None, &c, false).0, "hfp");
        assert_eq!(voice(&h, None, &c, true).0, "luch");
        assert_eq!(voice(&Hands::default(), None, &c, false).0, "phone");
    }
}
