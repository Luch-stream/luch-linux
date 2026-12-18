//! The voice check: whether a call of the phone would have its voice on this computer, found out without a call.
//! Five steps, each `pass`, `fail` or `skipped` with words: the Bluetooth device (paired, trusted, connected), the
//! telephony service's gateway for the phone, PipeWire's Bluetooth card of the phone with its audio-gateway
//! profile, the phone's own word that its hands-free link is up (`calls_bt` `check`), and the sound path itself,
//! which is not opened here: outside a call a phone gives no sound link, so that step says "not checked". The voice
//! counts as working when the first four pass.
//!
//! The functions here are pure; mod.rs asks BlueZ, the telephony service, `pw-dump` and the phone. What PipeWire
//! says of a phone is read from `pw-dump`'s JSON; the fixtures of the tests are **written from PipeWire's
//! documentation, not captured from a real phone**.

use luch_proto::calls::CallsBt;
use serde_json::{json, Value};

use super::{btpair::Device, plan};

pub const PASS: &str = "pass";
pub const FAIL: &str = "fail";
pub const SKIPPED: &str = "skipped";
const NO_SERVICE: &str =
    "no Bluetooth telephony service runs on this computer (PipeWire 1.4 with the hands-free \
                          role, or oFono)";

/// One step's outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub step: &'static str,
    pub status: &'static str,
    pub detail: String,
}

fn step(step: &'static str, status: &'static str, detail: impl Into<String>) -> Step {
    Step {
        step,
        status,
        detail: detail.into(),
    }
}

/// The phone among BlueZ's devices: paired, trusted and connected.
pub fn bluetooth(device: Result<Option<&Device>, &str>) -> Step {
    const S: &str = "bluetooth";
    let d = match device {
        Err(why) => return step(S, FAIL, why),
        Ok(None) => {
            return step(
                S,
                FAIL,
                "the phone is not among this computer's paired Bluetooth devices",
            )
        }
        Ok(Some(d)) => d,
    };
    match (d.paired, d.trusted, d.connected) {
        (false, _, _) => step(S, FAIL, "the phone is not paired over Bluetooth"),
        (_, false, _) => step(
            S,
            FAIL,
            "the phone is paired but not trusted: its calls would ask every time",
        ),
        (_, _, false) => step(
            S,
            FAIL,
            "the phone is paired but not connected over Bluetooth now",
        ),
        _ => step(S, PASS, "paired, trusted and connected"),
    }
}

/// The telephony service and its gateway for the phone.
pub fn telephony(hands: &plan::Hands, bt_name: Option<&str>, bluez_own: bool) -> Step {
    const S: &str = "telephony";
    match (hands.service, plan::gateway(hands, bt_name)) {
        (_, None) if bluez_own => step(S, FAIL, super::bluez::BLUEZ_OWN),
        (None, _) => step(S, FAIL, NO_SERVICE),
        (Some(service), None) => step(
            S,
            FAIL,
            format!("{service} runs, but has no hands-free gateway for the phone"),
        ),
        (Some(service), Some(_)) => step(S, PASS, format!("{service} has the phone's gateway")),
    }
}

fn same_address(a: &str, b: &str) -> bool {
    let plain = |s: &str| {
        s.chars()
            .filter(char::is_ascii_hexdigit)
            .map(|c| c.to_ascii_uppercase())
            .collect::<String>()
    };
    let (a, b) = (plain(a), plain(b));
    a.len() == 12 && a == b
}

/// What `pw-dump` says of the Bluetooth device at `address`: its card, the profiles it offers and the one that is
/// set, and its nodes' profiles.
#[derive(Debug, Default, PartialEq)]
pub struct Card {
    pub found: bool,
    pub profiles: Vec<String>,
    pub active: Option<String>,
    /// `api.bluez5.profile` of each node of the device (they are there only while sound runs).
    pub nodes: Vec<String>,
}

/// Reads `pw-dump`'s JSON (an array of objects) for the device at `address`.
pub fn card(dump: &Value, address: &str) -> Card {
    let mut card = Card::default();
    for o in dump.as_array().map(Vec::as_slice).unwrap_or_default() {
        let props = &o["info"]["props"];
        if !props["api.bluez5.address"]
            .as_str()
            .is_some_and(|a| same_address(a, address))
        {
            continue;
        }
        match o["type"].as_str() {
            Some("PipeWire:Interface:Device") => {
                card.found = true;
                let names = |v: &Value| -> Vec<String> {
                    v.as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        .iter()
                        // One that is there but cannot be used now says available "no".
                        .filter(|p| p["available"] != "no")
                        .filter_map(|p| p["name"].as_str().map(str::to_string))
                        .collect()
                };
                card.profiles = names(&o["info"]["params"]["EnumProfile"]);
                card.active = names(&o["info"]["params"]["Profile"]).into_iter().next();
            }
            Some("PipeWire:Interface:Node") => {
                if let Some(p) = props["api.bluez5.profile"].as_str() {
                    card.nodes.push(p.to_string());
                }
            }
            _ => {}
        }
    }
    card
}

/// PipeWire's side: the phone's card with the profile in which this computer is its hands-free.
pub fn pipewire(dump: Result<&Value, &str>, address: &str) -> Step {
    const S: &str = "pipewire";
    let dump = match dump {
        Ok(d) => d,
        Err(why) => return step(S, FAIL, format!("PipeWire could not be asked ({why})")),
    };
    if address.is_empty() {
        return step(S, FAIL, "the phone's Bluetooth address is not known here");
    }
    let c = card(dump, address);
    // The profile's name in PipeWire's bluez5 plugin for a phone (the remote audio gateway).
    let gateway = |p: &String| p == "audio-gateway" || p == "headset-audio-gateway";
    if !c.found {
        return step(
            S,
            FAIL,
            "PipeWire has no Bluetooth card for the phone (is its Bluetooth support, libspa-bluetooth, installed?)",
        );
    }
    if c.nodes.iter().any(gateway) {
        return step(S, PASS, "the phone's hands-free sound runs now");
    }
    if c.active.as_ref().is_some_and(gateway) {
        return step(
            S,
            PASS,
            "the phone's card is in its audio-gateway profile (its sound comes with a call)",
        );
    }
    if c.profiles.iter().any(gateway) {
        return step(
            S,
            FAIL,
            format!(
                "the phone's card is not in its audio-gateway profile (it is in {})",
                c.active.as_deref().unwrap_or("none")
            ),
        );
    }
    step(
        S,
        FAIL,
        "the phone's card has no audio-gateway profile: the hands-free role (hfp_hf) is not enabled in WirePlumber",
    )
}

/// The phone's own word, its answer to `calls_bt` `check`.
pub fn phone(answer: Result<&CallsBt, &str>) -> Step {
    const S: &str = "phone";
    let m = match answer {
        Ok(m) => m,
        Err(why) => return step(S, FAIL, why),
    };
    match (m.state.as_deref(), m.hfp) {
        (Some("connected"), Some(true)) => step(S, PASS, "the phone sees its hands-free link up"),
        (Some("connected" | "bonded"), _) => step(
            S,
            FAIL,
            "the phone is paired, but its hands-free link to this computer is not up",
        ),
        (Some("failed"), _) => step(S, FAIL, format!("the phone: {}", m.failure())),
        _ => step(S, FAIL, "the phone did not say how its Bluetooth stands"),
    }
}

/// The sound path: never opened outside a call.
pub fn audio() -> Step {
    step(
        "audio",
        SKIPPED,
        "a phone opens its sound link only in a call, and Luch starts none to try",
    )
}

/// The report of a check: `ok` when the first four steps passed, `reason` the first failure's words.
pub fn report(steps: &[Step]) -> Value {
    let failed = steps.iter().find(|s| s.status == FAIL);
    let needed = ["bluetooth", "telephony", "pipewire", "phone"];
    let ok = needed
        .iter()
        .all(|n| steps.iter().any(|s| s.step == *n && s.status == PASS));
    json!({
        "ok": ok,
        "reason": failed.map(|s| s.detail.as_str()).unwrap_or(""),
        "steps": steps.iter().map(|s| json!({"step": s.step, "status": s.status, "detail": s.detail}))
            .collect::<Vec<_>>(),
    })
}

/// The check's result as a notification's title.
pub fn title(report: &Value) -> String {
    if report["ok"] == true {
        "Calls on this computer: voice works".into()
    } else {
        format!(
            "Calls on this computer: voice does not work yet: {}",
            report["reason"].as_str().unwrap_or("")
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const ADDRESS: &str = "AA:BB:CC:DD:EE:01";

    /// `pw-dump` with a phone as PipeWire's documentation describes a bluez5 device whose remote end is an audio
    /// gateway. Written by hand from the documentation, not captured.
    pub fn dump(profiles: &[&str], active: &str, node: Option<&str>) -> Value {
        let mut all = vec![
            json!({"id": 30, "type": "PipeWire:Interface:Client", "info": {"props": {"application.name": "pw-dump"}}}),
            json!({
                "id": 70, "type": "PipeWire:Interface:Device",
                "info": {
                    "props": {
                        "device.api": "bluez5", "device.name": "bluez_card.AA_BB_CC_DD_EE_01",
                        "device.description": "Pixel 8", "api.bluez5.address": ADDRESS,
                        "media.class": "Audio/Device",
                    },
                    "params": {
                        "EnumProfile": profiles.iter().enumerate()
                            .map(|(i, p)| json!({"index": i, "name": p, "available": "yes"})).collect::<Vec<_>>(),
                        "Profile": [{"index": 1, "name": active}],
                    },
                },
            }),
            // Another device's node: not the phone's.
            json!({
                "id": 71, "type": "PipeWire:Interface:Node",
                "info": {"props": {"node.name": "bluez_output.11_22_33_44_55_66.1", "api.bluez5.address": "11:22:33:44:55:66",
                                   "api.bluez5.profile": "a2dp-sink", "media.class": "Audio/Sink"}},
            }),
        ];
        if let Some(p) = node {
            all.push(json!({
                "id": 72, "type": "PipeWire:Interface:Node",
                "info": {"props": {"node.name": "bluez_input.AA_BB_CC_DD_EE_01.0", "api.bluez5.address": ADDRESS,
                                   "api.bluez5.profile": p, "media.class": "Audio/Source"}},
            }));
        }
        Value::Array(all)
    }

    pub fn good_dump() -> Value {
        dump(&["off", "audio-gateway"], "audio-gateway", None)
    }

    #[test]
    fn pipewires_card_of_the_phone_is_read_from_pw_dump() {
        let c = card(&good_dump(), "aa:bb:cc:dd:ee:01");
        assert_eq!(
            c,
            Card {
                found: true,
                profiles: vec!["off".into(), "audio-gateway".into()],
                active: Some("audio-gateway".into()),
                nodes: vec![],
            }
        );
        assert_eq!(pipewire(Ok(&good_dump()), ADDRESS).status, PASS);
        // In a call its nodes are there.
        let in_call = dump(
            &["off", "audio-gateway"],
            "audio-gateway",
            Some("headset-audio-gateway"),
        );
        assert_eq!(card(&in_call, ADDRESS).nodes, ["headset-audio-gateway"]);
        assert_eq!(pipewire(Ok(&in_call), ADDRESS).status, PASS);
        // Each way it is not ready, in words.
        let cases: [(Value, &str, &str); 5] = [
            (
                dump(&["off", "audio-gateway"], "off", None),
                ADDRESS,
                "not in its audio-gateway profile (it is in off)",
            ),
            (
                dump(&["off", "a2dp-sink"], "a2dp-sink", None),
                ADDRESS,
                "hfp_hf",
            ),
            (
                good_dump(),
                "AA:BB:CC:DD:EE:02",
                "no Bluetooth card for the phone",
            ),
            (
                json!({"not": "a list"}),
                ADDRESS,
                "no Bluetooth card for the phone",
            ),
            (good_dump(), "", "address is not known"),
        ];
        for (d, address, words) in cases {
            let s = pipewire(Ok(&d), address);
            assert_eq!(s.status, FAIL, "{words}");
            assert!(s.detail.contains(words), "{} / {words}", s.detail);
        }
        let s = pipewire(Err("pw-dump: not found"), ADDRESS);
        assert_eq!(
            (s.status, s.detail.as_str()),
            (FAIL, "PipeWire could not be asked (pw-dump: not found)")
        );
        // A profile PipeWire lists but cannot use is not one it offers.
        let mut unavailable = good_dump();
        unavailable[1]["info"]["params"]["EnumProfile"][1]["available"] = json!("no");
        unavailable[1]["info"]["params"]["Profile"][0]["name"] = json!("off");
        assert!(pipewire(Ok(&unavailable), ADDRESS)
            .detail
            .contains("hfp_hf"));
    }

    #[test]
    fn every_step_says_why_it_failed_and_the_voice_works_only_when_four_pass() {
        let dev = |paired, trusted, connected| Device {
            path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01".into(),
            address: ADDRESS.into(),
            alias: "Pixel 8".into(),
            paired,
            trusted,
            connected,
        };
        assert_eq!(bluetooth(Ok(Some(&dev(true, true, true)))).status, PASS);
        for (d, words) in [
            (dev(false, false, false), "not paired"),
            (dev(true, false, true), "not trusted"),
            (dev(true, true, false), "not connected"),
        ] {
            let s = bluetooth(Ok(Some(&d)));
            assert!(s.status == FAIL && s.detail.contains(words), "{}", s.detail);
        }
        assert!(bluetooth(Ok(None)).detail.contains("not among"));
        assert_eq!(bluetooth(Err("no system bus")).detail, "no system bus");

        let none = plan::Hands::default();
        assert_eq!(telephony(&none, Some("Pixel 8"), false).detail, NO_SERVICE);
        // BlueZ's own hands-free took the phone (bluetoothd -E): said as that, with what to do.
        let own = telephony(&none, Some("Pixel 8"), true);
        assert_eq!(own.status, FAIL);
        assert!(own.detail.contains("-P hfp-hf"));
        let empty = plan::Hands {
            service: Some("PipeWire"),
            gateways: vec![],
        };
        assert!(telephony(&empty, Some("Pixel 8"), false)
            .detail
            .contains("no hands-free gateway"));
        let with = plan::Hands {
            service: Some("PipeWire"),
            gateways: vec![plan::Gateway {
                path: "/gw".into(),
                name: Some("Pixel 8".into()),
                calls: vec![],
            }],
        };
        assert_eq!(telephony(&with, Some("Pixel 8"), false).status, PASS);

        assert_eq!(phone(Ok(&CallsBt::connected(true))).status, PASS);
        assert!(phone(Ok(&CallsBt::connected(false)))
            .detail
            .contains("not up"));
        assert!(phone(Ok(&CallsBt::state("bonded")))
            .detail
            .contains("not up"));
        assert!(phone(Ok(&CallsBt::failed("not_bonded", "")))
            .detail
            .contains("not paired over Bluetooth"));
        assert_eq!(
            phone(Err("the phone did not answer")).detail,
            "the phone did not answer"
        );

        let good = [
            bluetooth(Ok(Some(&dev(true, true, true)))),
            telephony(&with, Some("Pixel 8"), false),
            pipewire(Ok(&good_dump()), ADDRESS),
            phone(Ok(&CallsBt::connected(true))),
            audio(),
        ];
        let r = report(&good);
        assert_eq!(
            (r["ok"].as_bool(), r["reason"].as_str()),
            (Some(true), Some(""))
        );
        assert_eq!(
            r["steps"][4],
            json!({"step": "audio", "status": "skipped", "detail": audio().detail})
        );
        assert_eq!(title(&r), "Calls on this computer: voice works");
        // One failure, whichever, and it does not work; the reason is the first one's.
        for i in 0..4 {
            let mut steps = good.to_vec();
            steps[i] = step(steps[i].step, FAIL, format!("step {i} failed"));
            let r = report(&steps);
            assert_eq!(r["ok"], false);
            assert_eq!(
                title(&r),
                format!("Calls on this computer: voice does not work yet: step {i} failed")
            );
        }
        // A step that was not run is not a pass.
        assert_eq!(report(&good[..3])["ok"], false);
    }
}
