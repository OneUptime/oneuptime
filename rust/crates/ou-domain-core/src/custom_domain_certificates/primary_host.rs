//! The installation's own host's certificate, ordered and renewed like every other one
//! (`CoreSSL:EnsurePrimaryHostCertificate`, Node's `CoreSsl/ProvisionPrimaryDomain.ts`): under the
//! name's lock and within the installation's Let's Encrypt allowance, with a renewal's priority,
//! its failure kept with its cause, where OneUptime Health and the served certificate's email
//! read it.
//!
//! The job runs every hour, and does nothing but read the host's certificate while it has more
//! than 30 days left (a third of its life, for one that lives less). An order that is not placed
//! now is placed by the next run.

use super::orders::{
    find_certificates_by_domain, lead_time_in_ms, CertificateOrderOutcome, CertificateOrderReason,
    CertificateOrders, OrderCert,
};
use chrono::{DateTime, Utc};
use ou_admin::ingress_certificates::is_valid_domain;
use ou_admin::tls_certificates::TlsCertificateSettings;
use ou_workers::execution::JobDeadline;

/// The job that keeps the host's certificate.
pub const ENSURE_PRIMARY_HOST_CERTIFICATE: &str = "CoreSSL:EnsurePrimaryHostCertificate";

/// How long before it expires the host's certificate is renewed, when it lives 90 days.
pub const PRIMARY_HOST_LEAD_TIME_IN_DAYS: i64 = 30;

/// What a run did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimaryHostRun {
    /// Whether a certificate was ordered.
    pub ordered: bool,
    /// What it did, in words.
    pub summary: String,
}

impl PrimaryHostRun {
    fn nothing(summary: String) -> Self {
        Self {
            ordered: false,
            summary,
        }
    }
}

/// Orders or renews the host's certificate, when `PROVISION_SSL` says OneUptime orders it and it
/// is missing or comes due.
///
/// # Errors
///
/// Why the order failed, the certificate authority's reason and its next step. It is logged on
/// the line `npm run doctor` and a search for CoreSSL show.
pub async fn ensure_primary_host_certificate(
    orders: &CertificateOrders,
    settings: &TlsCertificateSettings,
    deadline: Option<&JobDeadline>,
    now: DateTime<Utc>,
) -> Result<PrimaryHostRun, String> {
    const JOB: &str = ENSURE_PRIMARY_HOST_CERTIFICATE;
    if !settings.is_provisioning_ssl {
        return Ok(PrimaryHostRun::nothing(format!(
            "{JOB}: provisioning disabled. Skipping execution."
        )));
    }
    // Your own certificate for HOST (#12971): the ingress serves it, so none is ordered, even
    // beside PROVISION_SSL=true, which npm start and the Helm chart refuse.
    if settings.serves_own_host_certificate {
        return Ok(PrimaryHostRun::nothing(format!(
            "{JOB}: HOST is served with your own certificate (SSL_CERTIFICATE_FILE). Not ordering one from Let's Encrypt."
        )));
    }
    let host = settings.host_domain();
    if host.is_empty() {
        let skipped =
            format!("{JOB}: HOST environment variable is empty. Unable to provision SSL.");
        tracing::warn!("{skipped}");
        return Ok(PrimaryHostRun::nothing(skipped));
    }
    if !is_valid_domain(&host) {
        let skipped =
            format!("{JOB}: HOST \"{host}\" is not a valid domain. Skipping SSL provisioning.");
        tracing::warn!("{skipped}");
        return Ok(PrimaryHostRun::nothing(skipped));
    }
    let failed = |why: String| {
        tracing::error!("{JOB}: failed to provision SSL for {host}: {why}");
        why
    };
    let certificates = find_certificates_by_domain(orders.pool(), std::slice::from_ref(&host))
        .await
        .map_err(|err| failed(err.to_string()))?;
    if let Some(certificate) = certificates.get(&host) {
        let days = PRIMARY_HOST_LEAD_TIME_IN_DAYS * 24 * 60 * 60 * 1000;
        let lead = lead_time_in_ms(days as f64, certificate.issued_at, certificate.expires_at);
        let left = (certificate.expires_at - now).num_milliseconds();
        if left as f64 > lead {
            return Ok(PrimaryHostRun::nothing(format!(
                "{JOB}: existing certificate for {host} is valid until {}.",
                certificate
                    .expires_at
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            )));
        }
    }
    let outcome = orders
        .order_cert(OrderCert {
            domain: &host,
            reason: CertificateOrderReason::PrimaryHost,
            // The installation's own host: there is no CNAME record to check.
            validate_cname: None,
            lock: None,
            share: None,
            deadline,
        })
        .await
        .map_err(|failure| failed(failure.to_string()))?;
    match outcome {
        CertificateOrderOutcome::Ordered | CertificateOrderOutcome::AlreadyIssued => {
            let summary = format!("{JOB}: certificate successfully issued or renewed for {host}.");
            tracing::info!("{summary}");
            Ok(PrimaryHostRun {
                ordered: true,
                summary,
            })
        }
        CertificateOrderOutcome::NotOrderedNow => Ok(PrimaryHostRun::nothing(format!(
            "{JOB}: another worker is ordering the certificate for {host} right now."
        ))),
        CertificateOrderOutcome::LimitReached => {
            let skipped = format!("{JOB}: not ordering the certificate for {host} now: this installation's Let's Encrypt orders for the next few minutes are used up. The next run orders it.");
            tracing::warn!("{skipped}");
            Ok(PrimaryHostRun::nothing(skipped))
        }
    }
}
