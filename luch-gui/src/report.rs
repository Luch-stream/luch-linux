//! "Report a problem": `Report` writes a file for the person to hand over; `SendReport` sends it, only when asked.

/// The file `Report` wrote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Written {
    pub path: String,
    /// This build has an address to send reports to.
    pub can_send: bool,
}

impl Written {
    pub fn parse(json: &str) -> Written {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        Written {
            path: v["path"].as_str().unwrap_or_default().into(),
            can_send: v["can_send"] == true,
        }
    }
}

/// The number `SendReport` gives, to quote when asking about it.
pub fn number(json: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v["number"].as_str().unwrap_or_default().into()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    Writing,
    Written(Written),
    Sending(Written),
    Sent(String),
    /// With luchd's words.
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_luchd_answers() {
        let w = Written::parse(r#"{"path":"/home/a/Downloads/r.zip","can_send":true,"notes":[]}"#);
        assert_eq!(
            (w.path.as_str(), w.can_send),
            ("/home/a/Downloads/r.zip", true)
        );
        assert_eq!(number(r#"{"number":"LUCH-1a2b3c4d"}"#), "LUCH-1a2b3c4d");
    }
}
