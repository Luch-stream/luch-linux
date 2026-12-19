//! Protocol core for projecting a phone user interface onto a car head unit.
//!
//! The crate performs no I/O. [`phone::PhoneSession`] implements the phone
//! side, [`sim::HeadUnit`] a head unit used for tests and development.
#![allow(clippy::all, clippy::pedantic)] // linauto's code as it came (third_party/linauto/README.md)

pub mod frame;
pub mod identity;
pub mod ids;
pub mod link;
pub mod messages;
pub mod phone;
pub mod sim;
pub mod tls;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("framing error: {0}")]
    Framing(&'static str),
    #[error("message too large ({0} bytes)")]
    MessageTooLarge(usize),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("TLS: {0}")]
    Tls(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("no flow control credit")]
    NoCredit,
    #[error("connection closed")]
    Closed,
}

impl From<openssl::error::ErrorStack> for Error {
    fn from(e: openssl::error::ErrorStack) -> Self {
        Error::Tls(e.to_string())
    }
}
