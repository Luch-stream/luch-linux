//! The code before a first show: luchd refuses `Mirror`, the receiver shows a code, `Pair` takes it, and the show the
//! person asked for starts.

use super::{Model, Show};
use crate::{
    messages::{Command, Request},
    pairing::{refusal, Step},
};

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
    /// The show that waits for it.
    pub then: Request,
}

impl Model {
    /// A refusal that asks for pairing is not a failure of the show: it is a question to the person.
    pub(super) fn asks_for_pairing(&mut self, show: &str, why: &str) -> bool {
        if !matches!(self.shows.get(show), Some(Show::Starting { .. })) {
            return false;
        }
        let (Some((id, step)), Some(then)) = (refusal(why), self.requests.get(show).cloned())
        else {
            return false;
        };
        self.shows.remove(show);
        self.pairing = Some(Pairing {
            id,
            step,
            error: None,
            checking: false,
            then,
        });
        true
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

    pub fn cancel_pairing(&mut self) -> Vec<Command> {
        match self.pairing.take() {
            Some(pairing) => vec![Command::Disconnect(pairing.id)],
            None => Vec::new(),
        }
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
                pairing.checking = false;
            }
            Step::Allow | Step::Code => pairing.step = step,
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
                pairing.checking = false;
                pairing.step = Step::Code;
                // A wrong code ends that pairing; connecting again makes the receiver show a new one.
                vec![Command::Connect(id.into())]
            }
        }
    }

    fn paired_now(&mut self) -> Vec<Command> {
        match self.pairing.take() {
            Some(pairing) => self.start(pairing.then),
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
    fn giving_up_drops_the_connection() {
        let mut m = asked();
        assert_eq!(m.cancel_pairing(), [Command::Disconnect("tv".into())]);
        assert_eq!(m.pairing, None);
    }

    #[test]
    fn pairing_of_another_receiver_is_not_ours() {
        let mut m = asked();
        assert!(m.pairing_changed("other", Step::Paired).is_empty());
        assert!(m.pairing.is_some());
    }
}
