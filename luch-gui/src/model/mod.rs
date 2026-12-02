//! Everything the window knows, changed only by what the person does and by what luchd says. Plain data and plain
//! functions: no D-Bus and no drawing, so all of it is tested directly.

mod pairing;
mod show;

use std::{collections::HashMap, time::Instant};

use crate::{
    messages::{Command, Event, Request},
    receivers::Receiver,
};
pub use pairing::Pairing;
pub use show::Show;

#[derive(Default)]
pub struct Model {
    /// As luchd last listed them.
    pub receivers: Vec<Receiver>,
    /// The code luchd waits for, if any.
    pub pairing: Option<Pairing>,
    shows: HashMap<String, Show>,
    /// The last show asked for on each receiver, to try it again.
    requests: HashMap<String, Request>,
}

impl Model {
    /// Takes in what the worker reports; returns what it has to do next.
    pub fn apply(&mut self, event: Event, now: Instant) -> Vec<Command> {
        match event {
            Event::PairingChanged(id, step) => return self.pairing_changed(&id, step),
            Event::Paired(id, answer) => return self.code_answered(&id, answer),
            Event::Mirrored(id, answer) => {
                let asks = matches!(&answer, Err(why) if self.asks_for_pairing(&id, why));
                if !asks {
                    self.mirrored(&id, answer, now);
                }
            }
            Event::Stats(id, stats) => self.stats(&id, stats, now),
            Event::Receivers(receivers) => self.listed(receivers, now),
            Event::MirrorFailed(id, reason) => self.failed(&id, reason),
            _ => {}
        }
        Vec::new()
    }
}
