//! The crate `hyper-tls` for this workspace. `[patch.crates-io]` puts it in place of the
//! original, through which reqwest opens the connections of the server's and the probe's HTTP
//! clients: one of TCP, and TLS on it where the URL says `https`.
//!
//! The original leaves a server's several addresses to hyper, which gives each the same share of
//! one time set for the client, and tells why the first alone was not connected to. Here
//! `ou_connect` goes through them. And of an outbound proxy that opens no connection to a server,
//! it keeps what the proxy answered. The rest is the same.
//!
//! It has the part of the original's interface reqwest uses.

mod connector;
mod plain;
mod stream;

pub use connector::HttpsConnector;
pub use plain::Plain;
pub use stream::MaybeHttpsStream;
