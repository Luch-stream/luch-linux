//! A direct connection over the TV's own Wi-Fi Direct network (`DirectOffers`, `DirectChanged`).

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Listening over Bluetooth.
    Looking,
    Opening,
    /// A code is on the TV: `Pair` under `key`.
    Pairing,
    /// The TV asks its person.
    Asking,
    Joining,
    Connecting,
    On,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub step: Step,
    pub name: String,
    /// The TV's Wi-Fi network.
    pub ssid: String,
    /// To pair under, when pairing.
    pub key: String,
    pub reason: String,
}

impl Status {
    /// `None` when nothing is under way (`idle`, or `back` on the usual network).
    pub fn parse(json: &str) -> Option<Status> {
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        let step = match v["step"].as_str()? {
            "looking" => Step::Looking,
            "opening" => Step::Opening,
            "pairing" => Step::Pairing,
            "asking" => Step::Asking,
            "joining" => Step::Joining,
            "connecting" => Step::Connecting,
            "on" => Step::On,
            "failed" => Step::Failed,
            _ => return None,
        };
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_string();
        Some(Status {
            step,
            name: text("name"),
            ssid: text("ssid"),
            key: text("key"),
            reason: text("reason"),
        })
    }
}

/// The TVs nearby that offer it (key and name), and the Wi-Fi network a connection would leave.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offers {
    pub tvs: Vec<(String, String)>,
    pub leaves: Option<String>,
}

impl Offers {
    pub fn parse(json: &str) -> Offers {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
        Offers {
            tvs: v["offers"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| (text(&o["key"]), text(&o["name"])))
                .filter(|(key, _)| !key.is_empty())
                .collect(),
            leaves: v["leaves"].as_str().map(String::from),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_and_their_end() {
        let on = Status::parse(r#"{"step":"on","name":"TV","ssid":"DIRECT-x"}"#).unwrap();
        assert_eq!((on.step, on.ssid.as_str()), (Step::On, "DIRECT-x"));
        assert_eq!(Status::parse(r#"{"step":"idle"}"#), None);
        assert_eq!(Status::parse(r#"{"step":"back","note":"done"}"#), None);
    }

    #[test]
    fn who_offers_and_what_is_left() {
        let o = Offers::parse(
            r#"{"offers":[{"key":"0b6f1c2a","name":"TV","rssi":-50}],"leaves":"Home"}"#,
        );
        assert_eq!(o.tvs, [("0b6f1c2a".to_string(), "TV".to_string())]);
        assert_eq!(o.leaves.as_deref(), Some("Home"));
        assert_eq!(Offers::parse("{}"), Offers::default());
    }
}
