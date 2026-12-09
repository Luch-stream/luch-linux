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

/// The number `SendReport` gives, to quote when asking about it, and the files that did not go.
pub fn sent(json: &str) -> (String, Vec<String>) {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let not_sent = v["not_sent"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str().map(String::from))
        .collect();
    (v["number"].as_str().unwrap_or_default().into(), not_sent)
}

/// ReportWith's options: the files attached and the TV's report it joins.
pub fn options(files: &[String], join: Option<&str>) -> String {
    let mut v = serde_json::json!({"files": files});
    if let Some(r) = join {
        v["report"] = serde_json::json!(r);
    }
    v.to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    Writing,
    Written(Written),
    Sending(Written),
    /// The number, and the files that did not go.
    Sent(String, Vec<String>),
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
        assert_eq!(
            sent(r#"{"number":"LUCH-1A2B3C4D","not_sent":["a.mp4"]}"#),
            ("LUCH-1A2B3C4D".to_string(), vec!["a.mp4".to_string()])
        );
        assert_eq!(
            sent(r#"{"number":"LUCH-1A2B3C4D"}"#).1,
            Vec::<String>::new()
        );
        assert_eq!(options(&[], None), r#"{"files":[]}"#);
        assert_eq!(
            options(&["/a.mp4".into()], Some("0123456789abcdef0123456789abcdef")),
            r#"{"files":["/a.mp4"],"report":"0123456789abcdef0123456789abcdef"}"#
        );
    }
}
