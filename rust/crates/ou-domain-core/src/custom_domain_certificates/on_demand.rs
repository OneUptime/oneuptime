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
    ou_runtime::requests::spawn(work).await.map_err(|err| {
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
    if claimed.rows_affected() == 0 {
        return Ok(false);
    }
    tell_reissue_time_changed(certs, kind, id).await;
    Ok(true)
}

/// Tells the workflows that wait for a change of the domain that its reissue was taken, or
/// given back.
async fn tell_reissue_time_changed(
    certs: &CustomDomainCertificates,
    kind: CustomDomainKind,
    id: Uuid,
) {
    let columns = ["certificateReissueRequestedAt"];
    (certs.service())
        .announce_update(table_name(kind), &[id], &columns)
        .await;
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
    let given_back = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(domain.id)
        .bind(claimed_at)
        .bind(domain.certificate_reissue_requested_at)
        .execute(certs.orders().pool())
        .await?;
    if given_back.rows_affected() > 0 {
        tell_reissue_time_changed(certs, kind, domain.id).await;
    }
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
    use crate::custom_domain_certificates::orders::{
        CertificateAuthority, CertificateOrderError, CertificateOrderFailureCause,
    };
    use crate::custom_domain_certificates::reach::{DnsLookup, DomainReach};
    use async_trait::async_trait;
    use ou_cache::redis_semaphore::Semaphore;
    use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use parking_lot::Mutex;
    use sqlx::PgPool;

    #[derive(Debug)]
    struct FakeCa {
        pool: PgPool,
        fail: Mutex<bool>,
    }

    #[async_trait]
    impl super::super::orders::CertificateAuthority for FakeCa {
        fn is_lets_encrypt(&self) -> bool {
            true
        }
        async fn order_and_store(&self, domain: &str) -> Result<(), CertificateOrderError> {
            if *self.fail.lock() {
                return Err(CertificateOrderError {
                    message: "CAA denied".to_string(),
                    cause: CertificateOrderFailureCause::Caa,
                });
            }
            let now = Utc::now();
            let _ = sqlx::query(
                r#"INSERT INTO "AcmeCertificate" ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt", "version")
                   VALUES ($1, $2, 'cert', 'key', $3, $4, 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(domain)
            .bind(now)
            .bind(now + ChronoDuration::days(90))
            .execute(&self.pool)
            .await;
            Ok(())
        }
    }

    #[derive(Debug)]
    struct FakeReach;

    #[async_trait]
    impl super::super::reach::DomainReach for FakeReach {
        async fn get(&self, _url: &str, _target_label: &str) -> Result<u16, String> {
            Ok(200)
        }
    }

    #[derive(Debug)]
    struct FakeDns;

    #[async_trait]
    impl DnsLookup for FakeDns {
        async fn resolve_cname(&self, _name: &str) -> crate::custom_domains::DnsLookupAnswer {
            crate::custom_domains::DnsLookupAnswer {
                values: vec!["sp.acme.test.".to_string()],
                failure: None,
                error_code: None,
            }
        }
        async fn resolve_addresses(&self, _name: &str) -> crate::custom_domains::DnsLookupAnswer {
            crate::custom_domains::DnsLookupAnswer {
                values: Vec::new(),
                failure: None,
                error_code: None,
            }
        }
    }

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

    #[tokio::test]
    async fn on_demand_order_and_reissue_cover_all_guards_windows_and_outcomes_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let apex_id = Uuid::new_v4();
        let sp_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'ODCo', $2, 1)"#,
        )
        .bind(pid)
        .bind(format!("od-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "domainVerificationText", "slug", "isVerified", "version")
               VALUES ($1, $2, 'od.test', $3, $4, TRUE, 1)"#,
        )
        .bind(apex_id)
        .bind(pid)
        .bind(format!("v-{sfx}"))
        .bind(format!("dom-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, 'OD SP', $3, 1)"#,
        )
        .bind(sp_id)
        .bind(pid)
        .bind(format!("odsp-{sfx}"))
        .execute(&pool)
        .await?;

        let cache = Arc::new(LocalCacheBackend::new(1000));
        let ca = Arc::new(FakeCa {
            pool: pool.clone(),
            fail: Mutex::new(false),
        });
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let orders = super::super::orders::CertificateOrders::new(
            pool.clone(),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            Semaphore::in_process(),
            Arc::clone(&ca) as Arc<dyn CertificateAuthority>,
        );
        let certs = Arc::new(CustomDomainCertificates::new(
            orders,
            service,
            Arc::new(FakeReach) as Arc<dyn DomainReach>,
            Arc::new(FakeDns) as Arc<dyn DnsLookup>,
            super::super::domains::CnameTargets {
                status_page: "sp.acme.test".to_string(),
                dashboard: String::new(),
                form: String::new(),
            },
        ));

        let d_custom = Uuid::new_v4();
        let d_unver = Uuid::new_v4();
        let d_unord = Uuid::new_v4();
        let d_live = Uuid::new_v4();
        let d_fail = Uuid::new_v4();
        for (id, sub, full, ver, custom, ordered) in [
            (d_custom, "c1", "c1.od.test", true, true, false),
            (d_unver, "u1", "u1.od.test", false, false, false),
            (d_unord, "n1", "n1.od.test", true, false, false),
            (d_live, "l1", "l1.od.test", true, false, true),
            (d_fail, "f1", "f1.od.test", true, false, false),
        ] {
            sqlx::query(
                r#"INSERT INTO "StatusPageDomain"
                   ("_id", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain",
                    "cnameVerificationToken", "isCnameVerified", "isCustomCertificate",
                    "isSslOrdered", "isSslProvisioned", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, 'tok', $7, $8, $9, FALSE, 1)"#,
            )
            .bind(id)
            .bind(pid)
            .bind(apex_id)
            .bind(sp_id)
            .bind(sub)
            .bind(full)
            .bind(ver)
            .bind(custom)
            .bind(ordered)
            .execute(&pool)
            .await?;
        }

        let sp = certs.of(CustomDomainKind::StatusPage);
        let row_custom = sp.find(d_custom).await?.ok_or("custom")?;
        let row_unord = sp.find(d_unord).await?.ok_or("unord")?;
        let row_fail = sp.find(d_fail).await?.ok_or("fail")?;

        // 1. order_once_cname_is_verified: custom cert -> Uploaded
        let r_up = order_once_cname_is_verified(
            &certs,
            CustomDomainKind::StatusPage,
            &row_custom,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(
            r_up.certificate_status,
            CustomDomainCertificateStatus::Uploaded
        );

        // 2. order_once_cname_is_verified: fresh domain orders cert -> Issuing; second click -> Taken -> Issuing
        let r_ord = order_once_cname_is_verified(
            &certs,
            CustomDomainKind::StatusPage,
            &row_unord,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(
            r_ord.certificate_status,
            CustomDomainCertificateStatus::Issuing
        );

        // 3. Now cert exists in AcmeCertificate, and row_unord still has is_ssl_ordered=false -> records ordered & returns Issued!
        let r_iss = order_once_cname_is_verified(
            &certs,
            CustomDomainKind::StatusPage,
            &row_unord,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(
            r_iss.certificate_status,
            CustomDomainCertificateStatus::Issued
        );

        // 4. Failing CA -> records failure -> Failed; repeat -> Taken { last_error: Some } -> Failed!
        *ca.fail.lock() = true;
        let r_f1 = order_once_cname_is_verified(
            &certs,
            CustomDomainKind::StatusPage,
            &row_fail,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(
            r_f1.certificate_status,
            CustomDomainCertificateStatus::Failed
        );
        let r_f2 = order_once_cname_is_verified(
            &certs,
            CustomDomainKind::StatusPage,
            &row_fail,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(
            r_f2.certificate_status,
            CustomDomainCertificateStatus::Failed
        );
        // order_on_demand within window with last_error -> TooManyRequests
        assert!(matches!(
            order_on_demand(&certs, CustomDomainKind::StatusPage, &row_fail).await,
            Err(OnDemandRefusal::TooManyRequests(_))
        ));

        // 5. order_on_demand fresh domain succeeds, repeat within window -> TooManyRequests
        *ca.fail.lock() = false;
        let row_live = sp.find(d_live).await?.ok_or("live")?;
        let od_ok = order_on_demand(&certs, CustomDomainKind::StatusPage, &row_live).await?;
        assert_eq!(od_ok, CertificateOrderOutcome::Ordered);
        assert!(matches!(
            order_on_demand(&certs, CustomDomainKind::StatusPage, &row_live).await,
            Err(OnDemandRefusal::TooManyRequests(_))
        ));

        // 6. reissue guards: NotFound, custom cert, unverified CNAME, not ordered, lock contention, ok, cooldown!
        assert!(matches!(
            reissue(&certs, CustomDomainKind::StatusPage, Uuid::new_v4()).await,
            Err(OnDemandRefusal::BadData(_))
        ));
        assert!(matches!(
            reissue(&certs, CustomDomainKind::StatusPage, d_custom).await,
            Err(OnDemandRefusal::BadData(_))
        ));
        assert!(matches!(
            reissue(&certs, CustomDomainKind::StatusPage, d_unver).await,
            Err(OnDemandRefusal::BadData(_))
        ));
        assert!(matches!(
            reissue(&certs, CustomDomainKind::StatusPage, d_fail).await,
            Err(OnDemandRefusal::BadData(_))
        ));
        if let Some(held) = certs.orders().try_lock("l1.od.test").await {
            assert!(matches!(
                reissue(&certs, CustomDomainKind::StatusPage, d_live).await,
                Err(OnDemandRefusal::TooManyRequests(_))
            ));
            certs.orders().release(held).await;
        }
        reissue(&certs, CustomDomainKind::StatusPage, d_live).await?;
        // Immediate second reissue -> cooldown TooManyRequests
        assert!(matches!(
            reissue(&certs, CustomDomainKind::StatusPage, d_live).await,
            Err(OnDemandRefusal::TooManyRequests(_))
        ));

        // OnDemandRefusal::of Unavailable logs and returns Failed
        let unavail = OnDemandRefusal::of(
            "x.od.test",
            &OrderFailure::Unavailable("db down".to_string()),
        );
        assert!(matches!(unavail, OnDemandRefusal::Failed(_)));
        Ok(())
    }
}
