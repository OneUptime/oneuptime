//! Why TLS with a monitored server failed, in words a person reads. The codes, and OpenSSL's words
//! beside them, are those Node gave: the monitor's page and saved expressions know them.

use crate::monitors::website_api::friendly_error_message;
use ou_tls::{ChainProblem, TlsError};

/// What is wrong with a server's certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CertificateFault {
    /// Node's code for it.
    pub(crate) code: &'static str,
    /// What a person reads.
    pub(crate) words: String,
    /// What OpenSSL says of it.
    pub(crate) raw: String,
}

impl CertificateFault {
    /// What `error` finds wrong with the server's certificate, if it is about that.
    pub(crate) fn of(error: &TlsError) -> Option<Self> {
        let raw = error.to_string();
        let (code, words) = match error {
            TlsError::Certificate(problem) => (problem.code(), words_of(*problem)),
            TlsError::Name(_) | TlsError::NoName(_) => {
                ("ERR_TLS_CERT_ALTNAME_INVALID", raw.clone())
            }
            _ => return None,
        };
        Some(Self { code, words, raw })
    }
}

fn words_of(problem: ChainProblem) -> String {
    match problem.code() {
        "CERT_HAS_EXPIRED" => "SSL Certificate Expired.",
        "CERT_NOT_YET_VALID" => "SSL Certificate Not Yet Valid.",
        "DEPTH_ZERO_SELF_SIGNED_CERT" | "SELF_SIGNED_CERT_IN_CHAIN" => "Self Signed Certificate.",
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
        | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY"
        | "UNABLE_TO_GET_ISSUER_CERT" => "SSL Certificate Signed By Unknown Authority.",
        _ => {
            let why = problem.words();
            return format!("The server's certificate is not one the probe takes ({why}).");
        }
    }
    .to_string()
}

/// What a person reads of a TLS connection that ended with `error`, which is not about the
/// server's certificate.
pub(crate) fn handshake_words(error: &TlsError) -> String {
    /// What a server says that asked for a certificate and got none (RFC 8446, 6.2).
    const CERTIFICATE_REQUIRED: &str = "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED";
    match error {
        TlsError::NotTls => {
            "The server did not answer in TLS. The port may be one for plain HTTP or another protocol."
                .to_string()
        }
        TlsError::Closed => CLOSED_IN_HANDSHAKE.to_string(),
        TlsError::NoCommonVersion(_) => {
            "The server offers no TLS version and cipher this probe accepts. It needs TLS 1.2 or 1.3."
                .to_string()
        }
        TlsError::NoCommonCipher(_) => {
            "The server and this probe have no TLS cipher in common, or the server has no site under this name."
                .to_string()
        }
        TlsError::WeakKeyExchange => {
            "The server's Diffie-Hellman key is too short. It needs at least 2048 bits.".to_string()
        }
        TlsError::Alert(_) if error.code().as_deref() == Some(CERTIFICATE_REQUIRED) => {
            "The server asks for a client certificate.".to_string()
        }
        TlsError::Alert(alert) => format!("The server refused the TLS handshake ({alert})."),
        other => other.to_string(),
    }
}

/// What a person reads of a server that hangs up during the handshake.
pub(crate) const CLOSED_IN_HANDSHAKE: &str =
    "The server closed the connection before the TLS handshake was done.";

/// [`handshake_words`] for a handshake over a connection that ended with `error`.
pub(crate) fn broken_handshake_words(error: &std::io::Error) -> String {
    match TlsError::of(error) {
        Some(error) => handshake_words(error),
        None => friendly_error_message(&error.to_string()),
    }
}

#[cfg(test)]
mod tests;
