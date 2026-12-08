//! A TV asking this sender for its screen (PROTOCOL.md 4n, in luch-android): what a `screen_request` is answered,
//! from the TV's pairing, the person's setting for that TV and the limits, and what the person's answer to the
//! question leaves behind. Plain logic, no I/O and no clock of its own: the sender keeps the [`History`] and says what
//! time it is, so the tests (and luch-parity's `spec/screen_request.json`) drive hours in microseconds.
use std::collections::HashMap;

/// The question waits this long for the person (then `timeout`).
pub const ASK_S: u64 = 60;
/// Another TV's question is up: this one may ask again after so many seconds.
pub const BUSY_RETRY_S: u64 = 30;
/// At most this many questions per TV within [`PACE_WINDOW_S`].
pub const PACE: usize = 5;
pub const PACE_WINDOW_S: u64 = 600;
/// This many Denies per TV within [`STRIKE_WINDOW_S`] and the TV is not asked about until the window has passed.
pub const STRIKES: usize = 3;
pub const STRIKE_WINDOW_S: u64 = 3600;

/// The person's setting for one TV.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Setting {
    /// Yes after the first yes (the default): asked with Allow, Allow always and Deny until Allow always is chosen.
    #[default]
    First,
    /// Ask every time: Allow and Deny.
    Ask,
    /// Never: refused without asking.
    Never,
}

impl Setting {
    /// As settings files, D-Bus and the parity table say it: "first", "ask", "never".
    pub fn parse(s: &str) -> Option<Setting> {
        match s {
            "first" => Some(Setting::First),
            "ask" => Some(Setting::Ask),
            "never" => Some(Setting::Never),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Setting::First => "first",
            Setting::Ask => "ask",
            Setting::Never => "never",
        }
    }
}

/// What the sender knows when a request comes.
#[derive(Clone, Debug, Default)]
pub struct Facts<'a> {
    /// The TV's certificate is the one pinned under the request's id.
    pub paired: bool,
    pub setting: Setting,
    /// The person chose Allow always for this TV.
    pub always: bool,
    /// This sender already shows its screen on that TV.
    pub showing: bool,
    /// Another TV's question is up.
    pub asking_other: bool,
    /// How many seconds ago this TV's earlier questions were.
    pub asked: &'a [u64],
    /// How many seconds ago this TV's Denies were.
    pub denied: &'a [u64],
}

/// The answer to a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Show it. `remembered`: from Allow always, nobody asked now.
    Yes { remembered: bool },
    /// Refused: `reason` as in screen_answer, `retry_s` when the TV may ask again after a while.
    No {
        reason: &'static str,
        retry_s: Option<u64>,
    },
    /// Ask the person; `always`: the question offers Allow always too.
    Ask { always: bool },
}

impl Decision {
    /// The question's buttons, as the parity table names them.
    pub fn buttons(&self) -> Vec<&'static str> {
        match self {
            Decision::Ask { always: true } => vec!["allow", "allow_always", "deny"],
            Decision::Ask { always: false } => vec!["allow", "deny"],
            _ => vec![],
        }
    }
}

/// Seconds until fewer than `limit` of `ages` (seconds ago) fall within `window`; None when fewer already do.
fn over(ages: &[u64], limit: usize, window: u64) -> Option<u64> {
    let mut within: Vec<u64> = ages.iter().copied().filter(|a| *a < window).collect();
    if within.len() < limit {
        return None;
    }
    within.sort_unstable();
    Some(window - within[limit - 1])
}

/// What a request is answered (PROTOCOL.md 4n, 3 and 4): an unpaired TV first, then the person's setting, then the
/// limits; only what is left is asked about.
pub fn decide(f: &Facts) -> Decision {
    if !f.paired {
        return Decision::No {
            reason: "not_paired",
            retry_s: None,
        };
    }
    if f.setting == Setting::Never {
        return Decision::No {
            reason: "never",
            retry_s: None,
        };
    }
    if f.showing {
        return Decision::Yes { remembered: false };
    }
    if f.setting == Setting::First && f.always {
        return Decision::Yes { remembered: true };
    }
    if let Some(s) = over(f.denied, STRIKES, STRIKE_WINDOW_S) {
        return Decision::No {
            reason: "denied",
            retry_s: Some(s),
        };
    }
    if f.asking_other {
        return Decision::No {
            reason: "busy",
            retry_s: Some(BUSY_RETRY_S),
        };
    }
    if let Some(s) = over(f.asked, PACE, PACE_WINDOW_S) {
        return Decision::No {
            reason: "busy",
            retry_s: Some(s),
        };
    }
    Decision::Ask {
        always: f.setting == Setting::First,
    }
}

/// The person's answer to the question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Person {
    Allow,
    AllowAlways,
    Deny,
    /// Nobody answered within [`ASK_S`].
    Timeout,
    /// Closed without a button.
    Dismissed,
}

impl Person {
    pub fn parse(s: &str) -> Option<Person> {
        match s {
            "allow" => Some(Person::Allow),
            "allow_always" => Some(Person::AllowAlways),
            "deny" => Some(Person::Deny),
            "timeout" => Some(Person::Timeout),
            "dismissed" => Some(Person::Dismissed),
            _ => None,
        }
    }
}

/// What follows the person's answer: the answer to send, the setting and Allow always kept for that TV, and whether
/// it counts as a Deny.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct After {
    pub decision: Decision,
    pub setting: Setting,
    pub always: bool,
    pub strike: bool,
}

pub fn answered(setting: Setting, always: bool, person: Person) -> After {
    let no = |reason| Decision::No {
        reason,
        retry_s: None,
    };
    let (decision, always, strike) = match person {
        Person::Allow => (Decision::Yes { remembered: false }, always, false),
        // Only the default setting offers it: under "ask every time" it is an Allow, nothing remembered.
        Person::AllowAlways => (
            Decision::Yes { remembered: false },
            always || setting == Setting::First,
            false,
        ),
        Person::Deny => (no("denied"), always, true),
        Person::Timeout => (no("timeout"), always, false),
        Person::Dismissed => (no("dismissed"), always, false),
    };
    After {
        decision,
        setting,
        always,
        strike,
    }
}

/// The questions and Denies of each TV (by its certificate's fingerprint), in seconds of the sender's clock. Kept in
/// memory only, as the TV keeps its refusals.
#[derive(Default, Debug)]
pub struct History {
    asked: HashMap<String, Vec<u64>>,
    denied: HashMap<String, Vec<u64>>,
}

impl History {
    /// The ages (seconds ago) of `tv`'s questions and Denies at `now`; older than their windows are forgotten.
    pub fn ages(&mut self, tv: &str, now: u64) -> (Vec<u64>, Vec<u64>) {
        // Nothing is made for a TV without history: a stranger's certificates leave nothing behind.
        let age = |m: &mut HashMap<String, Vec<u64>>, window: u64| {
            let Some(list) = m.get_mut(tv) else {
                return Vec::new();
            };
            list.retain(|t| now.saturating_sub(*t) < window);
            let ages: Vec<u64> = list.iter().map(|t| now.saturating_sub(*t)).collect();
            if list.is_empty() {
                m.remove(tv);
            }
            ages
        };
        (
            age(&mut self.asked, PACE_WINDOW_S),
            age(&mut self.denied, STRIKE_WINDOW_S),
        )
    }

    pub fn asked(&mut self, tv: &str, now: u64) {
        self.asked.entry(tv.to_string()).or_default().push(now);
    }

    pub fn denied(&mut self, tv: &str, now: u64) {
        self.denied.entry(tv.to_string()).or_default().push(now);
    }
}

/// The `screen_answer` line for a decision that is not a question (an `Ask` is `{"answer":"asking"}`).
pub fn answer_line(d: &Decision, detail: Option<&str>) -> serde_json::Value {
    use serde_json::json;
    let mut v = match d {
        Decision::Yes { remembered: true } => {
            json!({"t": "screen_answer", "answer": "yes", "remembered": true})
        }
        Decision::Yes { remembered: false } => json!({"t": "screen_answer", "answer": "yes"}),
        Decision::No { reason, retry_s } => {
            let mut v = json!({"t": "screen_answer", "answer": "no", "reason": reason});
            if let Some(s) = retry_s {
                v["retry_s"] = json!(s);
            }
            v
        }
        Decision::Ask { .. } => json!({"t": "screen_answer", "answer": "asking"}),
    };
    if let (Some(d), Decision::No { .. }) = (detail, d) {
        v["detail"] = json!(d);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts<'static> {
        Facts {
            paired: true,
            ..Facts::default()
        }
    }

    #[test]
    fn the_first_request_of_a_paired_tv_is_asked_with_allow_always() {
        assert_eq!(decide(&facts()), Decision::Ask { always: true });
        assert_eq!(
            decide(&facts()).buttons(),
            ["allow", "allow_always", "deny"]
        );
    }

    #[test]
    fn an_unpaired_tv_is_refused_whatever_else_holds() {
        let f = Facts {
            paired: false,
            always: true,
            showing: true,
            ..facts()
        };
        assert_eq!(
            decide(&f),
            Decision::No {
                reason: "not_paired",
                retry_s: None
            }
        );
    }

    #[test]
    fn allow_always_is_remembered_and_then_answers_yes_unasked() {
        let after = answered(Setting::First, false, Person::AllowAlways);
        assert_eq!(after.decision, Decision::Yes { remembered: false });
        assert!(after.always && !after.strike);
        let f = Facts {
            always: after.always,
            asked: &[1, 2, 3, 4, 5],
            asking_other: true,
            ..facts()
        };
        assert_eq!(decide(&f), Decision::Yes { remembered: true });
    }

    #[test]
    fn allow_always_under_ask_every_time_is_an_allow() {
        let after = answered(Setting::Ask, false, Person::AllowAlways);
        assert_eq!(after.decision, Decision::Yes { remembered: false });
        assert!(!after.always);
    }

    #[test]
    fn ask_every_time_and_never() {
        let ask = Facts {
            setting: Setting::Ask,
            always: true,
            ..facts()
        };
        assert_eq!(decide(&ask), Decision::Ask { always: false });
        let never = Facts {
            setting: Setting::Never,
            always: true,
            ..facts()
        };
        assert_eq!(
            decide(&never),
            Decision::No {
                reason: "never",
                retry_s: None
            }
        );
    }

    #[test]
    fn limits_one_question_a_pace_and_a_ban_after_denies() {
        let busy = Facts {
            asking_other: true,
            ..facts()
        };
        assert_eq!(
            decide(&busy),
            Decision::No {
                reason: "busy",
                retry_s: Some(30)
            }
        );
        let paced = Facts {
            asked: &[10, 100, 200, 300, 500],
            ..facts()
        };
        assert_eq!(
            decide(&paced),
            Decision::No {
                reason: "busy",
                retry_s: Some(100)
            }
        );
        let four = Facts {
            asked: &[10, 100, 200, 300],
            ..facts()
        };
        assert_eq!(decide(&four), Decision::Ask { always: true });
        let banned = Facts {
            denied: &[3000, 10, 30, 20],
            ..facts()
        };
        assert_eq!(
            decide(&banned),
            Decision::No {
                reason: "denied",
                retry_s: Some(3570)
            }
        );
    }

    #[test]
    fn history_forgets_what_left_its_window() {
        let mut h = History::default();
        h.asked("tv", 0);
        h.asked("tv", 500);
        h.denied("tv", 0);
        assert_eq!(h.ages("tv", 600), (vec![100], vec![600]));
        assert_eq!(h.ages("tv", 3600), (vec![], vec![]));
        assert_eq!(h.ages("other", 3600), (vec![], vec![]));
        assert!(
            h.asked.is_empty() && h.denied.is_empty(),
            "nothing kept for the empty"
        );
    }

    #[test]
    fn answer_lines_validate() {
        let lines = [
            answer_line(&Decision::Yes { remembered: true }, None),
            answer_line(&Decision::Yes { remembered: false }, Some("ignored")),
            answer_line(
                &Decision::No {
                    reason: "busy",
                    retry_s: Some(30),
                },
                None,
            ),
            answer_line(
                &Decision::No {
                    reason: "never",
                    retry_s: None,
                },
                Some("Not to this TV"),
            ),
            answer_line(&Decision::Ask { always: true }, None),
        ];
        assert_eq!(
            lines[1],
            serde_json::json!({"t": "screen_answer", "answer": "yes"})
        );
        #[cfg(feature = "schema")]
        for l in &lines {
            crate::schema::assert_valid("screen_answer", l);
        }
    }
}
