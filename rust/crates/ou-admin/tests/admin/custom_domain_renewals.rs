//! The custom domains this server keeps from renewing (#13225), read from the database's
//! certificates and the failed orders in the cache: what OneUptime Health says of them, when it
//! begins to and when it stops, and which certificate shows that port 80 lets others through.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_admin::certificate_order_failures::CertificateOrderFailureCause as Cause;
use ou_admin::custom_domain_renewals::FailureSide::{self, DomainOwner, Server};
use ou_admin::custom_domain_renewals::{
    read_failing_renewals, CUSTOM_DOMAIN_CERTIFICATES_NOT_RENEWED,
};
use ou_admin::health_catalogue::HealthFinding;
use ou_admin::health_findings::PgInstallationHealthFindings;
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::tls_certificates::{iso_time, TlsCertificateSettings, ORDER_FAILURE_KEY_PREFIX};
use ou_cache::{CacheBackend, LocalCacheBackend};
use serde_json::json;
use sqlx::PgPool;

use crate::support::TestResult;
use crate::tls_certificates::acme_certificate;

const HOST: &str = "oneuptime.example.com";

/// An install whose certificates and failed orders a test sets up.
struct Install {
    pool: PgPool,
    cache: Arc<LocalCacheBackend>,
    now: DateTime<Utc>,
    settings: TlsCertificateSettings,
}

impl Install {
    fn new(pool: PgPool) -> Self {
        Self {
            pool,
            cache: Arc::new(LocalCacheBackend::new(100)),
            now: Utc::now().trunc_subsecs(3),
            settings: TlsCertificateSettings {
                host: HOST.to_string(),
                is_provisioning_ssl: true,
                ..TlsCertificateSettings::default()
            },
        }
    }

    /// `domain`'s certificate, issued `issued` days ago and good for `left` more.
    async fn certificate(&self, domain: &str, issued: i64, left: i64) -> Result<(), sqlx::Error> {
        let days = Duration::days;
        acme_certificate(
            &self.pool,
            domain,
            self.now - days(issued),
            self.now + days(left),
        )
        .await
    }

    /// `domain`'s orders have failed for `cause` for `days` days, the last just now.
    async fn fails(&self, domain: &str, cause: Cause, days: i64) -> TestResult {
        let record = json!({
            "error": format!("The order of {domain} failed."),
            "cause": cause.as_str(),
            "failedAt": self.now.to_rfc3339(),
            "firstFailedAt": (self.now - Duration::days(days)).to_rfc3339(),
            "failures": 9,
        });
        self.cache
            .set(
                &format!("{ORDER_FAILURE_KEY_PREFIX}{domain}"),
                record.to_string(),
                StdDuration::from_secs(600),
            )
            .await?;
        Ok(())
    }

    /// Whose move each failing renewal is, by domain.
    async fn sides(&self) -> Result<Vec<(String, Option<FailureSide>)>, sqlx::Error> {
        let cache = Some(self.cache.as_ref() as &dyn CacheBackend);
        let failing = read_failing_renewals(&self.pool, cache, &self.settings, self.now).await?;
        let mut sides: Vec<_> = failing.into_iter().map(|it| (it.domain, it.side)).collect();
        sides.sort_by(|one, other| one.0.cmp(&other.0));
        Ok(sides)
    }

    /// What OneUptime Health says of the custom domains' certificates.
    async fn finding(&self) -> Option<HealthFinding> {
        PgInstallationHealthFindings::new(self.pool.clone())
            .with_cache(Arc::clone(&self.cache) as Arc<dyn CacheBackend>)
            .with_tls_certificates(self.settings.clone())
            .evaluate_detailed()
            .await
            .findings
            .into_iter()
            .find(|finding| finding.id == CUSTOM_DOMAIN_CERTIFICATES_NOT_RENEWED)
    }
}

#[tokio::test]
async fn oneuptime_health_says_so_from_a_day_of_failures_until_a_domain_renews() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let install = Install::new(pool);
    install.certificate("healthy.example.com", 20, 70).await?;
    install.certificate("shop.example.com", 75, 15).await?;
    install.certificate("status.example.org", 80, 10).await?;
    assert_eq!(install.finding().await, None);

    // Port 80 was closed today: too soon to say.
    install
        .fails("shop.example.com", Cause::Connection, 0)
        .await?;
    install
        .fails("status.example.org", Cause::IncorrectResponse, 0)
        .await?;
    assert_eq!(install.finding().await, None);

    // It has been for two days.
    install
        .fails("shop.example.com", Cause::Connection, 2)
        .await?;
    install
        .fails("status.example.org", Cause::IncorrectResponse, 3)
        .await?;
    let found = install.finding().await.ok_or("no finding")?;
    assert_eq!(found.level, InstallationHealthLevel::Fix);
    assert_eq!(found.title, "Custom domain certificates");
    assert!(
        found.sentence.contains("2 custom domains"),
        "{}",
        found.sentence
    );
    let ends = found
        .times
        .as_ref()
        .and_then(|times| times.get("expiresAt"));
    let first = install.now + Duration::days(10);
    assert_eq!(ends, Some(&iso_time(first)));
    // A domain is its project's: none is named.
    let said = serde_json::to_string(&found)?;
    assert!(
        !said.contains("shop.example.com") && !said.contains("status.example.org"),
        "{said}"
    );

    // Port 80 is open again and one of them renewed: the other fails for a reason of its own.
    install.certificate("status.example.org", 0, 90).await?;
    let key = format!("{ORDER_FAILURE_KEY_PREFIX}status.example.org");
    install.cache.delete(&key).await?;
    assert_eq!(install.finding().await, None);
    Ok(())
}

#[tokio::test]
async fn a_certificate_issued_since_shows_that_port_80_is_open() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut install = Install::new(pool);
    assert!(install.sides().await?.is_empty());
    for (domain, left) in [("a.example.com", 5), ("B.example.com", 12)] {
        install.certificate(domain, 78, left).await?;
        install
            .fails(&domain.to_lowercase(), Cause::Connection, 4)
            .await?;
    }
    let both =
        |side| ["a.example.com", "b.example.com"].map(|domain| (domain.to_string(), Some(side)));
    assert_eq!(install.sides().await?, both(Server));

    // OneUptime's own record is no certificate, and one that was removed, or was issued
    // before the failures began, says nothing.
    install
        .certificate("__oneuptime_acme_account_key__", 0, 3_650)
        .await?;
    install.certificate("removed.example.com", 1, 89).await?;
    sqlx::query(r#"UPDATE "AcmeCertificate" SET "deletedAt" = NOW() WHERE "domain" = $1"#)
        .bind("removed.example.com")
        .execute(&install.pool)
        .await?;
    install.certificate("before.example.com", 5, 85).await?;
    assert_eq!(install.sides().await?, both(Server));

    // HOST's says so where it was proved there, not where it was proved in the DNS.
    install.certificate(HOST, 1, 89).await?;
    assert_eq!(install.sides().await?, both(DomainOwner));
    install.settings.proves_host_over_dns = true;
    assert_eq!(install.sides().await?, both(Server));

    // So does any custom domain's.
    install.certificate("since.example.com", 1, 89).await?;
    assert_eq!(install.sides().await?, both(DomainOwner));
    Ok(())
}

#[tokio::test]
async fn hosts_failure_counts_and_a_domain_that_is_not_due_does_not() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let install = Install::new(pool);
    let one = |side| [("a.example.com".to_string(), Some(side))];
    install.certificate("a.example.com", 78, 12).await?;
    install.fails("a.example.com", Cause::SelfCheck, 4).await?;
    // One without a certificate yet, and one a person ordered again weeks before it is due.
    install
        .fails("first.example.com", Cause::Connection, 4)
        .await?;
    install.certificate("fresh.example.com", 40, 50).await?;
    install
        .fails("fresh.example.com", Cause::Connection, 4)
        .await?;
    assert_eq!(install.sides().await?, one(DomainOwner));

    // HOST's failure is told by its own finding, and says here that port 80 is closed.
    install.certificate(HOST, 78, 12).await?;
    install.fails(HOST, Cause::Connection, 4).await?;
    assert_eq!(install.sides().await?, one(Server));

    // Two rows of one name: the later certificate counts.
    install.certificate("a.example.com", 45, 45).await?;
    assert!(install.sides().await?.is_empty());

    // Without the failed orders, nothing is known to fail.
    install.certificate("b.example.com", 78, 12).await?;
    install.fails("b.example.com", Cause::Caa, 4).await?;
    assert_eq!(install.sides().await?.len(), 1);
    let without = read_failing_renewals(&install.pool, None, &install.settings, install.now);
    assert!(without.await?.is_empty());
    Ok(())
}
