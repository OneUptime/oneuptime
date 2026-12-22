//! The certificates and keys a connection is given, in PEM, checked before they are saved: a form
//! that says what is wrong, not a test that fails at every try (`HttpStepCertificates.ts`,
//! `CrowdSecCertificates.ts`).

use crate::ConnectorError;
use ou_security::log_parsers::js::js_len;
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use rustls::RootCertStore;

/// The most one may hold: a bundle of a few certificates is a few kilobytes.
const MAX_LENGTH: usize = 64 * 1024;
const BEGIN_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----";
const KEY_LABELS: [&str; 4] = [
    "PRIVATE KEY",
    "RSA PRIVATE KEY",
    "EC PRIVATE KEY",
    "DSA PRIVATE KEY",
];

/// What is wrong with a text that should be certificates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    /// It holds a private key, which nobody asked for.
    HoldsAKey,
    /// It is longer than any bundle.
    TooLong,
    /// It is no certificate, or none that can be read.
    NotACertificate,
}

/// The part of `pem` from a `label`'s BEGIN line to its END line.
fn block<'a>(pem: &'a str, label: &str) -> Option<&'a str> {
    let (begin, end) = (
        format!("-----BEGIN {label}-----"),
        format!("-----END {label}-----"),
    );
    let start = pem.find(&begin)?;
    let length = pem[start..].find(&end)?;
    pem.get(start..start + length + end.len())
}

/// The certificates of `pem`, in order.
pub(crate) fn certificates(pem: &str) -> Result<Vec<CertificateDer<'static>>, Problem> {
    if pem.contains("PRIVATE KEY-----") {
        return Err(Problem::HoldsAKey);
    }
    if js_len(pem) > MAX_LENGTH {
        return Err(Problem::TooLong);
    }
    let certificates = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Problem::NotACertificate)?;
    let is_read = |certificate: &CertificateDer<'static>| {
        RootCertStore::empty().add(certificate.clone()).is_ok()
    };
    if certificates.is_empty() || !certificates.iter().all(is_read) {
        return Err(Problem::NotACertificate);
    }
    Ok(certificates)
}

/// Checks that `pem`, the setting titled `title`, is the key of `certificates`' first, and one
/// OneUptime can use.
pub(crate) fn check_key(
    pem: &str,
    title: &str,
    certificates: Vec<CertificateDer<'static>>,
    certificate_title: &str,
) -> Result<(), ConnectorError> {
    let refuse = |why: &str| Err(ConnectorError::new(format!("{title} {why}")));
    if js_len(pem) > MAX_LENGTH {
        return refuse("is longer than 64 KB. Paste only the machine's private key.");
    }
    let is_encrypted = pem.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || pem
            .split("Proc-Type:")
            .skip(1)
            .any(|rest| rest.trim_start().starts_with("4,ENCRYPTED"));
    if is_encrypted {
        return refuse("is protected with a passphrase, which OneUptime cannot give it. Save it without one, with openssl pkey -in oneuptime.key -out oneuptime-plain.key, and paste that.");
    }
    if pem.contains(BEGIN_CERTIFICATE) {
        return refuse("holds a certificate as well as a key. Paste the certificate in its own field, and only the key here.");
    }
    let Some(block) = KEY_LABELS.iter().find_map(|label| block(pem, label)) else {
        return refuse("is not a private key in PEM. Paste the machine's key, from -----BEGIN PRIVATE KEY----- to -----END PRIVATE KEY-----.");
    };
    let unreadable = "is not a private key OneUptime can read. Paste the machine's key, from -----BEGIN PRIVATE KEY----- to -----END PRIVATE KEY-----, without a passphrase.";
    let Ok(key) = PrivateKeyDer::from_pem_slice(block.as_bytes()) else {
        return refuse(unreadable);
    };
    match CertifiedKey::from_der(certificates, key, &default_provider()) {
        Ok(_) => Ok(()),
        Err(rustls::Error::InconsistentKeys(_)) => refuse(&format!(
            "is not the key of the {certificate_title}. Paste the key the certificate was made with."
        )),
        Err(_) => refuse(unreadable),
    }
}
