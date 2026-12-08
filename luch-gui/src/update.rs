//! What `Update` says about new releases (docs/dbus.md).

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Update {
    pub current: String,
    pub latest: String,
    pub available: bool,
    /// luchd can install it itself; else `how` says what a person does.
    pub can_install: bool,
    pub how: String,
    pub state: State,
    /// Root's `luch-kms` (the one with the capability), to make again after an update: the fast mode is off until then.
    pub setcap: Option<String>,
    /// The user's copy it is made from (empty from an older luchd: then setcap on `setcap` itself).
    pub setcap_from: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Downloading(u32),
    Installing,
    /// Installed; luchd restarts once nothing is shown.
    Waiting,
    Restarting,
    Failed(String),
}

impl Update {
    pub fn parse(json: &str) -> Update {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_string();
        let state = match v["state"].as_str() {
            Some("checking") => State::Checking,
            Some("downloading") => State::Downloading(v["percent"].as_u64().unwrap_or(0) as u32),
            Some("installing") => State::Installing,
            Some("waiting") => State::Waiting,
            Some("restarting") => State::Restarting,
            Some("failed") => State::Failed(text("error")),
            _ => State::Idle,
        };
        Update {
            current: text("current"),
            latest: text("latest"),
            available: v["available"] == true,
            can_install: v["can_install"] == true,
            how: text("how"),
            state,
            setcap: Some(text("setcap")).filter(|path| !path.is_empty()),
            setcap_from: text("setcap_from"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_release_being_downloaded() {
        let u = Update::parse(
            r#"{"current":"0.5.1","latest":"0.5.2","available":true,"can_install":true,"state":"downloading","percent":40}"#,
        );
        assert_eq!((u.current.as_str(), u.latest.as_str()), ("0.5.1", "0.5.2"));
        assert!(u.available && u.can_install);
        assert_eq!(u.state, State::Downloading(40));
    }

    #[test]
    fn a_replaced_helper_waits_for_its_right() {
        let u = Update::parse(
            r#"{"setcap":"/usr/local/libexec/luch/luch-kms","setcap_from":"/home/a/.local/bin/luch-kms"}"#,
        );
        assert_eq!(
            u.setcap.as_deref(),
            Some("/usr/local/libexec/luch/luch-kms")
        );
        assert_eq!(u.setcap_from, "/home/a/.local/bin/luch-kms");
        assert_eq!(Update::parse(r#"{"setcap":""}"#).setcap, None);
    }

    #[test]
    fn a_failed_check_keeps_the_reason() {
        let u = Update::parse(r#"{"state":"failed","error":"no network"}"#);
        assert_eq!(u.state, State::Failed("no network".into()));
    }

    #[test]
    fn nothing_known() {
        assert_eq!(Update::parse("{}"), Update::default());
    }
}
