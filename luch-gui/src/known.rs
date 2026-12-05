//! The receivers luchd has connected to (`Known`), also while they are off, and what it knows of one (`Info`).

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    pub id: String,
    pub name: String,
    pub model: String,
    /// On the network now.
    pub online: bool,
    /// On the network this computer is on now, or last seen there: worth offering to turn on. True from a luchd
    /// that does not say.
    pub here: bool,
    /// The ways it can be turned on: `wol`, `ble`.
    pub wake: Vec<String>,
    /// What it needs first: an XGIMI wants its remote's signal learnt.
    pub hint: Option<String>,
}

impl Known {
    pub fn parse(json: &str) -> Vec<Known> {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
        v.as_array()
            .into_iter()
            .flatten()
            .map(|k| Known {
                id: text(&k["id"]),
                name: text(&k["name"]),
                model: text(&k["model"]),
                online: k["online"] == true,
                here: k["here"] != false,
                wake: k["wake"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(text)
                    .collect(),
                hint: k["hint"].as_str().map(String::from),
            })
            .filter(|k| !k.id.is_empty())
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    /// Its certificate is pinned: `Forget` makes it ask for a code again.
    pub paired: bool,
    /// E.g. `Android 5.1`; empty before the first connection.
    pub android: String,
    /// What works worse on it, in luchd's words.
    pub limits: Vec<String>,
}

impl Info {
    pub fn parse(json: &str) -> Info {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        Info {
            paired: v["paired"] == true,
            android: v["android"].as_str().unwrap_or_default().into(),
            limits: v["limits"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str().map(String::from))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tv_that_is_off() {
        let k = Known::parse(
            r#"[{"id":"a","name":"Projector","model":"XGIMI","online":false,"wake":[],"hint":"learn the remote"}]"#,
        );
        assert_eq!(k.len(), 1);
        assert_eq!(
            (k[0].online, k[0].hint.as_deref()),
            (false, Some("learn the remote"))
        );
        assert!(k[0].here, "an older luchd does not say where it is");
        let away = Known::parse(r#"[{"id":"b","online":false,"here":false,"wake":["wol"]}]"#);
        assert!(!away[0].here);
        assert!(Known::parse("[]").is_empty());
    }

    #[test]
    fn what_luchd_knows_of_one() {
        let i = Info::parse(r#"{"paired":true,"android":"Android 5.1","limits":["no game mode"]}"#);
        assert!(i.paired);
        assert_eq!((i.android.as_str(), i.limits.len()), ("Android 5.1", 1));
        assert_eq!(Info::parse("{}"), Info::default());
    }
}
