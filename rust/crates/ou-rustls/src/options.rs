//! What a client may ask of its connections beyond what all have.

use crate::identity::Identity;
use std::sync::OnceLock;

/// What a connection asks of the server's certificate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Check {
    /// It is trusted, or something trusted signed it, and it names the host.
    #[default]
    Required,
    /// The same, for whatever host (`verify-ca` of PostgreSQL).
    ChainOnly,
    /// Nothing: any certificate is taken, as Node does with `rejectUnauthorized: false`.
    /// [`crate::TlsStream::problem`] says what the check would have found.
    Skipped,
}

impl Check {
    /// What this process asks where nothing else is said: [`Check::Required`], or with
    /// `NODE_TLS_REJECT_UNAUTHORIZED=0` nothing, as Node's clients did (#17957). The setting is
    /// read once.
    pub fn of_process() -> Self {
        static PROCESS: OnceLock<Check> = OnceLock::new();
        *PROCESS.get_or_init(|| match std::env::var_os("NODE_TLS_REJECT_UNAUTHORIZED") {
            Some(set) if set == "0" => Self::Skipped,
            _ => Self::Required,
        })
    }
}

/// A version of TLS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    /// rustls has none before 1.2: a connection that allows no newer one cannot be made.
    Tls10,
    /// As [`Version::Tls10`].
    Tls11,
    Tls12,
    Tls13,
}

/// How a client's connections differ from what all have.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub check: Check,
    /// The certificate the client shows a server that asks for one.
    pub identity: Option<Identity>,
    /// The ciphers offered, by OpenSSL's or the standard's names, as Node's `ciphers` option has
    /// them.
    pub ciphers: Option<String>,
    pub min_version: Option<Version>,
    pub max_version: Option<Version>,
    /// The protocols offered over the connection (ALPN), the preferred first.
    pub alpn: Vec<Vec<u8>>,
    /// The name asked for and checked in place of the host. An empty one asks for no name.
    pub server_name: Option<String>,
    /// Whether the server is a MySQL, which may be one of 5.7 that knows no elliptic curves. The
    /// key exchange it has is offered then, after all others.
    pub mysql: bool,
}

impl Options {
    /// The name in place of the host, if there is one.
    pub(crate) fn name(&self) -> Option<&str> {
        self.server_name.as_deref().filter(|name| !name.is_empty())
    }
}
