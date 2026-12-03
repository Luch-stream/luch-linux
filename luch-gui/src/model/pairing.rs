//! The code before a first show: luchd refuses `Mirror`, the receiver shows a code, `Pair` takes it, and the show the
//! person asked for starts.

use super::{Model, Show};
use crate::{
    messages::{Command, GroupRequest, Request},
    pairing::{refusal, Step},
};

/// What the person asked for before the receiver asked to be paired.
#[derive(Clone, Debug, PartialEq)]
pub enum After {
    Mirror(Request),
    Cast(String, Vec<String>),
    Group(GroupRequest),
    /// Into the group `member` plays in.
    Join {
        member: String,
        id: String,
        role: String,
    },
    /// A direct connection, which luchd carries on by itself.
    Nothing,
}

/// A pairing the window asks the person about.
#[derive(Clone, Debug, PartialEq)]
pub struct Pairing {
    /// What `Pair` takes.
    pub id: String,
    pub step: Step,
    /// luchd's words on why the last try did not work.
    pub error: Option<String>,
    /// A code is on its way.
    pub checking: bool,
    /// The pairing is over without success (`error` says why): only trying again makes a new code.
    pub failed: bool,
    /// What waits for it.
    pub then: After,
}

impl Model {
    /// A refusal that asks for pairing is not a failure of the show: it is a question to the person.
    pub(super) fn asks_for_pairing(&mut self, show: &str, why: &str) -> bool {
        if !matches!(self.shows.get(show), Some(Show::Starting { .. })) {
            return false;
        }
        let (Some((id, step)), Some(request)) = (refusal(why), self.requests.get(show).cloned())
        else {
            return false;
        };
        self.shows.remove(show);
        self.ask_pairing(id, step, After::Mirror(request));
        true
    }

    pub(super) fn ask_pairing(&mut self, id: String, step: Step, then: After) {
        self.pairing = Some(Pairing {
            id,
            step,
            error: None,
            checking: false,
            failed: false,
            then,
        });
    }

    /// The person typed the code.
    pub fn send_code(&mut self, code: &str) -> Vec<Command> {
        let Some(pairing) = &mut self.pairing else {
            return Vec::new();
        };
        pairing.checking = true;
        pairing.error = None;
        vec![Command::Pair {
            id: pairing.id.clone(),
            code: code.into(),
        }]
    }

    /// Gives up. luchd has no way to end a pairing from here: the receiver stops showing the code by itself.
    pub fn cancel_pairing(&mut self) {
        self.pairing = None;
    }

    /// Asks the receiver again after a pairing that failed.
    pub fn pair_again(&mut self) -> Vec<Command> {
        let Some(pairing) = &mut self.pairing else {
            return Vec::new();
        };
        (pairing.failed, pairing.error, pairing.step) = (false, None, Step::Idle);
        vec![Command::Connect(pairing.id.clone())]
    }

    pub(super) fn pairing_changed(&mut self, id: &str, step: Step) -> Vec<Command> {
        let Some(pairing) = self.pairing.as_mut().filter(|p| p.id == id) else {
            return Vec::new();
        };
        match step {
            // Also when the code was typed elsewhere, in a terminal or the GNOME menu.
            Step::Paired => return self.paired_now(),
            Step::Failed(why) => {
                pairing.error = Some(why);
                (pairing.checking, pairing.failed) = (false, true);
            }
            Step::Allow | Step::Code => (pairing.step, pairing.failed) = (step, false),
            Step::Idle => {}
        }
        Vec::new()
    }

    /// `Pair` answered.
    pub(super) fn code_answered(&mut self, id: &str, answer: Result<(), String>) -> Vec<Command> {
        let Some(pairing) = self.pairing.as_mut().filter(|p| p.id == id) else {
            return Vec::new();
        };
        match answer {
            Ok(()) => self.paired_now(),
            Err(why) => {
                pairing.error = Some(why);
                (pairing.checking, pairing.failed) = (false, false);
                pairing.step = Step::Code;
                // A wrong code ends that pairing; connecting again makes the receiver show a new one.
                vec![Command::Connect(id.into())]
            }
        }
    }

    /// `Connect` answered, which for a receiver not paired yet means it refused or is showing a code.
    pub(super) fn connect_answered(
        &mut self,
        id: &str,
        answer: Result<(), String>,
    ) -> Vec<Command> {
        let Some(pairing) = self.pairing.as_mut().filter(|p| p.id == id) else {
            return Vec::new();
        };
        match answer {
            Ok(()) => return self.paired_now(),
            Err(why) => match refusal(&why) {
                Some((_, step)) => (pairing.step, pairing.failed) = (step, false),
                None => (pairing.error, pairing.failed) = (Some(why), true),
            },
        }
        Vec::new()
    }

    fn paired_now(&mut self) -> Vec<Command> {
        match self.pairing.take() {
            Some(pairing) => match pairing.then {
                After::Mirror(request) => self.start(request),
                After::Cast(id, files) => self.cast(&id, files),
                After::Group(request) => self.start_group(request),
                After::Join { member, id, role } => self.add_to_group(&member, &id, &role),
                After::Nothing => Vec::new(),
            },
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::messages::Event;

    const REFUSED: &str = "TV asks for pairing: enter the code it shows (`luchctl pair tv`)";

    fn request() -> Request {
        Request {
            id: "tv".into(),
            source: "fast".into(),
            size: None,
        }
    }

    fn asked() -> Model {
        let mut m = Model::default();
        m.start(request());
        m.apply(
            Event::Mirrored("tv".into(), Err(REFUSED.into())),
            Instant::now(),
        );
        m
    }

    #[test]
    fn a_refusal_asks_for_the_code_instead_of_failing() {
        let m = asked();
        assert_eq!(m.show("tv"), None);
        let p = m.pairing.unwrap();
        assert_eq!((p.id.as_str(), p.step), ("tv", Step::Code));
    }

    #[test]
    fn the_right_code_starts_the_show_asked_for() {
        let mut m = asked();
        assert_eq!(
            m.send_code("123456"),
            [Command::Pair {
                id: "tv".into(),
                code: "123456".into()
            }]
        );
        assert!(m.pairing.as_ref().unwrap().checking);
        assert_eq!(m.code_answered("tv", Ok(())), [Command::Mirror(request())]);
        assert_eq!(m.pairing, None);
        assert!(
            m.pairing_changed("tv", Step::Paired).is_empty(),
            "not started twice"
        );
    }

    #[test]
    fn a_wrong_code_gets_a_new_one_from_the_receiver() {
        let mut m = asked();
        m.send_code("000000");
        assert_eq!(
            m.code_answered("tv", Err("wrong code".into())),
            [Command::Connect("tv".into())]
        );
        let p = m.pairing.as_ref().unwrap();
        assert_eq!(p.error.as_deref(), Some("wrong code"));
        assert!(!p.checking);
    }

    #[test]
    fn a_refusal_while_asking_is_shown_and_can_be_tried_again() {
        let mut m = asked();
        m.pairing_changed("tv", Step::Allow);
        m.pairing_changed("tv", Step::Failed("the TV refused".into()));
        let p = m.pairing.as_ref().unwrap();
        assert!(p.failed);
        assert_eq!(p.error.as_deref(), Some("the TV refused"));
        assert_eq!(m.pair_again(), [Command::Connect("tv".into())]);
        assert!(!m.pairing.as_ref().unwrap().failed);
    }

    #[test]
    fn a_new_code_that_cannot_be_had_is_said() {
        let mut m = asked();
        m.send_code("000000");
        m.code_answered("tv", Err("wrong code".into()));
        let ignored = "TV ignores this computer for 59 min";
        m.connect_answered("tv", Err(ignored.into()));
        let p = m.pairing.as_ref().unwrap();
        assert!(p.failed);
        assert_eq!(p.error.as_deref(), Some(ignored));
        m.connect_answered("tv", Err(REFUSED.into()));
        let p = m.pairing.as_ref().unwrap();
        assert_eq!((p.failed, &p.step), (false, &Step::Code));
    }

    #[test]
    fn giving_up_closes_the_question() {
        let mut m = asked();
        m.cancel_pairing();
        assert_eq!(m.pairing, None);
    }

    #[test]
    fn pairing_of_another_receiver_is_not_ours() {
        let mut m = asked();
        assert!(m.pairing_changed("other", Step::Paired).is_empty());
        assert!(m.pairing.is_some());
    }
}
