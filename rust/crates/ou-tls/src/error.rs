//! Why a TLS connection was not made, or ended.

use openssl::error::{Error as Told, ErrorStack};
use openssl::ssl::{Error as SslError, ErrorCode};
use openssl::x509::X509VerifyResult;
use ou_connect::NameMismatch;
use std::ffi::c_int;
use std::fmt;
use std::io;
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
    /// The server ended the handshake before it chose a cipher. A few servers do so as well for
    /// a site they do not serve, so the words name both.
    #[error("no common cipher, or no site under this name: the server refused every TLS cipher offered ({0})")]
    NoCommonCipher(Alert),
    /// The server speaks none of the TLS versions the connection allows: it said so, or it
    /// answered in one that is not allowed.
    #[error("no common TLS version: the server speaks none that this connection allows (TLS 1.2 and 1.3 unless set otherwise)")]
    NoCommonVersion(Option<Alert>),
    /// The server's Diffie-Hellman key is under 2048 bits.
    #[error("the server's Diffie-Hellman key is too short: at least 2048 bits are needed")]
    WeakKeyExchange,
    /// What answers on the port does not speak TLS.
    #[error("the server does not speak TLS on this port")]
    NotTls,
    /// The server closed the connection before the handshake was done.
    #[error("the server closed the connection before the TLS handshake was done")]
    Closed,
    /// The server ended the connection and named another reason.
    #[error("the server ended the TLS connection ({0})")]
    Alert(Alert),
    /// What the server sent as the OCSP response it was asked for is none. It can be reached by
    /// a connection that does not ask.
    #[error("the server sent an OCSP response that cannot be read")]
    UnreadableOcsp,
    /// The client's own certificate, key, ciphers or versions cannot be used.
    #[error("TLS could not be set up: {0}")]
    Setup(String),
    /// Anything else, in OpenSSL's words.
    #[error("TLS failed: {words}")]
    Other { words: String, code: Option<String> },
}

/// What a server ended a connection with (RFC 8446, 6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alert {
    number: u8,
    /// OpenSSL's words for it, if it has any (`tlsv1 alert internal error`).
    words: Option<&'static str>,
}

impl Alert {
    /// The alert `error` tells of, if the server sent one. OpenSSL has the same errors for a few
    /// things it finds itself.
    fn of(error: &Told) -> Option<Self> {
        let is_sent = error.data()?.starts_with("SSL alert number");
        let number = u8::try_from(error.reason_code() - ALERTS).ok()?;
        is_sent.then(|| Self {
            number,
            words: error.reason(),
        })
    }

    /// Node knew nothing of one without words but that the connection was closed.
    fn code(self) -> String {
        self.words.map_or_else(|| CLOSED.to_string(), code_of)
    }
}

impl fmt::Display for Alert {
    /// Its number, and its name if it has one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "alert {}", self.number)?;
        let Some(words) = self.words else {
            return Ok(());
        };
        let name = ["tls alert ", "tlsv1 alert ", "tlsv13 alert ", "tlsv1 "]
            .iter()
            .find_map(|start| words.strip_prefix(start));
        write!(f, ", {}", name.unwrap_or(words))
    }
}

// OpenSSL's numbers for what ends a connection (`SSL_R_...`).
const HTTPS_PROXY_REQUEST: c_int = 155;
const HTTP_REQUEST: c_int = 156;
const UNSUPPORTED_PROTOCOL: c_int = 258;
const WRONG_VERSION_NUMBER: c_int = 267;
const DH_KEY_TOO_SMALL: c_int = 394;
const BAD_CERTIFICATE_STATUS_RESPONSE: c_int = 1113;
/// What a server's alert is numbered from.
const ALERTS: c_int = 1000;

// The alerts that say what the two sides do not have in common (RFC 8446, 6.2).
const HANDSHAKE_FAILURE: u8 = 40;
const PROTOCOL_VERSION: u8 = 70;
const INSUFFICIENT_SECURITY: u8 = 71;

/// OpenSSL's number for its TLS library (`ERR_LIB_SSL`).
const LIBRARY_SSL: c_int = 20;
/// Its number for what the system reports (`ERR_LIB_SYS`).
const LIBRARY_SYSTEM: c_int = 2;

/// Node's code for a connection the server closed.
const CLOSED: &str = "ECONNRESET";

const NO_REASON: &str = "OpenSSL gave no reason";

impl TlsError {
    /// The reason of TLS `error` carries, if it is one.
    pub fn of(error: &io::Error) -> Option<&Self> {
        error.get_ref()?.downcast_ref()
    }

    /// The code Node's error had for it (`error.code`), if it is one Node had a code for.
    pub fn code(&self) -> Option<String> {
        let code = match self {
            Self::Certificate(problem) => problem.code(),
            Self::Name(_) | Self::NoName(_) => NameMismatch::CODE,
            Self::NoCommonVersion(None) => "ERR_SSL_UNSUPPORTED_PROTOCOL",
            Self::WeakKeyExchange => "ERR_SSL_DH_KEY_TOO_SMALL",
            Self::NotTls => "ERR_SSL_WRONG_VERSION_NUMBER",
            Self::Closed => CLOSED,
            Self::NoCommonCipher(alert)
            | Self::NoCommonVersion(Some(alert))
            | Self::Alert(alert) => return Some(alert.code()),
            Self::Other { code, .. } => return code.clone(),
            Self::UnreadableOcsp | Self::Setup(_) => return None,
        };
        Some(code.to_string())
    }

    /// Its words and what a log needs beside them: that a certificate is a CA's, where the words
    /// do not say whose it is, and the code.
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

    /// Whether OpenSSL gave no reason: it says once why a connection ended.
    pub(crate) fn is_silent(&self) -> bool {
        matches!(self, Self::Other { words, .. } if words == NO_REASON)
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
        matches!(self, Self::Alert(alert) if matches!(alert.number, 42..=46 | 48 | 116))
    }

    /// What ended a handshake. `chosen` is whether the server had chosen a cipher.
    pub(crate) fn of_handshake(error: SslError, chosen: bool) -> io::Error {
        let ended = matches!(error.code(), ErrorCode::ZERO_RETURN | ErrorCode::SYSCALL);
        match error.into_io_error() {
            Ok(network) => network,
            Err(error) => match error.ssl_error() {
                Some(errors) => Self::told(errors, chosen).into(),
                None if ended => Self::Closed.into(),
                None => Self::other(error.to_string()).into(),
            },
        }
    }

    /// `error` of a connection that stood, with the server's reason if it gave one.
    pub(crate) fn of_connection(error: io::Error) -> io::Error {
        let told = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<SslError>())
            .and_then(SslError::ssl_error)
            .map(|errors| Self::told(errors, true));
        told.map_or(error, io::Error::from)
    }

    /// What could not be set up before anything was sent.
    pub(crate) fn of_setup(errors: &ErrorStack) -> Self {
        Self::Setup(reasons(errors))
    }

    /// What Node had no code for, in `words`.
    pub(crate) fn other(words: impl Into<String>) -> Self {
        Self::Other {
            words: words.into(),
            code: None,
        }
    }

    /// What `errors` say, by the first that is of TLS.
    fn told(errors: &ErrorStack, chosen: bool) -> Self {
        let mut of_tls = (errors.errors().iter()).filter(|told| told.library_code() == LIBRARY_SSL);
        let Some(first) = of_tls.next() else {
            return Self::other(reasons(errors));
        };
        if let Some(alert) = Alert::of(first) {
            return match alert.number {
                PROTOCOL_VERSION => Self::NoCommonVersion(Some(alert)),
                HANDSHAKE_FAILURE | INSUFFICIENT_SECURITY if !chosen => Self::NoCommonCipher(alert),
                _ => Self::Alert(alert),
            };
        }
        match first.reason_code() {
            UNSUPPORTED_PROTOCOL => Self::NoCommonVersion(None),
            WRONG_VERSION_NUMBER | HTTP_REQUEST | HTTPS_PROXY_REQUEST => Self::NotTls,
            DH_KEY_TOO_SMALL => Self::WeakKeyExchange,
            BAD_CERTIFICATE_STATUS_RESPONSE => Self::UnreadableOcsp,
            _ => Self::Other {
                words: reasons(errors),
                code: first.reason().map(code_of),
            },
        }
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

/// Node's code for an error of TLS, which it made of OpenSSL's words for it.
fn code_of(words: &str) -> String {
    // OpenSSL 4 says "tls alert" where Node's OpenSSL 3 said "ssl/tls alert".
    let since_4 = if words.starts_with("tls alert ") {
        "SSL/"
    } else {
        ""
    };
    let words = words.to_uppercase().replace(' ', "_");
    format!("ERR_SSL_{since_4}{words}")
}

/// OpenSSL's reasons for `errors`, each once.
fn reasons(errors: &ErrorStack) -> String {
    let mut said: Vec<String> = errors
        .errors()
        .iter()
        .map(|error| match error.reason() {
            Some(reason) => reason.to_string(),
            None if error.library_code() == LIBRARY_SYSTEM => {
                io::Error::from_raw_os_error(error.reason_code()).to_string()
            }
            None => format!("error {:08X}", error.code()),
        })
        .collect();
    said.dedup();
    if said.is_empty() {
        return NO_REASON.to_string();
    }
    said.join(", ")
}

/// OpenSSL's line for the last of `errors`, which is the one Node prints.
pub(crate) fn line(errors: &ErrorStack) -> String {
    errors.errors().last().map_or_else(String::new, |error| {
        format!(
            "error:{:08X}:{}::{}",
            error.code(),
            error.library().unwrap_or_default(),
            error.reason().unwrap_or_default()
        )
    })
}

/// What OpenSSL found wrong with a server's certificates: the last thing, as Node reported it, in
/// OpenSSL's words. Node added to a few of them how to run Node.js, which would mislead here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("{words}")]
pub struct ChainProblem {
    number: c_int,
    words: &'static str,
    /// How far from the server's own certificate the one it is about is.
    depth: u32,
}

// OpenSSL's numbers for what it finds wrong with certificates (`X509_V_ERR_...`).
const ISSUER_NOT_FOUND: c_int = 2;
const NOT_YET_VALID: c_int = 9;
const EXPIRED: c_int = 10;
const BAD_NOT_BEFORE: c_int = 13;
const BAD_NOT_AFTER: c_int = 14;
const SELF_SIGNED: c_int = 18;
const SELF_SIGNED_IN_CHAIN: c_int = 19;
const ISSUER_UNKNOWN: c_int = 20;
const FIRST_UNVERIFIED: c_int = 21;
const INVALID_PURPOSE: c_int = 26;
const NOT_PERMITTED_NAME: c_int = 47;
const EXCLUDED_NAME: c_int = 48;

/// Node's code for what it had no name for.
const UNSPECIFIED: &str = "UNSPECIFIED";

/// The codes Node had (`error.code`), which are OpenSSL's names.
const CODES: [(c_int, &str); 20] = [
    (ISSUER_NOT_FOUND, "UNABLE_TO_GET_ISSUER_CERT"),
    (4, "UNABLE_TO_DECRYPT_CERT_SIGNATURE"),
    (6, "UNABLE_TO_DECODE_ISSUER_PUBLIC_KEY"),
    (7, "CERT_SIGNATURE_FAILURE"),
    (NOT_YET_VALID, "CERT_NOT_YET_VALID"),
    (EXPIRED, "CERT_HAS_EXPIRED"),
    (BAD_NOT_BEFORE, "ERROR_IN_CERT_NOT_BEFORE_FIELD"),
    (BAD_NOT_AFTER, "ERROR_IN_CERT_NOT_AFTER_FIELD"),
    (17, "OUT_OF_MEM"),
    (SELF_SIGNED, "DEPTH_ZERO_SELF_SIGNED_CERT"),
    (SELF_SIGNED_IN_CHAIN, "SELF_SIGNED_CERT_IN_CHAIN"),
    (ISSUER_UNKNOWN, "UNABLE_TO_GET_ISSUER_CERT_LOCALLY"),
    (FIRST_UNVERIFIED, "UNABLE_TO_VERIFY_LEAF_SIGNATURE"),
    (22, "CERT_CHAIN_TOO_LONG"),
    (23, "CERT_REVOKED"),
    (25, "PATH_LENGTH_EXCEEDED"),
    (INVALID_PURPOSE, "INVALID_PURPOSE"),
    (27, "CERT_UNTRUSTED"),
    (28, "CERT_REJECTED"),
    (79, "INVALID_CA"),
];

impl ChainProblem {
    /// What OpenSSL says of a server that sends its own certificate alone when nothing trusted
    /// signed it. It does not say so while a partial chain is allowed.
    pub(crate) const FIRST_UNVERIFIED: Self = Self {
        number: FIRST_UNVERIFIED,
        words: "unable to verify the first certificate",
        depth: 0,
    };

    /// What OpenSSL says of a name that is not among those the authority may sign for.
    pub(crate) const NOT_PERMITTED_NAME: Self = Self {
        number: NOT_PERMITTED_NAME,
        words: "permitted subtree violation",
        depth: 0,
    };

    /// What OpenSSL says of a name among those the authority may not sign for.
    pub(crate) const EXCLUDED_NAME: Self = Self {
        number: EXCLUDED_NAME,
        words: "excluded subtree violation",
        depth: 0,
    };

    /// What OpenSSL found wrong with the certificate `depth` steps from the server's own.
    pub(crate) fn at(result: X509VerifyResult, depth: u32) -> Self {
        Self {
            number: result.as_raw(),
            words: result.error_string(),
            depth,
        }
    }

    /// Node's code for it, `UNSPECIFIED` where Node had none.
    pub fn code(self) -> &'static str {
        CODES
            .iter()
            .find(|(number, _)| *number == self.number)
            .map_or(UNSPECIFIED, |(_, code)| code)
    }

    /// OpenSSL's words for it, without Node's advice.
    pub fn words(self) -> &'static str {
        self.words
    }

    /// Whether nothing trusted signed the certificate it is about.
    pub(crate) fn is_unknown_issuer(self) -> bool {
        self.number == ISSUER_UNKNOWN
    }

    /// The same, in all the ways OpenSSL says it: the certificates shown end in one that signs
    /// itself, or in one whose signer is not known.
    fn is_of_signer(self) -> bool {
        [
            ISSUER_NOT_FOUND,
            SELF_SIGNED,
            SELF_SIGNED_IN_CHAIN,
            ISSUER_UNKNOWN,
            FIRST_UNVERIFIED,
        ]
        .contains(&self.number)
    }

    /// Whether it is about a CA's certificate, and its words do not say so.
    fn is_of_ca(self) -> bool {
        self.depth > 0 && (self.is_of_time() || self.number == INVALID_PURPOSE)
    }

    /// Whether it is about the time a certificate is valid, which OpenSSL looks at last.
    pub(crate) fn is_of_time(self) -> bool {
        [NOT_YET_VALID, EXPIRED, BAD_NOT_BEFORE, BAD_NOT_AFTER].contains(&self.number)
    }
}

#[cfg(test)]
mod tests {
    use super::reasons;
    use openssl::ssl::{SslContext, SslMethod};

    #[test]
    fn what_the_system_reports_is_said_in_its_words() -> Result<(), Box<dyn std::error::Error>> {
        let mut context = SslContext::builder(SslMethod::tls_client())?;
        let refused = context.set_certificate_chain_file("/no/such/file");
        let said = reasons(&refused.err().ok_or("there is no such file")?);
        assert!(
            said.starts_with("No such file or directory (os error 2)"),
            "{said}"
        );
        Ok(())
    }
}
