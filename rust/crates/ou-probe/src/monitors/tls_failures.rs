//! Why TLS with a monitored server failed, in words a person reads. The codes, and OpenSSL's words
//! beside them, are those Node gave: the monitor's page and saved expressions know them.

use crate::monitors::ssl::{parse_x509_der, ParsedX509Certificate};
use crate::monitors::website_api::friendly_error_message;
use rustls::pki_types::CertificateDer;
use rustls::{AlertDescription, CertificateError, Error as RustlsError};
use std::error::Error as StdError;
use std::io::ErrorKind;
use std::net::IpAddr;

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
    fn new(code: &'static str, words: &str, raw: &str) -> Self {
        Self {
            code,
            words: words.to_string(),
            raw: raw.to_string(),
        }
    }

    /// What `error` finds wrong with the certificate of a server asked for as `name`: `leaf`, when
    /// it was kept, sent with `others`.
    pub(crate) fn of(
        error: &CertificateError,
        name: &str,
        leaf: Option<&CertificateDer<'_>>,
        others: &[CertificateDer<'_>],
    ) -> Self {
        let read = |certificate: &CertificateDer<'_>| parse_x509_der(certificate).ok();
        let leaf = leaf.and_then(read);
        match error {
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => Self::new(
                "CERT_HAS_EXPIRED",
                "SSL Certificate Expired.",
                "certificate has expired",
            ),
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                Self::new(
                    "CERT_NOT_YET_VALID",
                    "SSL Certificate Not Yet Valid.",
                    "certificate is not yet valid",
                )
            }
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                let said = wrong_name(name, leaf.as_ref());
                Self::new("ERR_TLS_CERT_ALTNAME_INVALID", &said, &said)
            }
            // A self-signed certificate is often that of a CA, and refused for being one before
            // anyone asks who signed it.
            _ if leaf.as_ref().is_some_and(|leaf| leaf.is_self_signed) => Self::new(
                "DEPTH_ZERO_SELF_SIGNED_CERT",
                "Self Signed Certificate.",
                "self-signed certificate",
            ),
            CertificateError::UnknownIssuer => {
                let mut signers = others.iter().filter_map(read);
                let (code, words, raw) = if others.is_empty() {
                    (
                        "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
                        "SSL Certificate Signed By Unknown Authority.",
                        "unable to verify the first certificate",
                    )
                } else if signers.any(|signer| signer.is_self_signed) {
                    (
                        "SELF_SIGNED_CERT_IN_CHAIN",
                        "Self Signed Certificate.",
                        "self-signed certificate in certificate chain",
                    )
                } else {
                    (
                        "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
                        "SSL Certificate Signed By Unknown Authority.",
                        "unable to get local issuer certificate",
                    )
                };
                Self::new(code, words, raw)
            }
            other => {
                let said = other.to_string();
                let words = if said.contains("CaUsedAsEndEntity") {
                    "The server's certificate is one of a certificate authority, not one for a server."
                        .to_string()
                } else {
                    format!("The server's certificate is not one the probe can check ({said}).")
                };
                Self::new("CERT_REJECTED", &words, &said)
            }
        }
    }
}

/// Node's words (`checkServerIdentity`) for a certificate, `leaf`, that is not for `name`.
fn wrong_name(name: &str, leaf: Option<&ParsedX509Certificate>) -> String {
    let mismatch = "Hostname/IP does not match certificate's altnames";
    let Some(leaf) = leaf else {
        return format!("{mismatch}.");
    };
    let is_address = |name: &str| name.parse::<IpAddr>().is_ok();
    let listed = |kind: &str, addresses: bool| -> Vec<String> {
        let names = leaf.subject_alt_names.iter();
        names
            .filter(|name| is_address(name) == addresses)
            .map(|name| format!("{kind}{name}"))
            .collect()
    };
    if is_address(name) {
        let addresses = listed("", true).join(", ");
        return format!("{mismatch}: IP: {name} is not in the cert's list: {addresses}");
    }
    let mut names = listed("DNS:", false);
    if names.is_empty() {
        // Node took the certificate's common name then, which no browser does.
        return format!("{mismatch}: the certificate has no subject alternative name for a host");
    }
    names.extend(listed("IP Address:", true));
    let names = names.join(", ");
    format!("{mismatch}: Host: {name}. is not in the cert's altnames: {names}")
}

/// What a person reads of a TLS handshake that ended with `error`, which is not about the
/// server's certificate.
pub(crate) fn handshake_words(error: &RustlsError) -> String {
    match error {
        RustlsError::InvalidMessage(_) => {
            "The server did not answer in TLS. The port may be one for plain HTTP or another protocol."
                .to_string()
        }
        RustlsError::AlertReceived(AlertDescription::CertificateRequired) => {
            "The server asks for a client certificate.".to_string()
        }
        RustlsError::AlertReceived(AlertDescription::ProtocolVersion)
        | RustlsError::PeerIncompatible(_) => {
            "The server offers no TLS version and cipher this probe accepts. It needs TLS 1.2 or 1.3."
                .to_string()
        }
        RustlsError::AlertReceived(alert) => {
            format!("The server refused the TLS handshake ({alert:?}).")
        }
        other => other.to_string(),
    }
}

/// What a person reads of a server that hangs up during the handshake.
pub(crate) const CLOSED_IN_HANDSHAKE: &str =
    "The server closed the connection before the TLS handshake was done.";

/// The error that a connection gave, out of those it was put into since: the TLS of the HTTP
/// client puts it into one of kind `Other`.
pub(crate) fn first_given(error: &std::io::Error) -> &std::io::Error {
    let inside = error.get_ref().and_then(|inside| inside.downcast_ref());
    inside.map_or(error, first_given)
}

/// What TLS said, if that is what `error` is about: rustls answers in an [`std::io::Error`].
pub(crate) fn said_by_tls<'a>(error: &'a (dyn StdError + 'static)) -> Option<&'a RustlsError> {
    match error.downcast_ref::<std::io::Error>() {
        Some(error) => first_given(error).get_ref()?.downcast_ref(),
        None => error.downcast_ref(),
    }
}

/// [`handshake_words`] for a handshake over a connection that ended with `error`.
pub(crate) fn broken_handshake_words(error: &std::io::Error) -> String {
    match said_by_tls(error) {
        Some(error) => handshake_words(error),
        None if error.kind() == ErrorKind::UnexpectedEof => CLOSED_IN_HANDSHAKE.to_string(),
        None => friendly_error_message(&error.to_string()),
    }
}

#[cfg(test)]
mod tests;
