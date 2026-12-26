//! Why a TLS connection was not made, or ended.

use ou_connect::NameMismatch;
use rustls::{AlertDescription, CertificateError, OtherError};
use std::fmt;
use std::io;
use std::sync::Arc;
use thiserror::Error;

/// Why a TLS connection was not made, or ended. What the network itself reports (a connection
/// reset, a time limit) stays the [`io::Error`] it was; one of these is inside an [`io::Error`],
/// where [`TlsError::of`] finds it.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TlsError {
    /// The server's certificate is not one the connection takes.
    #[error(transparent)]
    Certificate(ChainProblem),
    /// The server's certificate is good, but not for this host.
    #[error(transparent)]
    Name(NameMismatch),
    /// The host is neither a DNS name nor an address, so no certificate can name it.
    #[error("no certificate can name {0:?}: it is neither a DNS name nor an IP address")]
    NoName(String),
    /// What answers on the port does not speak TLS.
    #[error("the server does not speak TLS on this port")]
    NotTls,
    /// The server closed the connection before the handshake was done.
    #[error("the server closed the connection before the TLS handshake was done")]
    Closed,
    /// The server ended the connection and said why.
    #[error("the server ended the TLS connection ({0})")]
    Alert(Alert),
    /// The client's own certificate, key, ciphers or versions cannot be used.
    #[error("TLS could not be set up: {0}")]
    Setup(String),
    /// Anything else, in rustls's words.
    #[error("TLS failed: {0}")]
    Other(String),
}

/// What a server ended a connection with (RFC 8446, 6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alert(AlertDescription);

impl fmt::Display for Alert {
    /// Its number and its name.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "alert {}", u8::from(self.0))?;
        if matches!(self.0, AlertDescription::Unknown(_)) {
            return Ok(());
        }
        let mut name = String::new();
        let mut follows_a_small_one = false;
        for letter in format!("{:?}", self.0).chars() {
            if letter.is_uppercase() && follows_a_small_one {
                name.push(' ');
            }
            follows_a_small_one = letter.is_lowercase();
            name.push(letter.to_ascii_lowercase());
        }
        write!(f, ", {name}")
    }
}

/// Node's code for a connection the server closed.
const CLOSED: &str = "ECONNRESET";

impl TlsError {
    /// The reason of TLS `error` carries, if it is one.
    pub fn of(error: &io::Error) -> Option<&Self> {
        error.get_ref()?.downcast_ref()
    }

    /// What `error`, one of rustls's, says.
    pub fn of_rustls(error: &rustls::Error) -> Self {
        match error {
            rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(refusal))) => {
                let refusal = refusal.downcast_ref::<Self>().cloned();
                refusal.unwrap_or_else(|| Self::Other(error.to_string()))
            }
            rustls::Error::InvalidMessage(_) | rustls::Error::InappropriateMessage { .. } => {
                Self::NotTls
            }
            rustls::Error::AlertReceived(alert) => Self::Alert(Alert(*alert)),
            other => Self::Other(other.to_string()),
        }
    }

    /// As the refusal of a server's certificate.
    pub(crate) fn refusing(self) -> rustls::Error {
        rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(self))))
    }

    /// `error`, one of a connection, with rustls's reason as one of these.
    pub(crate) fn told(error: io::Error) -> io::Error {
        let of_tls = error.get_ref().and_then(|inner| inner.downcast_ref());
        match of_tls.map(Self::of_rustls) {
            Some(reason) => reason.into(),
            None => error,
        }
    }

    /// `error`, one that ended a handshake.
    pub(crate) fn of_handshake(error: io::Error) -> io::Error {
        match error.kind() {
            io::ErrorKind::UnexpectedEof => Self::Closed.into(),
            _ => Self::told(error),
        }
    }

    /// Node's code for it (`error.code`), if it is one Node had a code for.
    pub fn code(&self) -> Option<String> {
        let code = match self {
            Self::Certificate(problem) => problem.code(),
            Self::Name(_) | Self::NoName(_) => NameMismatch::CODE,
            Self::NotTls => "ERR_SSL_WRONG_VERSION_NUMBER",
            Self::Closed => CLOSED,
            Self::Alert(_) | Self::Setup(_) | Self::Other(_) => return None,
        };
        Some(code.to_string())
    }

    /// Its words and what a log needs beside them: that a certificate is an authority's, and the
    /// code.
    pub fn in_full(&self) -> String {
        let whose = match self {
            Self::Certificate(problem) if problem.is_of_ca() => ", the CA's",
            _ => "",
        };
        match self.code().filter(|code| code != UNSPECIFIED) {
            Some(code) => format!("{self}{whose} ({code})"),
            None => format!("{self}{whose}"),
        }
    }

    /// Whether the server's certificate was refused: for who signed it, its dates, its name, its
    /// form.
    pub fn is_of_certificate(&self) -> bool {
        matches!(self, Self::Certificate(_) | Self::Name(_) | Self::NoName(_))
    }

    /// Whether the server's certificate was refused because nobody trusted signed it.
    pub fn is_of_unknown_signer(&self) -> bool {
        matches!(self, Self::Certificate(problem) if problem.is_of_signer())
    }

    /// Whether it was refused for its dates, or for those of an authority's.
    pub fn is_of_dates(&self) -> bool {
        matches!(self, Self::Certificate(problem) if problem.is_of_time())
    }

    /// Whether the server refused the client for its certificate, or because it showed none
    /// (RFC 8446, 6.2). With TLS 1.3 it says so only once the connection stands.
    pub fn is_of_clients_certificate(&self) -> bool {
        matches!(self, Self::Alert(Alert(alert)) if matches!(u8::from(*alert), 42..=46 | 48 | 116))
    }
}

impl From<TlsError> for io::Error {
    fn from(error: TlsError) -> Self {
        let kind = match error {
            TlsError::Closed => io::ErrorKind::UnexpectedEof,
            _ => io::ErrorKind::InvalidData,
        };
        Self::new(kind, error)
    }
}

/// What is wrong with a server's certificates, in OpenSSL's words and with its name for it, which
/// is Node's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("{words}")]
pub struct ChainProblem {
    code: &'static str,
    words: &'static str,
    /// Whether it is about an authority's certificate, and not the server's own.
    of_ca: bool,
}

/// Node's code for what it had no name for.
const UNSPECIFIED: &str = "UNSPECIFIED";

const fn problem(code: &'static str, words: &'static str) -> ChainProblem {
    ChainProblem {
        code,
        words,
        of_ca: false,
    }
}

impl ChainProblem {
    /// The server showed one certificate, and it signs itself.
    pub(crate) const SELF_SIGNED: Self =
        problem("DEPTH_ZERO_SELF_SIGNED_CERT", "self-signed certificate");
    /// The server showed one certificate, and nothing trusted signed it.
    pub(crate) const FIRST_UNVERIFIED: Self = problem(
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
        "unable to verify the first certificate",
    );
    /// The certificates shown end in one that signs itself and is not trusted.
    pub(crate) const SELF_SIGNED_IN_CHAIN: Self = problem(
        "SELF_SIGNED_CERT_IN_CHAIN",
        "self-signed certificate in certificate chain",
    );
    /// The certificates shown end in one that nothing trusted signed.
    pub(crate) const ISSUER_UNKNOWN: Self = problem(
        "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
        "unable to get local issuer certificate",
    );
    pub(crate) const BAD_SIGNATURE: Self =
        problem("CERT_SIGNATURE_FAILURE", "certificate signature failure");
    pub(crate) const EXPIRED: Self = problem("CERT_HAS_EXPIRED", "certificate has expired");
    pub(crate) const NOT_YET_VALID: Self = problem(
        "CERT_NOT_YET_VALID",
        "certificate is not yet valid or the system clock is incorrect",
    );
    /// It is made for something else than a server, or for an authority's, than signing.
    pub(crate) const INVALID_PURPOSE: Self =
        problem("INVALID_PURPOSE", "unsuitable certificate purpose");
    pub(crate) const PATH_TOO_LONG: Self =
        problem("PATH_LENGTH_EXCEEDED", "path length constraint exceeded");
    pub(crate) const NOT_PERMITTED_NAME: Self = problem(UNSPECIFIED, "permitted subtree violation");
    pub(crate) const UNKNOWN_DEMAND: Self = problem(UNSPECIFIED, "unhandled critical extension");
    /// OpenSSL calls the first of the two "CA signature digest algorithm too weak".
    pub(crate) const WEAK_SIGNATURE: Self = problem(
        UNSPECIFIED,
        "the algorithm it is signed with is too weak (SHA-1) or not supported",
    );

    /// The same of an authority's certificate.
    pub(crate) const fn of_ca(self) -> Self {
        Self {
            of_ca: true,
            ..self
        }
    }

    /// Node's code for it.
    pub fn code(self) -> &'static str {
        self.code
    }

    /// OpenSSL's words for it.
    pub fn words(self) -> &'static str {
        self.words
    }

    /// Whether it is about an authority's certificate, and not the server's own.
    pub fn is_of_ca(self) -> bool {
        self.of_ca
    }

    /// Whether nobody trusted signed the certificates the server showed.
    fn is_of_signer(self) -> bool {
        [
            Self::SELF_SIGNED,
            Self::FIRST_UNVERIFIED,
            Self::SELF_SIGNED_IN_CHAIN,
            Self::ISSUER_UNKNOWN,
        ]
        .contains(&self)
    }

    /// Whether it is about the time a certificate is valid.
    fn is_of_time(self) -> bool {
        [Self::EXPIRED.code, Self::NOT_YET_VALID.code].contains(&self.code)
    }
}
