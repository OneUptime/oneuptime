//! The TLS of the connections the agent and the command line open to others, on rustls (ADR-006:
//! they are built for Windows, macOS and FreeBSD too). It is the twin of `ou-tls`, the server's
//! and the probe's on OpenSSL, and what both have goes by the same names, so that what makes a
//! connection for either is written once.
//!
//! rustls by itself takes no certificate whose maker did not know its rules: not one that signs
//! itself, as `openssl req -x509` makes it and PostgreSQL's manual tells people to, also when it
//! is the very one that is trusted, none of X.509 version 1, and none that names its host in the
//! Common Name (#18645). OpenSSL, on which the agent ran before, took them. The check here takes
//! them too, and refuses what OpenSSL refused.

mod certificate;
mod check;
mod ciphers;
mod connector;
mod dhe;
mod error;
mod identity;
mod options;
mod roots;
mod stream;

pub use connector::Connector;
pub use error::{Alert, ChainProblem, TlsError};
pub use identity::Identity;
pub use options::{Check, Options, Version};
pub use roots::Roots;
pub use stream::{BlockingStream, Handshake, Session, TlsStream, Unfinished};

pub use ou_connect::NameMismatch;
