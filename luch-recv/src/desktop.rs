//! Asking the person at this computer: the pairing code, "allow?" for a sender without encryption, and what plays.
//! Desktop notifications (org.freedesktop.Notifications on the session bus) when there is a desktop; the log
//! otherwise, where a question nobody can answer is a no.

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

#[cfg(feature = "desktop")]
mod notify;
#[cfg(feature = "desktop")]
pub use notify::Desktop;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
    /// Closed by the person without an answer: not a refusal.
    Dismissed,
}

/// A question or a code on screen. Dropping it takes it down.
pub struct Asked {
    pub answers: UnboundedReceiver<Answer>,
    /// Kept so that a question nobody can answer stays open rather than ending at once.
    _keep: UnboundedSender<Answer>,
    close: Option<Box<dyn FnOnce() + Send>>,
}

impl Asked {
    pub fn new(close: Option<Box<dyn FnOnce() + Send>>) -> (Asked, UnboundedSender<Answer>) {
        let (tx, rx) = unbounded_channel();
        (
            Asked {
                answers: rx,
                _keep: tx.clone(),
                close,
            },
            tx,
        )
    }

    /// What takes it down, once there is something on screen.
    pub fn on_close(&mut self, close: Box<dyn FnOnce() + Send>) {
        self.close = Some(close);
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some(c) = self.close.take() {
            c();
        }
    }
}

/// Who answers for this receiver: the desktop, or a test.
pub trait Prompt: Send + Sync {
    /// Shows the pairing code for `sender`, with Deny.
    fn code(&self, sender: &str, code: &str) -> Asked;
    /// Asks Allow or Deny; None when nobody can answer here (no desktop).
    fn ask(&self, sender: &str, question: &str) -> Option<Asked>;
    /// Says something; a later `tell` with the same `key` replaces it.
    fn tell(&self, key: &str, summary: &str, body: &str);
    /// As `tell`, but it stays up (over a fullscreen window too, where the desktop allows) until `untell`.
    fn tell_until_untold(&self, key: &str, summary: &str, body: &str) {
        self.tell(key, summary, body)
    }
    /// Takes down what the last `tell` with `key` said, if it is still up.
    fn untell(&self, _key: &str) {}
}

/// The code as people read it: "123 456".
pub fn spaced(code: &str) -> String {
    if code.len() == 6 {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_read_in_two_halves() {
        assert_eq!(spaced("123456"), "123 456");
        assert_eq!(spaced("12"), "12");
    }
}
