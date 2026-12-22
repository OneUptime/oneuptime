//! What a person does to a custom domain's free certificate: Check now, Order SSL and Reissue
//! SSL, the same for a status page's, a dashboard's and a form's domains (Node's
//! `CustomDomainOrders.orderOnceCnameIsVerified`, `CertificateOrder.orderOnDemand` and
//! `CertificateReissueOrder`).
//!
//! Each order goes through the path the sweeps' do ([`super::orders`]): under the name's lock,
//! within the installation's Let's Encrypt allowance, its failure kept with its cause. Besides,
//! an order somebody asks for is placed at most once per domain per 15 minutes, five per project
//! in that time, and a reissue once per domain per day.
//!
//! Nothing here marks a domain as served: the provisioning sweep does, once the domain answers
//! over HTTPS with its certificate (the ingress picks a new one up within 15 minutes).

use super::domains::{table_name, CustomDomainCertificates, DomainRow, FirstOrderOptions};
use super::orders::{
    find_certificates_by_domain, CertificateOrderOutcome, OnDemandClaim, OrderFailure,
    DEFAULT_FAILURE_ERROR, WINDOW_IN_MINUTES,
};
use crate::custom_domains::{
    normalize_dns_name, CustomDomainCertificateStatus, CustomDomainVerificationResult,
};
use crate::state::CustomDomainKind;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How long Check now waits for the order before it answers: one usually takes a few seconds,
/// and one that takes longer carries on after the answer (`ORDER_WAIT_IN_MS`).
pub const ORDER_WAIT: Duration = Duration::from_secs(25);
/// A domain's certificate is reissued at most once in this time
/// (`CertificateReissueUtil.COOLDOWN_IN_HOURS`).
pub const REISSUE_COOLDOWN_IN_HOURS: i64 = 24;

/// Keeps a number beside its unit.
const NO_BREAK_SPACE: char = '\u{a0}';

/// Why what somebody asked for was not done.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OnDemandRefusal {
    /// Too soon after the last one, or nothing was ordered now: try again later.
    #[error("{0}")]
    TooManyRequests(String),
    /// Not for this domain, as it is.
    #[error("{0}")]
    BadData(String),
    /// The order failed.
    #[error("{0}")]
    Failed(String),
}

impl OnDemandRefusal {
    fn of(domain: &str, failure: &OrderFailure) -> Self {
        match failure {
            OrderFailure::NotEligible(message) => Self::BadData(message.clone()),
            OrderFailure::Failed(_) => Self::Failed(failure.said()),
            OrderFailure::Unavailable(detail) => {
                tracing::error!(full_domain = %domain, "Cannot order cert for domain: {domain}: {detail}");
                Self::Failed(failure.said())
            }
        }
    }
}

/// Runs `work` to its end whoever asked for it: a browser that goes away never stops an order
/// half way, with its name locked and its challenge left behind.
async fn to_its_end<T, F>(work: F) -> Result<T, OnDemandRefusal>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    tokio::spawn(work).await.map_err(|err| {
        tracing::error!("A certificate order stopped before it ended: {err}");
        OnDemandRefusal::Failed(DEFAULT_FAILURE_ERROR.to_string())
    })
}

fn result(
    certificate_status: CustomDomainCertificateStatus,
    certificate_error: Option<String>,
) -> CustomDomainVerificationResult {
    CustomDomainVerificationResult {
        certificate_status,
        certificate_error,
    }
}

/// Called once a domain's CNAME record is found (Check now): orders its free certificate now
/// rather than at the next run of the order sweep, and says what happens to its certificate next
/// (`CustomDomainOrders.orderOnceCnameIsVerified`).
///
/// Issued only for a certificate that is there and has not expired: a missing one is ordered now,
/// and so is an expired one. It waits for the order for at most `wait`, and an order that takes
/// longer carries on. One that fails is reported, and the sweeps order the certificate again;
/// nothing here fails, since the record being found is what Check now asked about.
pub async fn order_once_cname_is_verified(
    certs: &Arc<CustomDomainCertificates>,
    kind: CustomDomainKind,
    domain: &DomainRow,
    wait: Duration,
) -> CustomDomainVerificationResult {
    use CustomDomainCertificateStatus as Status;
    if domain.is_custom_certificate {
        return result(Status::Uploaded, None);
    }
    let orders = certs.orders();
    let name = normalize_dns_name(&domain.full_domain);
    let certificates = match find_certificates_by_domain(orders.pool(), std::slice::from_ref(&name))
        .await
    {
        Ok(certificates) => certificates,
        Err(err) => {
            // Not known whether it has one: the sweeps look again.
            tracing::error!(full_domain = %name, "Cannot read the certificate of domain: {name}: {err}");
            return result(Status::Issuing, None);
        }
    };
    if certificates
        .get(&name)
        .is_some_and(|certificate| certificate.expires_at > Utc::now())
    {
        if !domain.is_ssl_ordered {
            // Verified again after a blip, with its certificate still good.
            if let Err(err) = certs
                .of(kind)
                .record_certificates_as_ordered(&[domain.id])
                .await
            {
                tracing::error!(full_domain = %name, "Could not record {name} as ordered: {err}");
            }
        }
        return result(Status::Issued, None);
    }
    match orders.claim_on_demand(&name).await {
        OnDemandClaim::Granted => {}
        OnDemandClaim::Taken {
            last_error: Some(error),
        } => return result(Status::Failed, Some(error)),
        OnDemandClaim::Taken { last_error: None } => return result(Status::Issuing, None),
    }

    let order = {
        let certs = Arc::clone(certs);
        let domain = domain.clone();
        async move {
            let placed = certs
                .of(kind)
                .order_cert_if_missing(
                    &domain,
                    FirstOrderOptions {
                        on_demand: true,
                        // The route found the record a moment ago.
                        cname_verified_just_now: true,
                        renew_if_expired: true,
                        deadline: None,
                    },
                )
                .await;
            match placed {
                Ok(CertificateOrderOutcome::AlreadyIssued) => result(Status::Issued, None),
                Ok(CertificateOrderOutcome::Ordered) => result(Status::Issuing, None),
                Ok(
                    CertificateOrderOutcome::NotOrderedNow | CertificateOrderOutcome::LimitReached,
                ) => {
                    // Nothing was ordered, so the click does not keep the window.
                    certs.orders().release_on_demand(&name).await;
                    result(Status::Issuing, None)
                }
                Err(failure) => {
                    tracing::error!(full_domain = %name, "Cannot order cert for domain: {name}: {failure}");
                    let error = failure.said();
                    certs.orders().record_on_demand_failure(&name, &error).await;
                    result(Status::Failed, Some(error))
                }
            }
        }
    };
    match tokio::time::timeout(wait, to_its_end(order)).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(_)) | Err(_) => result(Status::Issuing, None),
    }
}

/// An order somebody asked for through the API (`order-ssl`): at most one per domain per window,
/// shared with Check now, and never for a domain that has its certificate
/// (`CertificateOrder.orderOnDemand`).
///
/// # Errors
///
/// [`OnDemandRefusal::TooManyRequests`] within the window (with the last order's error, if it
/// failed), while the name is being ordered already, and once this window's orders are used up,
/// after giving the window back, as nothing was ordered; else why the order failed.
pub async fn order_on_demand(
    certs: &Arc<CustomDomainCertificates>,
    kind: CustomDomainKind,
    domain: &DomainRow,
) -> Result<CertificateOrderOutcome, OnDemandRefusal> {
    let certs = Arc::clone(certs);
    let domain = domain.clone();
    to_its_end(async move {
        let orders = certs.orders();
        let name = normalize_dns_name(&domain.full_domain);
        if let OnDemandClaim::Taken { last_error } = orders.claim_on_demand(&name).await {
            let when = format!("A certificate was ordered for this domain less than {WINDOW_IN_MINUTES} minutes ago");
            return Err(OnDemandRefusal::TooManyRequests(match last_error {
                Some(error) => {
                    format!("{when}, and the order failed: {error} Please try again later.")
                }
                None => format!("{when}. Please try again later."),
            }));
        }
        let options = FirstOrderOptions {
            on_demand: true,
            ..FirstOrderOptions::default()
        };
        let outcome = match certs.of(kind).order_cert_if_missing(&domain, options).await {
            Ok(outcome) => outcome,
            Err(failure) => {
                let refusal = OnDemandRefusal::of(&name, &failure);
                orders
                    .record_on_demand_failure(&name, &failure.said())
                    .await;
                return Err(refusal);
            }
        };
        let nothing_ordered = match outcome {
            CertificateOrderOutcome::Ordered | CertificateOrderOutcome::AlreadyIssued => {
                return Ok(outcome)
            }
            CertificateOrderOutcome::NotOrderedNow => {
                "A certificate for this domain is being ordered right now. Please try again in a few minutes."
            }
            CertificateOrderOutcome::LimitReached => {
                "This installation has used up its new certificates from Let's Encrypt for the moment. Nothing was ordered: the certificate is ordered automatically shortly, or you can try again in 15 minutes."
            }
        };
        orders.release_on_demand(&name).await;
        Err(OnDemandRefusal::TooManyRequests(nothing_ordered.to_string()))
    })
    .await?
}

/// Reissues a domain's certificate because its owner asked for it, rather than because it is
/// close to expiring (Reissue SSL; `reissueCert`, `CertificateReissueOrder.reissue`).
///
/// Under the name's lock, so it never runs beside another order of the name; once a day per
/// domain, the day claimed by the write itself, so two clicks that arrive together spend one
/// order. The day is not given back when the order fails (a rejected order still costs the
/// shared account a validation), only when nothing was ordered.
///
/// # Errors
///
/// Why not, for the person who asked.
pub async fn reissue(
    certs: &Arc<CustomDomainCertificates>,
    kind: CustomDomainKind,
    domain_id: Uuid,
) -> Result<(), OnDemandRefusal> {
    let certs = Arc::clone(certs);
    to_its_end(async move { reissue_now(&certs, kind, domain_id, Utc::now()).await }).await?
}

async fn reissue_now(
    certs: &CustomDomainCertificates,
    kind: CustomDomainKind,
    domain_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), OnDemandRefusal> {
    let refuse = |why: &str| Err(OnDemandRefusal::BadData(why.to_string()));
    let domains = certs.of(kind);
    let found = domains
        .find(domain_id)
        .await
        .map_err(|err| OnDemandRefusal::of("", &OrderFailure::Unavailable(err)))?;
    let Some(domain) = found else {
        return refuse("Domain not found.");
    };
    if domain.full_domain.is_empty() {
        return refuse("Unable to reissue certificate because domain is null");
    }
    // Nothing to reissue: the certificate is the one its owner uploaded.
    if domain.is_custom_certificate {
        return refuse("This domain uses a certificate you uploaded yourself, so there is no Let's Encrypt certificate to reissue. Please edit this domain and upload a new certificate instead.");
    }
    if !domain.is_cname_verified {
        return refuse("CNAME is not verified. Please verify CNAME first before you reissue the SSL certificate.");
    }
    if !domain.is_ssl_ordered {
        return refuse("No SSL certificate has been ordered for this domain yet. One is ordered automatically once its CNAME record is verified.");
    }
    let orders = certs.orders();
    let Some(lock) = orders.try_lock(&domain.full_domain).await else {
        return Err(OnDemandRefusal::TooManyRequests(
            "A certificate for this domain is being ordered right now. Please try again in a few minutes.".to_string(),
        ));
    };
    let reissued = reissue_with_lock_held(certs, kind, &domain, &lock, now).await;
    orders.release(lock).await;
    reissued
}

async fn reissue_with_lock_held(
    certs: &CustomDomainCertificates,
    kind: CustomDomainKind,
    domain: &DomainRow,
    lock: &super::orders::OrderLock,
    now: DateTime<Utc>,
) -> Result<(), OnDemandRefusal> {
    let unavailable = |err: sqlx::Error| {
        OnDemandRefusal::of(
            &domain.full_domain,
            &OrderFailure::Unavailable(err.to_string()),
        )
    };
    if !claim_reissue(certs, kind, domain.id, now)
        .await
        .map_err(unavailable)?
    {
        return Err(match domain.certificate_reissue_requested_at {
            Some(last) => OnDemandRefusal::TooManyRequests(cooldown_message(last, now)),
            // Its day was free a moment ago and is not now: another request took it, or the
            // domain was deleted. Either way nothing is to be ordered.
            None => OnDemandRefusal::BadData("Could not start a certificate reissue for this domain. Please refresh the page and try again.".to_string()),
        });
    }
    tracing::debug!(full_domain = %domain.full_domain, "Reissuing SSL certificate for domain: {}", domain.full_domain);
    let outcome = certs
        .of(kind)
        .order_cert_again(domain, lock)
        .await
        .map_err(|failure| OnDemandRefusal::of(&domain.full_domain, &failure))?;
    if outcome == CertificateOrderOutcome::Ordered {
        return Ok(());
    }
    // Nothing was ordered, so the customer's reissue was not spent.
    if let Err(err) = give_reissue_back(certs, kind, domain, now).await {
        tracing::error!(full_domain = %domain.full_domain, "Could not give the reissue of {} back: {err}", domain.full_domain);
    }
    Err(OnDemandRefusal::TooManyRequests(
        "This installation has used up its new certificates from Let's Encrypt for the moment. Nothing was ordered, and this does not count as your reissue. Please try again in 15 minutes.".to_string(),
    ))
}

/// Takes the domain's reissue of the day: true when nobody had in the last
/// [`REISSUE_COOLDOWN_IN_HOURS`]. The condition is the write's own, so only one of two requests
/// that arrive together gets it.
async fn claim_reissue(
    certs: &CustomDomainCertificates,
    kind: CustomDomainKind,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let sql = format!(
        r#"UPDATE "{}"
           SET "certificateReissueRequestedAt" = $2, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL
             AND ("certificateReissueRequestedAt" IS NULL OR "certificateReissueRequestedAt" <= $3)"#,
        table_name(kind)
    );
    let claimed = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(now)
        .bind(now - ChronoDuration::hours(REISSUE_COOLDOWN_IN_HOURS))
        .execute(certs.orders().pool())
        .await?;
    Ok(claimed.rows_affected() > 0)
}

/// Puts back what [`claim_reissue`] replaced.
async fn give_reissue_back(
    certs: &CustomDomainCertificates,
    kind: CustomDomainKind,
    domain: &DomainRow,
    claimed_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"UPDATE "{}"
           SET "certificateReissueRequestedAt" = $3, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "certificateReissueRequestedAt" = $2"#,
        table_name(kind)
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(domain.id)
        .bind(claimed_at)
        .bind(domain.certificate_reissue_requested_at)
        .execute(certs.orders().pool())
        .await?;
    Ok(())
}

/// How much longer a reissue waits, in words (`CertificateReissueUtil.getTimeRemainingText`).
fn time_remaining(last: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (last + ChronoDuration::hours(REISSUE_COOLDOWN_IN_HOURS) - now)
        .num_minutes()
        .max(0);
    if minutes < 1 {
        return "less than a minute".to_string();
    }
    let counted = |count: i64, one: &str, more: &str| {
        (count > 0).then(|| {
            format!(
                "{count}{NO_BREAK_SPACE}{}",
                if count == 1 { one } else { more }
            )
        })
    };
    [
        counted(minutes / 60, "hour", "hours"),
        counted(minutes % 60, "minute", "minutes"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
}

/// What a reissue asked for too soon answers (`CertificateReissueUtil.getCooldownMessage`), the
/// sentence the Custom Domains page shows too.
fn cooldown_message(last: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let day = format!("{REISSUE_COOLDOWN_IN_HOURS}{NO_BREAK_SPACE}hours");
    format!(
        "A certificate reissue was already requested for this domain in the last {day}. Certificates are issued by Let's Encrypt, which rate limits how often the same domain can be issued, so a reissue can only be requested once every {day}. Please try again in {}.",
        time_remaining(last, now)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_of_a_reissue_reads_as_node_words_it() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let ago = |hours: i64, minutes: i64| {
            now - ChronoDuration::hours(hours) - ChronoDuration::minutes(minutes)
        };
        for (last, left) in [
            (ago(21, 30), "2\u{a0}hours 30\u{a0}minutes"),
            (ago(23, 0), "1\u{a0}hour"),
            (ago(23, 59), "1\u{a0}minute"),
            (ago(23, 40), "20\u{a0}minutes"),
            (ago(0, 0), "24\u{a0}hours"),
            (ago(120, 0), "less than a minute"),
        ] {
            assert_eq!(time_remaining(last, now), left);
        }
        assert_eq!(
            cooldown_message(ago(23, 0), now),
            "A certificate reissue was already requested for this domain in the last 24\u{a0}hours. Certificates are issued by Let's Encrypt, which rate limits how often the same domain can be issued, so a reissue can only be requested once every 24\u{a0}hours. Please try again in 1\u{a0}hour."
        );
    }
}
