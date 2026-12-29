//! The code before a first show: luchd refuses `Mirror`, the receiver shows a code, `Pair` takes it, and the show the
//! person asked for starts.

use super::{Model, Show};
use crate::{
    messages::{Command, GroupRequest, Request},
    pairing::{airplay, password_refused, refusal, Step},
};

/// `Pairing::error` when luchd let an AirPlay TV's code go (the TV no longer shows it): the dialog says so in the
/// person's language (`pair-expired`), not as luchd's words.
pub const EXPIRED: &str = "expired";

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
    /// An AirPlay TV's show asked for again after a wrong code (it has no Connect): its answer either asks for the
    /// new code or ends this pairing (`retry_answered`).
    pub retrying: bool,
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
        self.ask_pairing(id, step, After::Mirror(request), why);
        true
    }

    /// Asks the person for the code or password luchd's refusal `why` asks for (empty: no refusal said it).
    pub(super) fn ask_pairing(&mut self, id: String, step: Step, then: After, why: &str) {
        // An AirPlay TV asked again after a wrong code: what went wrong stays said over its new code (luchd's
        // PairChanged may have come first and set the step already). A kept AirPlay 1 password refused at this
        // show is said so too: it could not fail when it was typed.
        let error = self
            .pairing
            .take()
            .filter(|p| p.id == id && p.retrying)
            .and_then(|p| p.error)
            .or_else(|| password_refused(why).map(String::from));
        self.pairing = Some(Pairing {
            id,
            step,
            error,
            checking: false,
            failed: false,
            then,
            retrying: false,
        });
    }

    /// How many seconds `id`'s TV still refuses tries before it takes the code on its screen, at `now`.
    pub fn code_wait(&self, id: &str, now: std::time::Instant) -> Option<u64> {
        let left = self.code_waits.get(id)?.saturating_duration_since(now);
        (!left.is_zero()).then(|| left.as_secs_f64().ceil() as u64)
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

    /// Gives up. An AirPlay TV's code waits in luchd (no new try goes to the TV meanwhile): CancelPair lets it go, and
    /// the TV takes its code away. A Luch receiver stops showing its code by itself.
    pub fn cancel_pairing(&mut self) -> Vec<Command> {
        match self.pairing.take() {
            Some(p) if airplay(&p.id) && p.step == Step::Code && !p.checking => {
                vec![Command::CancelPair(p.id)]
            }
            _ => Vec::new(),
        }
    }

    /// Asks the receiver again after a pairing that failed.
    pub fn pair_again(&mut self) -> Vec<Command> {
        let Some(pairing) = &mut self.pairing else {
            return Vec::new();
        };
        (pairing.failed, pairing.error, pairing.step) = (false, None, Step::Idle);
        if airplay(&pairing.id) {
            // No Connect for an AirPlay TV: the show asked for again makes it show a new code.
            pairing.retrying = true;
            let then = pairing.then.clone();
            return self.run(then);
        }
        vec![Command::Connect(pairing.id.clone())]
    }

    /// The answer to a show asked for again for an AirPlay TV after a wrong code (`ids`: the TVs it went to), when it
    /// is no question for a code (that one is `asks_for_pairing`'s): it started, so nothing is asked any more; or it
    /// failed (the TV locked out after wrong tries, went away), and the pairing ends with why.
    pub(super) fn retry_answered(&mut self, ids: &[&str], answer: &Result<(), String>) {
        let Some(pairing) = self
            .pairing
            .as_mut()
            .filter(|p| p.retrying && ids.contains(&p.id.as_str()))
        else {
            return;
        };
        match answer {
            Err(why) if refusal(why).is_some() => {}
            Ok(()) => self.pairing = None,
            Err(why) => {
                pairing.error = Some(why.clone());
                (pairing.retrying, pairing.checking, pairing.failed) = (false, false, true);
            }
        }
    }

    pub(super) fn pairing_changed(&mut self, id: &str, step: Step) -> Vec<Command> {
        // A TV a show is being moved to asks for its code: nothing here waits for an answer that would say so. luchd
        // starts the show there itself once it is typed.
        if self.pairing.is_none()
            && !self.moving.is_empty()
            && matches!(step, Step::Allow | Step::Code | Step::Password)
        {
            self.ask_pairing(id.into(), step, After::Nothing, "");
            return Vec::new();
        }
        let Some(pairing) = self.pairing.as_mut().filter(|p| p.id == id) else {
            return Vec::new();
        };
        match step {
            // Also when the code was typed elsewhere, in a terminal or the GNOME menu.
            Step::Paired => return self.paired_now(),
            // The failed Pair of an AirPlay TV being asked again: its new code or its end comes with that answer.
            Step::Failed(_) if pairing.retrying => {}
            Step::Failed(why) => {
                pairing.error = Some(why);
                (pairing.checking, pairing.failed) = (false, true);
            }
            Step::Allow | Step::Code | Step::Password => {
                // Asked again after its code went: that is no longer what went wrong.
                if pairing.error.as_deref() == Some(EXPIRED) {
                    pairing.error = None;
                }
                (pairing.step, pairing.failed) = (step, false)
            }
            // luchd let an AirPlay TV's code go (its time is up, the TV took it away): a code typed now would reach
            // nothing. A code on its way is answered by Pair itself. A password needs nothing pending in luchd, so
            // its field stays.
            Step::Idle if airplay(id) && !pairing.checking && pairing.step == Step::Code => {
                pairing.error = Some(EXPIRED.into());
                pairing.failed = true;
            }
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
                if airplay(id) {
                    // No Connect for an AirPlay TV: the show asked for again makes it show a new code, and its
                    // refusal asks for that one (ask_pairing).
                    pairing.step = Step::Idle;
                    pairing.retrying = true;
                    let then = pairing.then.clone();
                    return self.run(then);
                }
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
            Some(pairing) => self.run(pairing.then),
            None => Vec::new(),
        }
    }

    /// What waited for the pairing.
    fn run(&mut self, then: After) -> Vec<Command> {
        match then {
            After::Mirror(request) => self.start(request),
            After::Cast(id, files) => self.cast(&id, files),
            After::Group(request) => self.start_group(request),
            After::Join { member, id, role } => self.add_to_group(&member, &id, &role),
            After::Nothing => Vec::new(),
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
            way: None,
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

    /// An LG in HomeKit's backoff (luchd's `wait_s`): the field counts the wait down to nothing, and a new state
    /// without it ends the wait.
    #[test]
    fn a_tvs_wait_counts_down_until_it_takes_the_code() {
        let mut m = asked();
        let t = Instant::now();
        m.apply(Event::CodeWait("tv".into(), Some(30)), t);
        assert_eq!(m.code_wait("tv", t), Some(30));
        assert_eq!(
            m.code_wait("tv", t + std::time::Duration::from_millis(10_500)),
            Some(20)
        );
        assert_eq!(
            m.code_wait("tv", t + std::time::Duration::from_secs(30)),
            None
        );
        assert_eq!(m.code_wait("other", t), None);
        m.apply(Event::CodeWait("tv".into(), Some(30)), t);
        m.apply(Event::CodeWait("tv".into(), None), t);
        assert_eq!(m.code_wait("tv", t), None);
    }

    #[test]
    fn a_refusal_asks_for_the_code_instead_of_failing() {
        let m = asked();
        assert_eq!(m.show("tv"), None);
        let p = m.pairing.unwrap();
        assert_eq!((p.id.as_str(), p.step), ("tv", Step::Code));
    }

    #[test]
    fn a_tv_moved_to_asks_for_its_code_too() {
        let mut m = Model::default();
        assert!(m.pairing_changed("tv", Step::Code).is_empty());
        assert_eq!(m.pairing, None, "asked by another program");
        m.moving.insert("old".into());
        m.pairing_changed("tv", Step::Allow);
        m.pairing_changed("tv", Step::Code);
        assert_eq!(m.pairing.as_ref().unwrap().step, Step::Code);
        m.send_code("123456");
        assert!(
            m.code_answered("tv", Ok(())).is_empty(),
            "luchd goes on with the move"
        );
        assert_eq!(m.pairing, None);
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

    /// An AirPlay TV's wrong code: luchd has no Connect for it; asking for the show again makes it show a new code,
    /// and the window keeps saying what went wrong.
    #[test]
    fn a_wrong_airplay_code_asks_for_the_show_again() {
        const ID: &str = "airplay:a0b1c2d3e4f5";
        let refused =
            format!("LG TV asks for pairing: type the code it shows (`luchctl pair {ID}`)");
        let mut m = Model::default();
        let req = Request {
            id: ID.into(),
            source: "fast".into(),
            size: None,
            way: None,
        };
        m.start(req.clone());
        m.apply(
            Event::Mirrored(ID.into(), Err(refused.clone())),
            Instant::now(),
        );
        m.send_code("1234");
        let wrong = "LG TV: the code or password is wrong";
        assert_eq!(
            m.code_answered(ID, Err(wrong.into())),
            [Command::Mirror(req)]
        );
        // luchd's Pair failed and its new code come as PairChanged first, the Mirror's refusal after.
        m.apply(
            Event::PairingChanged(ID.into(), Step::Failed(wrong.into())),
            Instant::now(),
        );
        m.apply(Event::PairingChanged(ID.into(), Step::Code), Instant::now());
        m.apply(Event::Mirrored(ID.into(), Err(refused)), Instant::now());
        let p = m.pairing.as_ref().unwrap();
        assert_eq!((p.id.as_str(), &p.step, p.failed), (ID, &Step::Code, false));
        assert_eq!(p.error.as_deref(), Some(wrong));
        // Wrong again, and the TV locks out: the pairing ends with why, not a spinner.
        m.send_code("5678");
        m.code_answered(ID, Err(wrong.into()));
        let locked = "LG TV: it refuses new tries for a while after wrong codes";
        m.apply(
            Event::Mirrored(ID.into(), Err(locked.into())),
            Instant::now(),
        );
        let p = m.pairing.as_ref().unwrap();
        assert!(p.failed && !p.retrying);
        assert_eq!(p.error.as_deref(), Some(locked));
    }

    /// An AirPlay device that asks for its password (set by its owner, not shown): asked for it, sent as typed; a wrong
    /// one asks for the show again, and its refusal asks for the password again with what went wrong.
    #[test]
    fn an_airplay_password_is_asked_for_and_asked_again_when_wrong() {
        const ID: &str = "airplay:a0b1c2d3e4f5";
        let refused = format!("Den asks for its AirPlay password: `luchctl pair {ID} <password>`");
        let mut m = Model::default();
        let req = Request {
            id: ID.into(),
            source: "fast".into(),
            size: None,
            way: None,
        };
        m.start(req.clone());
        m.apply(
            Event::Mirrored(ID.into(), Err(refused.clone())),
            Instant::now(),
        );
        assert_eq!(m.show(ID), None, "a question, not a failure");
        let p = m.pairing.as_ref().unwrap();
        assert_eq!((p.id.as_str(), &p.step), (ID, &Step::Password));
        assert_eq!(
            m.send_code("open sesame"),
            [Command::Pair {
                id: ID.into(),
                code: "open sesame".into()
            }]
        );
        let wrong = "Den: the code or password is wrong";
        assert_eq!(
            m.code_answered(ID, Err(wrong.into())),
            [Command::Mirror(req.clone())]
        );
        m.apply(Event::Mirrored(ID.into(), Err(refused)), Instant::now());
        let p = m.pairing.as_ref().unwrap();
        assert_eq!((&p.step, p.failed), (&Step::Password, false));
        assert_eq!(p.error.as_deref(), Some(wrong));
        m.send_code("open sesame!");
        assert_eq!(m.code_answered(ID, Ok(())), [Command::Mirror(req)]);
        assert_eq!(m.pairing, None);
    }

    /// An AirPlay 1 password cannot fail as it is kept (Pair takes it unchecked): the next show checks it, and its
    /// refusal asks for the password again saying the one typed did not work, not a bare field again.
    #[test]
    fn a_kept_airplay_password_refused_at_the_next_show_is_said_in_the_dialog() {
        const ID: &str = "airplay:a0b1c2d3e4f5";
        let refused = format!("Den asks for its AirPlay password: `luchctl pair {ID} <password>`");
        let again = format!(
            "Den asks for its AirPlay password again, the one typed did not work: `luchctl pair {ID} <password>`"
        );
        let mut m = Model::default();
        let req = Request {
            id: ID.into(),
            source: "fast".into(),
            size: None,
            way: None,
        };
        m.start(req.clone());
        m.apply(Event::Mirrored(ID.into(), Err(refused)), Instant::now());
        assert_eq!(m.pairing.as_ref().unwrap().error, None);
        m.send_code("open sesame");
        assert_eq!(m.code_answered(ID, Ok(())), [Command::Mirror(req)]);
        m.apply(Event::Mirrored(ID.into(), Err(again)), Instant::now());
        assert_eq!(m.show(ID), None, "a question, not a failure");
        let p = m.pairing.as_ref().unwrap();
        assert_eq!((&p.step, p.failed), (&Step::Password, false));
        assert_eq!(
            p.error.as_deref(),
            Some("Den asks for its AirPlay password again, the one typed did not work")
        );
    }

    /// luchd lets an AirPlay TV's question go when the TV no longer shows its code (PairChanged "none"): the dialog
    /// stops asking for it (what is typed would reach no code) and offers to try again for a new one.
    #[test]
    fn an_airplay_code_let_go_by_luchd_is_no_longer_asked_for() {
        const ID: &str = "airplay:a0b1c2d3e4f5";
        let mut m = Model::default();
        let req = Request {
            id: ID.into(),
            source: "fast".into(),
            size: None,
            way: None,
        };
        m.start(req.clone());
        let asks = format!("TV asks for pairing: type the code it shows (`luchctl pair {ID}`)");
        m.apply(Event::Mirrored(ID.into(), Err(asks)), Instant::now());
        assert_eq!(m.pairing.as_ref().unwrap().step, Step::Code);
        m.pairing_changed(ID, Step::Idle);
        let p = m.pairing.as_ref().unwrap();
        assert!(p.failed, "no field for a code that is gone");
        assert_eq!(p.error.as_deref(), Some(EXPIRED));
        assert_eq!(m.pair_again(), [Command::Mirror(req.clone())]);
        // Its new code: the field again, without the old "no longer shown".
        m.pairing_changed(ID, Step::Code);
        let p = m.pairing.as_ref().unwrap();
        assert!(!p.failed && p.error.is_none());

        // A password asked for needs nothing pending in luchd: its field stays when luchd lets the question go.
        let mut m = Model::default();
        m.start(req);
        let asks = format!("Den asks for its AirPlay password: `luchctl pair {ID} <password>`");
        m.apply(Event::Mirrored(ID.into(), Err(asks)), Instant::now());
        m.pairing_changed(ID, Step::Idle);
        let p = m.pairing.as_ref().unwrap();
        assert_eq!(
            (&p.step, p.failed, &p.error),
            (&Step::Password, false, &None)
        );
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
        assert!(m.cancel_pairing().is_empty());
        assert_eq!(m.pairing, None);
    }

    /// LUCH-6K: an AirPlay TV's code waits in luchd, which sends the TV nothing meanwhile: giving up lets it go.
    #[test]
    fn giving_up_an_airplay_code_lets_luchd_let_it_go() {
        let mut m = Model::default();
        m.ask_pairing("airplay:tv".into(), Step::Code, After::Nothing, "");
        assert_eq!(
            m.cancel_pairing(),
            [Command::CancelPair("airplay:tv".into())]
        );
        assert_eq!(m.pairing, None);
    }

    #[test]
    fn pairing_of_another_receiver_is_not_ours() {
        let mut m = asked();
        assert!(m.pairing_changed("other", Step::Paired).is_empty());
        assert!(m.pairing.is_some());
    }
}
