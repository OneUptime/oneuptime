//! Asks a certificate's issuer whether it has revoked the certificate, the way a browser does
//! (`CertificateRevocationChecker.ts`), which validating a TLS connection never does. A
//! revoked certificate still has a trusted issuer, a matching host name and current dates.
//!
//! In order, stopping at the first signed, current answer:
//!
//! 1. the OCSP response the server stapled to its handshake (no request);
//! 2. the issuer's OCSP responders named in the certificate;
//! 3. the issuer's CRLs named in the certificate.
//!
//! An answer counts only once it is known to be the issuer's own: signed with the key that
//! signed the certificate (or, for OCSP, by a responder that key authorized), about this
//! exact certificate, and current.
//!
//! No answer is NOT a revocation: like browsers, the check "soft-fails", so a responder that
//! is down or a probe without internet access never takes a healthy site down. Answers are
//! kept between checks and shared by every monitor of the probe ([`cache`]).

mod answer;
pub(crate) mod cache;
mod certificate;
mod crl;
mod der;
mod http_client;
mod ocsp;
mod signature;
#[cfg(test)]
pub(crate) mod test_pki;
#[cfg(test)]
mod tests;

pub(crate) use http_client::RevocationEgress;

use crate::trusted_ca::roots_with;
use answer::RevocationAnswer;
use cache::{CrlDownload, KeptCrl, RevocationCaches};
use certificate::{CertificateInfo, Issuer};
use chrono::{DateTime, Utc};
use http_client::{seconds, CrlAnswer};
use ou_runtime::faults;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a check waits for at most, on top of the TLS handshake
/// (`DEFAULT_REVOCATION_CHECK_TIMEOUT_IN_MS`).
pub(crate) const DEFAULT_REVOCATION_CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// OCSP responders and CRLs asked per certificate (`MAX_SOURCES_PER_KIND`); real certificates
/// name one or two.
const MAX_SOURCES_PER_KIND: usize = 2;

/// Outcome of a revocation check (`CertificateRevocationCheckResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RevocationCheckOutcome {
    /// `"Not Revoked"`, `"Revoked"`, or `"Unknown"`.
    pub(crate) status: String,
    /// `"Stapled OCSP"`, `"OCSP"`, or `"CRL"`.
    pub(crate) method: Option<String>,
    /// When the certificate was revoked (when `status == "Revoked"`).
    pub(crate) revoked_at: Option<DateTime<Utc>>,
    /// Why it was, in words ("Key Compromise").
    pub(crate) reason: Option<String>,
    /// Why the status is `"Unknown"`.
    pub(crate) error: Option<String>,
}

impl RevocationCheckOutcome {
    fn unknown(error: impl Into<String>) -> Self {
        Self {
            status: "Unknown".to_string(),
            method: None,
            revoked_at: None,
            reason: None,
            error: Some(error.into()),
        }
    }

    /// The outcome of an issuer's answer got by `method`, or why it is no answer.
    fn of(answer: RevocationAnswer, method: &str) -> Result<Self, String> {
        let (status, revoked_at, reason) = match answer {
            RevocationAnswer::NotRevoked { .. } => ("Not Revoked", None, None),
            RevocationAnswer::Revoked {
                revoked_at, reason, ..
            } => ("Revoked", Some(revoked_at), reason),
            RevocationAnswer::NoAnswer(problem) => return Err(problem),
        };
        Ok(Self {
            status: status.to_string(),
            method: Some(method.to_string()),
            revoked_at,
            reason,
            error: None,
        })
    }
}

/// The sentence that says a certificate is revoked, for the failure cause of a Website or API
/// check and the certificate problem of an SSL check (`describeRevocation`). Starts the way
/// TLS errors do ("certificate has expired").
pub(crate) fn describe_revocation(result: &RevocationCheckOutcome) -> String {
    let mut sentence = "certificate has been revoked by its issuer".to_string();
    if let Some(at) = result.revoked_at {
        sentence.push_str(&format!(" on {} UTC", at.format("%Y-%m-%d %H:%M:%S")));
    }
    if let Some(reason) = &result.reason {
        sentence.push_str(&format!(" (reason: {reason})"));
    }
    sentence.push_str(match result.method.as_deref() {
        Some("Stapled OCSP") => ", according to the OCSP response the server sent",
        Some("OCSP") => ", according to the issuer's OCSP responder",
        Some("CRL") => ", according to the issuer's certificate revocation list",
        _ => "",
    });
    sentence.push_str(". Browsers refuse a revoked certificate.");
    sentence
}

/// Asks the issuer of the certificate `leaf_der` whether it has revoked it, with the answers
/// and CRLs the probe keeps between checks (`CertificateRevocationChecker.check`).
///
/// `sent_der` are the certificates the server sent with it, and `stapled_ocsp` the OCSP
/// response, if any. Each lookup is waited for until `timeout` is up; one still under way
/// then finishes on its own, and fills the cache for the next check.
///
/// Never fails: anything that goes wrong is an `Unknown` status with a reason.
pub(crate) async fn check_certificate_revocation(
    leaf_der: &[u8],
    sent_der: &[Vec<u8>],
    stapled_ocsp: &[u8],
    egress: &RevocationEgress,
    timeout: Duration,
) -> RevocationCheckOutcome {
    check_with(
        cache::caches(),
        leaf_der,
        sent_der,
        stapled_ocsp,
        egress,
        timeout,
    )
    .await
}

/// [`check_certificate_revocation`] with the answers and CRLs kept in `caches`.
pub(crate) async fn check_with(
    caches: &Arc<RevocationCaches>,
    leaf_der: &[u8],
    sent_der: &[Vec<u8>],
    stapled_ocsp: &[u8],
    egress: &RevocationEgress,
    timeout: Duration,
) -> RevocationCheckOutcome {
    let deadline = Instant::now() + timeout;
    caches.observe_gauges();

    let certificate = match CertificateInfo::parse(leaf_der) {
        Ok(certificate) => Arc::new(certificate),
        Err(error) => {
            return RevocationCheckOutcome::unknown(format!(
                "The certificate could not be read: {error}"
            ))
        }
    };
    let trusted = roots_with(egress.trusted_cas.certificates()).issuers_of(leaf_der);
    let Some(issuer) = Issuer::of(&certificate, leaf_der, sent_der, &trusted) else {
        return RevocationCheckOutcome::unknown(
            "The certificate that issued this one was not available, so its issuer could not be \
             asked.",
        );
    };
    // The issuer's key is what every answer is checked against, so make sure this really is
    // the certificate that signed the server's.
    if !certificate.is_signed_by(&issuer.key) {
        return RevocationCheckOutcome::unknown(
            "The certificate the server sent as its issuer did not sign it, so the issuer could \
             not be asked.",
        );
    }
    let issuer = Arc::new(issuer);
    let mut problems: Vec<String> = Vec::new();
    let no_time_left = || {
        format!(
            "did not answer within the {} seconds the check waits",
            seconds(timeout)
        )
    };

    if !stapled_ocsp.is_empty() {
        let answer = ocsp::verify_response(stapled_ocsp, &certificate, &issuer, caches.now_utc());
        match RevocationCheckOutcome::of(answer, "Stapled OCSP") {
            Ok(outcome) => return outcome,
            Err(problem) => {
                problems.push(format!("The OCSP response the server sent {problem}."));
            }
        }
    }

    for url in certificate.ocsp_urls.iter().take(MAX_SOURCES_PER_KIND) {
        let answer = caches
            .ocsp_answer(
                format!(
                    "{url} {} {}",
                    certificate::sha256_hex(&[&issuer.key.bits]),
                    certificate.serial_number_hex()
                ),
                || ask_ocsp_responder(caches, egress, url, &certificate, &issuer),
                deadline.saturating_duration_since(Instant::now()),
            )
            .await
            .unwrap_or_else(|| RevocationAnswer::NoAnswer(no_time_left()));
        match RevocationCheckOutcome::of(answer, "OCSP") {
            Ok(outcome) => return outcome,
            Err(problem) => problems.push(format!("The OCSP responder at {url} {problem}.")),
        }
    }

    for url in certificate.crl_urls.iter().take(MAX_SOURCES_PER_KIND) {
        let crl = caches
            .crl(
                format!("{url} {}", issuer.fingerprint),
                |kept| download_crl(egress, url, kept, &certificate, &issuer),
                deadline.saturating_duration_since(Instant::now()),
            )
            .await
            .unwrap_or_else(|| KeptCrl::Unusable(no_time_left()));
        let answer = match crl {
            KeptCrl::Verified { crl, .. } => crl.lookup(&certificate, caches.now_utc()),
            KeptCrl::Unusable(problem) => RevocationAnswer::NoAnswer(problem),
        };
        match RevocationCheckOutcome::of(answer, "CRL") {
            Ok(outcome) => return outcome,
            Err(problem) => problems.push(format!("The CRL at {url} {problem}.")),
        }
    }

    if problems.is_empty() {
        return RevocationCheckOutcome::unknown(
            "The certificate names no OCSP responder and no certificate revocation list, so \
             there is nowhere to ask.",
        );
    }
    RevocationCheckOutcome::unknown(problems.join(" "))
}

/// Asks the OCSP responder at `url`, and checks that the answer is the issuer's.
fn ask_ocsp_responder(
    caches: &Arc<RevocationCaches>,
    egress: &RevocationEgress,
    url: &str,
    certificate: &Arc<CertificateInfo>,
    issuer: &Arc<Issuer>,
) -> impl Future<Output = RevocationAnswer> + Send + 'static {
    let (caches, egress, url) = (Arc::clone(caches), egress.clone(), url.to_string());
    let (certificate, issuer) = (Arc::clone(certificate), Arc::clone(issuer));
    async move {
        let request = ocsp::build_request(&certificate, &issuer);
        let answer = match egress.ask_ocsp_responder(&url, request).await {
            Ok(response) => {
                ocsp::verify_response(&response, &certificate, &issuer, caches.now_utc())
            }
            Err(problem) => RevocationAnswer::NoAnswer(problem),
        };
        if let RevocationAnswer::NoAnswer(problem) = &answer {
            tracing::debug!("Certificate revocation: the OCSP responder at {url} {problem}");
        }
        answer
    }
}

/// Downloads the CRL at `url`, unless the copy `kept` names is still current, and checks that
/// it is the issuer's.
fn download_crl(
    egress: &RevocationEgress,
    url: &str,
    kept: Option<cache::Validators>,
    certificate: &Arc<CertificateInfo>,
    issuer: &Arc<Issuer>,
) -> impl Future<Output = CrlDownload> + Send + 'static {
    let (egress, url) = (egress.clone(), url.to_string());
    let (certificate, issuer) = (Arc::clone(certificate), Arc::clone(issuer));
    async move {
        let download = match egress.download_crl(&url, kept.as_ref()).await {
            Ok(CrlAnswer::NotModified) => CrlDownload::NotModified,
            Ok(CrlAnswer::Body(body, validators)) => {
                // A CRL can be megabytes: reading and checking it does not hold up the probe.
                let read = faults::blocking(move || {
                    crl::verify(&crl::to_der(&body), &certificate, &issuer)
                })
                .await
                .unwrap_or_else(|error| Err(format!("could not be read ({error})")));
                match read {
                    Ok(crl) => CrlDownload::Verified(crl, validators),
                    Err(problem) => CrlDownload::Failed(problem),
                }
            }
            Err(problem) => CrlDownload::Failed(problem),
        };
        if let CrlDownload::Failed(problem) = &download {
            tracing::debug!("Certificate revocation: the CRL at {url} {problem}");
        }
        download
    }
}
