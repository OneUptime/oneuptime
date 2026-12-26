//! The TLS of the connections OneUptime's servers open to others, on OpenSSL, at the level Node
//! had: the versions, ciphers and keys Node offered, and the certificates it took.
//!
//! rustls has no RSA key exchange, no CBC cipher and no Diffie-Hellman group of a server's own,
//! and reads neither a certificate of X.509 version 1 nor a Common Name. Mail servers, devices
//! and certificate authorities people run themselves need all of them (#17370, #17371).
//!
//! `ou-rustls` is its twin for the agent and the command line, and has the same names.
//!
//! A [`Connector`] is what a client is made of: the certificates it trusts ([`Roots`]) and its
//! [`Options`].

mod blocking;
mod check;
mod connector;
mod der;
mod error;
mod identity;
mod level;
mod limits;
mod name;
mod options;
mod roots;
mod stream;
#[cfg(feature = "testing")]
pub mod testing;
mod wire;

pub use blocking::{BlockingStream, Handshake, Unfinished};
pub use connector::Connector;
pub use error::{Alert, ChainProblem, TlsError};
pub use identity::Identity;
pub use options::{Check, Options, Version, Watcher};
pub use roots::Roots;
pub use stream::{Session, TlsStream};

pub use ou_connect::NameMismatch;
