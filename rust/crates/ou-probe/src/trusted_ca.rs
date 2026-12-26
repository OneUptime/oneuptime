//! The certificate authorities of your own that the probe trusts beside the
//! public ones (#12974): the certificates in the PEM file `NODE_EXTRA_CA_CERTS`
//! names. Docker Compose points it at the file `TRUSTED_CA_CERTIFICATES_FILE`
//! names in config.env, and the Helm chart at `ssl.trustedCaBundle`. It trusts
//! those of its container too, where an image of your own puts a company's.
//!
//! Node.js read that file once, when the Node probe started, and trusted its
//! certificates in every TLS connection the probe made: to OneUptime, and in
//! its Website, API, External Status Page, Custom Code, SSL and Domain checks.
//! A OneUptime served with a private certificate authority's certificate, or a
//! proxy that inspects TLS, is reached only through them. The Rust probe reads
//! the same file once, when it starts, and trusts them in the same places.
//!
//! The file is read as Common's `TrustedCaCertificates.parse` reads it: each
//! block between `BEGIN CERTIFICATE` and `END CERTIFICATE` that holds only
//! base64 is a certificate, and a block that cannot be read as one is skipped.

use base64::Engine;
use ou_config::{ConfigWarning, EnvSource};
use ou_http_kit::with_process_roots;
use ou_tls::Roots;
use rustls_pki_types::CertificateDer;
use std::sync::Arc;

/// The setting that names the file, as Node.js reads it.
pub const NODE_EXTRA_CA_CERTS: &str = "NODE_EXTRA_CA_CERTS";

/// Where a certificate's block starts and ends in a PEM file.
const BEGIN_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----";
const END_CERTIFICATE: &str = "-----END CERTIFICATE-----";

/// The certificate authorities of your own the probe trusts. Empty when
/// `NODE_EXTRA_CA_CERTS` names no file, or one the probe could not use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedCas {
    certificates: Arc<Vec<CertificateDer<'static>>>,
}

impl TrustedCas {
    /// The certificates of the file `NODE_EXTRA_CA_CERTS` names in `env`. A
    /// file that cannot be read or holds no certificate leaves the probe
    /// trusting the public certificate authorities only, as Node.js does, and
    /// says so in `warnings`, as does a block that is not a certificate.
    ///
    /// From here on the probe's process trusts its container's certificates too.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        Roots::trust_the_systems();
        let Some(file) = env.get_non_empty(NODE_EXTRA_CA_CERTS) else {
            return Self::default();
        };
        let mut warn = |message: String| {
            warnings.push(ConfigWarning {
                key: NODE_EXTRA_CA_CERTS.to_string(),
                message,
            });
        };
        let pem = match std::fs::read_to_string(&file) {
            Ok(pem) => pem,
            Err(error) => {
                warn(format!(
                    "Could not read {file} ({error}): the probe trusts no certificate authority of your own."
                ));
                return Self::default();
            }
        };
        let (trusted, unreadable_blocks) = Self::from_pem(&pem);
        if trusted.is_empty() {
            warn(format!(
                "{file} holds no certificate: the probe trusts no certificate authority of your own."
            ));
        } else if unreadable_blocks > 0 {
            warn(format!(
                "{unreadable_blocks} of the blocks marked as certificates in {file} could not be read as one: the probe trusts the other {} only.",
                trusted.len()
            ));
        }
        trusted
    }

    /// The certificates of the PEM bundle `pem`, in order, and how many blocks
    /// marked as certificates could not be read as one.
    pub fn from_pem(pem: &str) -> (Self, usize) {
        let mut certificates = Vec::new();
        let mut unreadable_blocks = 0;
        let mut rest = pem;
        while let Some(begin) = rest.find(BEGIN_CERTIFICATE) {
            let after_begin = &rest[begin + BEGIN_CERTIFICATE.len()..];
            let Some(end) = after_begin.find(END_CERTIFICATE) else {
                break;
            };
            let body = &after_begin[..end];
            if !is_base64_block(body) {
                // Not a block from this BEGIN: look again from the next one.
                rest = &rest[begin + 1..];
                continue;
            }
            match certificate_of(body) {
                Some(certificate) => certificates.push(certificate),
                None => unreadable_blocks += 1,
            }
            rest = &after_begin[end + END_CERTIFICATE.len()..];
        }
        (
            Self {
                certificates: Arc::new(certificates),
            },
            unreadable_blocks,
        )
    }

    /// How many certificate authorities of your own the probe trusts.
    pub fn len(&self) -> usize {
        self.certificates.len()
    }

    /// Whether it trusts none.
    pub fn is_empty(&self) -> bool {
        self.certificates.is_empty()
    }

    /// The certificates, in the file's order.
    pub fn certificates(&self) -> &[CertificateDer<'static>] {
        &self.certificates
    }

    /// `builder`, trusting these besides what the probe's process trusts.
    pub fn trusted_by(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        self.certificates
            .iter()
            .filter_map(|certificate| reqwest::Certificate::from_der(certificate).ok())
            .fold(
                with_process_roots(builder),
                reqwest::ClientBuilder::add_root_certificate,
            )
    }
}

/// What a connection of the probe trusts: what its process trusts, and `extra`.
pub(crate) fn roots_with(extra: &[CertificateDer<'static>]) -> Roots {
    Roots::of_process().with_der(extra.iter().map(AsRef::as_ref))
}

/// Whether `body` is what the PEM pattern of `TrustedCaCertificates` takes
/// between the markers: one or more base64 characters and spaces.
fn is_base64_block(body: &str) -> bool {
    !body.is_empty()
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=') || c.is_whitespace())
}

/// The certificate a block's base64 holds, when it is one a TLS client can trust.
fn certificate_of(body: &str) -> Option<CertificateDer<'static>> {
    let base64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(base64)
        .ok()?;
    let is_one = !Roots::of_der([der.as_slice()]).is_empty();
    is_one.then(|| CertificateDer::from(der))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{BoxError, TestCa};

    type TestResult = Result<(), BoxError>;

    fn warnings_for(file: &str) -> (TrustedCas, Vec<String>) {
        let mut warnings = Vec::new();
        let trusted = TrustedCas::from_env(
            &EnvSource::from_pairs([(NODE_EXTRA_CA_CERTS, file)]),
            &mut warnings,
        );
        let messages = warnings
            .into_iter()
            .map(|warning| {
                assert_eq!(warning.key, NODE_EXTRA_CA_CERTS);
                warning.message
            })
            .collect();
        (trusted, messages)
    }

    #[test]
    fn reads_each_certificate_of_the_file_as_common_parses_it() -> TestResult {
        let first = TestCa::new()?;
        let second = TestCa::new()?;
        let pem = format!(
            "Example Root CA\n{}junk between blocks\n{}{BEGIN_CERTIFICATE}\nbm90IGEgY2VydGlmaWNhdGU=\n{END_CERTIFICATE}\n{BEGIN_CERTIFICATE}\n%%%\n{END_CERTIFICATE}\n{BEGIN_CERTIFICATE}\nAAAA",
            first.pem(),
            second.pem(),
        );
        let (trusted, unreadable_blocks) = TrustedCas::from_pem(&pem);
        // Both certificates, in order. The block of base64 that is no
        // certificate is counted; the block with other characters, and the
        // one with no end, are not blocks at all.
        assert_eq!(
            trusted.certificates(),
            &[first.cert.clone(), second.cert.clone()]
        );
        assert_eq!(trusted.len(), 2);
        assert!(!trusted.is_empty());
        assert_eq!(unreadable_blocks, 1);
        // A BEGIN inside a block that does not end before the next BEGIN: the
        // block starts at the second one, as the pattern finds it.
        let nested = format!("{BEGIN_CERTIFICATE}\n{}", first.pem());
        assert_eq!(
            TrustedCas::from_pem(&nested),
            (
                TrustedCas {
                    certificates: Arc::new(vec![first.cert.clone()])
                },
                0
            )
        );
        // Invalid base64 between the markers is a block that is no certificate.
        assert_eq!(
            TrustedCas::from_pem(&format!("{BEGIN_CERTIFICATE}\nA\n{END_CERTIFICATE}")).1,
            1
        );
        Ok(())
    }

    #[test]
    fn says_why_a_file_gives_no_certificate_authority() -> TestResult {
        let dir = tempfile::tempdir()?;
        // Not set, or blank: nothing to read, nothing to say.
        let mut warnings = Vec::new();
        assert!(TrustedCas::from_env(&EnvSource::default(), &mut warnings).is_empty());
        assert!(TrustedCas::from_env(
            &EnvSource::from_pairs([(NODE_EXTRA_CA_CERTS, " ")]),
            &mut warnings
        )
        .is_empty());
        assert!(warnings.is_empty());

        // A file that is not there.
        let missing = dir.path().join("missing.pem").display().to_string();
        let (trusted, messages) = warnings_for(&missing);
        assert!(trusted.is_empty());
        assert_eq!(messages.len(), 1);
        assert!(
            messages[0].starts_with(&format!("Could not read {missing} (")),
            "{messages:?}"
        );
        assert!(
            messages[0].ends_with("): the probe trusts no certificate authority of your own."),
            "{messages:?}"
        );

        // A file with no certificate in it.
        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "no certificate here\n")?;
        let empty = empty.display().to_string();
        assert_eq!(
            warnings_for(&empty),
            (
                TrustedCas::default(),
                vec![format!(
                    "{empty} holds no certificate: the probe trusts no certificate authority of your own."
                )]
            )
        );

        // A file with a certificate and a block that is not one.
        let ca = TestCa::new()?;
        let mixed = dir.path().join("mixed.pem");
        std::fs::write(
            &mixed,
            format!(
                "{}{BEGIN_CERTIFICATE}\nbm90IGEgY2VydGlmaWNhdGU=\n{END_CERTIFICATE}\n",
                ca.pem()
            ),
        )?;
        let mixed = mixed.display().to_string();
        let (trusted, messages) = warnings_for(&mixed);
        assert_eq!(trusted.certificates(), std::slice::from_ref(&ca.cert));
        assert_eq!(
            messages,
            vec![format!(
                "1 of the blocks marked as certificates in {mixed} could not be read as one: the probe trusts the other 1 only."
            )]
        );

        // A file of certificates only: trusted, and nothing to say.
        let good = dir.path().join("good.pem");
        std::fs::write(&good, ca.pem())?;
        let (trusted, messages) = warnings_for(&good.display().to_string());
        assert_eq!(trusted.certificates(), std::slice::from_ref(&ca.cert));
        assert!(messages.is_empty());
        Ok(())
    }
}
