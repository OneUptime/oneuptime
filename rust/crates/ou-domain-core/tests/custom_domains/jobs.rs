//! The custom domains' certificate jobs (#14509), run as the worker runs them, and their effects
//! read back: the rows' flags, the certificates kept, the failures Valkey keeps, and the orders
//! the certificate authority and the domains were asked for.

use crate::world::{
    certificate_of, long_ago, micros, store_certificate, targets, token, Flags, TestResult, World,
    SECRET, TARGET,
};
use chrono::{DateTime, Duration, Utc};
use ou_admin::tls_certificates::TlsCertificateSettings;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::custom_domain_certificates::domains::sweep_budget;
use ou_domain_core::custom_domain_certificates::jobs::{
    register_notify_executor, register_primary_host_executor, CertificateStep,
    NOTIFY_CUSTOM_DOMAIN_OWNERS,
};
use ou_domain_core::custom_domain_certificates::orders::{
    clear_failure, failures_of, record_failure, window_index, CertificateOrderError,
    CertificateOrderFailureCause, CertificateOrderReason, ALLOWANCE_NAMESPACE, SHARE_NAMESPACE,
};
use ou_domain_core::custom_domain_certificates::primary_host::ENSURE_PRIMARY_HOST_CERTIFICATE;
use ou_domain_core::state::CustomDomainKind;
use ou_testkit::or_skip;
use ou_workers::catalog::{core_job_catalog, DomainExecutorRegistry, InMemoryDomainExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

// ---------------------------------------------------------------------------------------
// VerifyCnameWhoseCnameisNotVerified
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_cname_sweep_verifies_due_domains_orders_their_certificates_and_writes_only_changes(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let now = Utc::now();
    let recently = micros(now - Duration::minutes(5));

    // Its record went live: found through DNS.
    let live = world
        .add_domain(kind, "live.acme.test", Flags::default(), recently)
        .await?;
    world.dns.point("live.acme.test", TARGET);
    // Its record is not there yet.
    let missing = world
        .add_domain(kind, "missing.acme.test", Flags::default(), recently)
        .await?;
    // Found, but not due a check: looked for since long ago, in another hour.
    let not_due = world
        .add_domain(kind, "later.acme.test", Flags::default(), long_ago())
        .await?;
    world.dns.point("later.acme.test", TARGET);
    // Recorded as ordered once, and its record is gone.
    let lost = world
        .add_domain(
            kind,
            "lost.acme.test",
            Flags {
                ordered: true,
                provisioned: true,
                ..Flags::default()
            },
            recently,
        )
        .await?;
    // Serves the certificate its owner uploaded: verified, never ordered.
    let uploaded = world
        .add_domain(
            kind,
            "uploaded.acme.test",
            Flags {
                custom: true,
                ..Flags::default()
            },
            recently,
        )
        .await?;
    world.reaches(kind, "uploaded.acme.test", uploaded);

    let summary = world.run(kind, CertificateStep::VerifyCname).await?;
    assert!(
        summary.contains("4 unverified status page domain(s): 2 verified now"),
        "{summary}"
    );

    let live_row = world.row(kind, live).await?;
    assert!(live_row.verified && live_row.ordered, "{live_row:?}");
    assert!(certificate_of(&world.pool, "live.acme.test")
        .await?
        .is_some());
    assert_eq!(world.ca.ordered(), vec!["live.acme.test".to_string()]);

    // A check that finds the record missing again writes nothing.
    assert_eq!(world.row(kind, missing).await?.updated_at, recently);
    assert!(!world.row(kind, missing).await?.verified);
    // Not due: not even asked.
    let asked = world.reach.asked();
    assert!(
        !asked.iter().any(|url| url.contains("later.acme.test")),
        "{asked:?}"
    );
    assert!(!world.row(kind, not_due).await?.verified);
    // A record gone from a domain recorded as ordered: its certificate unrecorded.
    let lost_row = world.row(kind, lost).await?;
    assert!(
        !lost_row.verified && !lost_row.ordered && !lost_row.provisioned,
        "{lost_row:?}"
    );
    // The uploaded one: verified, and nothing ordered for it.
    let uploaded_row = world.row(kind, uploaded).await?;
    assert!(
        uploaded_row.verified && !uploaded_row.ordered,
        "{uploaded_row:?}"
    );
    // The order placed right after the check did not check the record again.
    let live_requests = asked
        .iter()
        .filter(|url| url.contains("live.acme.test"))
        .count();
    assert_eq!(live_requests, 2, "{asked:?}");
    Ok(())
}

// ---------------------------------------------------------------------------------------
// OrderSSL
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_order_sweep_orders_five_records_issued_ones_and_shares_its_window() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let verified = Flags {
        verified: true,
        ..Flags::default()
    };
    let mut waiting_ids = Vec::new();
    for index in 0..7 {
        let name = format!("d{index}.acme.test");
        let id = world.add_domain(kind, &name, verified, Utc::now()).await?;
        world.reaches(kind, &name, id);
        waiting_ids.push((name, id));
    }
    // Verified again after a blip, its certificate still good: only recorded as ordered.
    let issued = world
        .add_domain(kind, "issued.acme.test", verified, Utc::now())
        .await?;
    store_certificate(
        &world.pool,
        "issued.acme.test",
        Utc::now(),
        Utc::now() + Duration::days(60),
    )
    .await?;
    // Its last order failed a moment ago: it waits.
    let backing_off = world
        .add_domain(kind, "backoff.acme.test", verified, Utc::now())
        .await?;
    world.reaches(kind, "backoff.acme.test", backing_off);
    record_failure(
        world.cache.as_ref(),
        "backoff.acme.test",
        "A CAA record leaves Let's Encrypt out.",
        Some(CertificateOrderFailureCause::Caa),
        Utc::now(),
    )
    .await;

    let window = window_index(Utc::now());
    world.run(kind, CertificateStep::OrderSsl).await?;

    let ordered = world.ca.ordered();
    assert_eq!(ordered.len(), 5, "{ordered:?}");
    assert!(!ordered.contains(&"issued.acme.test".to_string()));
    assert!(!ordered.contains(&"backoff.acme.test".to_string()));
    for name in &ordered {
        let (_, id) = waiting_ids
            .iter()
            .find(|(candidate, _)| candidate == name)
            .ok_or("an order for a domain nobody added")?;
        let row = world.row(kind, *id).await?;
        assert!(row.verified && row.ordered, "{name}: {row:?}");
        // Checked once more before the order: the sweep did not just verify it.
        assert!(world
            .reach
            .asked()
            .iter()
            .any(|url| url.contains(name.as_str())));
    }
    assert!(world.row(kind, issued).await?.ordered);
    assert!(!world.row(kind, backing_off).await?.ordered);

    if window_index(Utc::now()) == window {
        // The kind's sweeps share five orders a window, and the installation counted them.
        let share = format!("{SHARE_NAMESPACE}-{}-{window}", sweep_budget(kind));
        assert_eq!(world.count(&share).await?.as_deref(), Some("5"));
        let allowance = format!("{ALLOWANCE_NAMESPACE}-window-{window}");
        assert_eq!(world.count(&allowance).await?.as_deref(), Some("5"));
        // A second run in the window orders none of the two left.
        world.run(kind, CertificateStep::OrderSsl).await?;
        if window_index(Utc::now()) == window {
            assert_eq!(world.ca.ordered().len(), 5);
            assert_eq!(world.count(&allowance).await?.as_deref(), Some("5"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_order_is_kept_with_its_cause_and_its_domain_waits_before_the_next() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::Form;
    let id = world
        .add_domain(
            kind,
            "caa.acme.test",
            Flags {
                verified: true,
                ..Flags::default()
            },
            Utc::now(),
        )
        .await?;
    world.reaches(kind, "caa.acme.test", id);
    world.ca.failing.lock().insert(
        "caa.acme.test".to_string(),
        CertificateOrderError {
            message: "A CAA DNS record on caa.acme.test forbids Let's Encrypt from issuing."
                .to_string(),
            cause: CertificateOrderFailureCause::Caa,
        },
    );

    world.run(kind, CertificateStep::OrderSsl).await?;
    let failures = failures_of(world.cache.as_ref(), &["caa.acme.test".to_string()]).await;
    let failure = failures
        .get("caa.acme.test")
        .ok_or("the failure was not kept")?;
    assert_eq!(failure.cause.as_deref(), Some("caa"));
    assert_eq!(failure.failures, 1);
    assert!(failure.error.contains("forbids Let's Encrypt"));
    assert_eq!(
        failure.first_failed_at.as_deref(),
        Some(failure.failed_at.as_str())
    );
    assert!(!world.row(kind, id).await?.ordered);

    // The next run waits out the domain's back-off: no second order.
    world.run(kind, CertificateStep::OrderSsl).await?;
    assert_eq!(world.ca.ordered().len(), 1);

    // Once an order succeeds, the failure is forgotten.
    world.ca.failing.lock().clear();
    world
        .cache
        .delete("CustomDomainCertificateOrderFailure-caa.acme.test")
        .await?;
    world.run(kind, CertificateStep::OrderSsl).await?;
    assert!(world.row(kind, id).await?.ordered);
    let failures = failures_of(world.cache.as_ref(), &["caa.acme.test".to_string()]).await;
    assert!(failures.is_empty(), "{failures:?}");
    Ok(())
}

#[tokio::test]
async fn without_an_account_key_nothing_is_ordered_and_why_is_kept() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let id = world
        .add_domain(
            kind,
            "nokey.acme.test",
            Flags {
                verified: true,
                ..Flags::default()
            },
            Utc::now(),
        )
        .await?;
    world.reaches(kind, "nokey.acme.test", id);
    *world.ca.refusal.lock() =
        Some("No Let's Encrypt account key found in environment variables.".to_string());
    let window = window_index(Utc::now());

    world.run(kind, CertificateStep::OrderSsl).await?;

    assert!(world.ca.ordered().is_empty());
    let failures = failures_of(world.cache.as_ref(), &["nokey.acme.test".to_string()]).await;
    let failure = failures
        .get("nokey.acme.test")
        .ok_or("the refusal was not kept")?;
    assert!(failure.error.starts_with("No Let's Encrypt account key"));
    assert_eq!(failure.cause.as_deref(), Some("other"));
    if window_index(Utc::now()) == window {
        // Nothing was taken from the installation's allowance.
        let allowance = format!("{ALLOWANCE_NAMESPACE}-window-{window}");
        assert_eq!(world.count(&allowance).await?, None);
    }
    Ok(())
}

#[tokio::test]
async fn an_order_of_a_name_already_being_ordered_is_not_placed() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::Dashboard;
    let id = world
        .add_domain(
            kind,
            "busy.acme.test",
            Flags {
                verified: true,
                ..Flags::default()
            },
            Utc::now(),
        )
        .await?;
    world.reaches(kind, "busy.acme.test", id);

    // Another replica holds the name's order lock.
    let held = world
        .certs
        .orders()
        .try_lock("busy.acme.test")
        .await
        .ok_or("the lock was not taken")?;
    world.run(kind, CertificateStep::OrderSsl).await?;
    assert!(world.ca.ordered().is_empty());
    assert!(!world.row(kind, id).await?.ordered);

    world.certs.orders().release(held).await;
    world.run(kind, CertificateStep::OrderSsl).await?;
    assert_eq!(world.ca.ordered(), vec!["busy.acme.test".to_string()]);
    Ok(())
}

#[tokio::test]
async fn renewals_may_use_the_whole_window_and_new_certificates_only_part_of_it() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let orders = world.certs.orders();
    let now = Utc::now();
    let window = window_index(now);
    for _ in 0..12 {
        assert!(
            orders
                .take_allowance(
                    CertificateOrderReason::FirstCertificate,
                    now,
                    "new.acme.test"
                )
                .await
        );
    }
    // New certificates have used theirs; a refusal adds nothing to the count.
    assert!(
        !orders
            .take_allowance(
                CertificateOrderReason::FirstCertificate,
                now,
                "new.acme.test"
            )
            .await
    );
    let allowance = format!("{ALLOWANCE_NAMESPACE}-window-{window}");
    assert_eq!(world.count(&allowance).await?.as_deref(), Some("12"));
    for _ in 0..8 {
        assert!(
            orders
                .take_allowance(CertificateOrderReason::Renewal, now, "old.acme.test")
                .await
        );
    }
    assert!(
        !orders
            .take_allowance(CertificateOrderReason::Renewal, now, "old.acme.test")
            .await
    );
    assert_eq!(world.count(&allowance).await?.as_deref(), Some("20"));
    Ok(())
}

// ---------------------------------------------------------------------------------------
// CheckOrderStatus
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_order_status_sweep_reorders_a_missing_certificate_and_never_one_that_is_there(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let ordered = Flags {
        verified: true,
        ordered: true,
        ..Flags::default()
    };
    let has_one = world
        .add_domain(kind, "has.acme.test", ordered, Utc::now())
        .await?;
    world.reaches(kind, "has.acme.test", has_one);
    store_certificate(
        &world.pool,
        "has.acme.test",
        Utc::now(),
        Utc::now() + Duration::days(70),
    )
    .await?;
    let lost_one = world
        .add_domain(kind, "gone.acme.test", ordered, Utc::now())
        .await?;
    world.reaches(kind, "gone.acme.test", lost_one);
    // Its certificate is gone and so is its record: the re-order checks it, and records it.
    let unpointed = world
        .add_domain(kind, "unpointed.acme.test", ordered, Utc::now())
        .await?;
    // Uploaded: never re-ordered.
    world
        .add_domain(
            kind,
            "own.acme.test",
            Flags {
                custom: true,
                ..ordered
            },
            Utc::now(),
        )
        .await?;

    world.run(kind, CertificateStep::CheckOrderStatus).await?;

    assert_eq!(world.ca.ordered(), vec!["gone.acme.test".to_string()]);
    assert!(certificate_of(&world.pool, "gone.acme.test")
        .await?
        .is_some());
    let unpointed_row = world.row(kind, unpointed).await?;
    assert!(
        !unpointed_row.verified && !unpointed_row.ordered,
        "{unpointed_row:?}"
    );
    assert!(world.row(kind, has_one).await?.ordered);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// CheckSslProvisioningStatus
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_provisioning_sweep_records_served_certificates_and_unverifies_a_removed_record(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::Form;
    let ordered = Flags {
        verified: true,
        ordered: true,
        ..Flags::default()
    };
    let served = world
        .add_domain(kind, "served.acme.test", ordered, Utc::now())
        .await?;
    world.serves(kind, "served.acme.test", served);
    // Was served; is not now, but its record still points here.
    let lapsed = world
        .add_domain(
            kind,
            "lapsed.acme.test",
            Flags {
                provisioned: true,
                ..ordered
            },
            Utc::now(),
        )
        .await?;
    world.dns.point("lapsed.acme.test", TARGET);
    // Not served, and its record is gone.
    let removed = world
        .add_domain(kind, "removed.acme.test", ordered, Utc::now())
        .await?;
    world.dns.remove("removed.acme.test");

    let summary = world
        .run(kind, CertificateStep::CheckSslProvisioningStatus)
        .await?;
    assert!(summary.contains("3 ordered form domain(s)"), "{summary}");

    let served_row = world.row(kind, served).await?;
    assert!(served_row.provisioned && served_row.verified && served_row.ordered);
    let lapsed_row = world.row(kind, lapsed).await?;
    assert!(
        !lapsed_row.provisioned && lapsed_row.verified && lapsed_row.ordered,
        "{lapsed_row:?}"
    );
    let removed_row = world.row(kind, removed).await?;
    assert!(
        !removed_row.provisioned && !removed_row.verified && !removed_row.ordered,
        "{removed_row:?}"
    );
    // The form's own verification address, over HTTPS.
    let asked = world.reach.asked();
    assert!(
        asked.contains(&format!(
            "https://served.acme.test/api/form/custom-domain/cname-verification/{}",
            token(served)
        )),
        "{asked:?}"
    );
    // Nothing is ordered here.
    assert!(world.ca.ordered().is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// RenewCerts
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_renewal_run_renews_its_own_due_certificates_and_keeps_or_removes_on_a_gone_record(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let now = Utc::now();
    let ordered = Flags {
        verified: true,
        ordered: true,
        provisioned: true,
        custom: false,
    };
    let due = |days: i64| {
        (
            micros(now + Duration::days(days) - Duration::days(90)),
            micros(now + Duration::days(days)),
        )
    };

    // Due, its record in place: renewed.
    let renewing = world
        .add_domain(kind, "renew.acme.test", ordered, now)
        .await?;
    world.reaches(kind, "renew.acme.test", renewing);
    let (issued, expires) = due(5);
    store_certificate(&world.pool, "renew.acme.test", issued, expires).await?;
    // Due, its record gone, still serving: kept, and the failure kept as cname-removed.
    world
        .add_domain(kind, "blip.acme.test", ordered, now)
        .await?;
    store_certificate(&world.pool, "blip.acme.test", issued, expires).await?;
    // Expired, its record gone: removed, and the domain no longer ordered.
    let dead = world
        .add_domain(kind, "dead.acme.test", ordered, now)
        .await?;
    let (issued_long_ago, expired) = due(-2);
    store_certificate(&world.pool, "dead.acme.test", issued_long_ago, expired).await?;
    // Not due yet.
    let fresh = world
        .add_domain(kind, "fresh.acme.test", ordered, now)
        .await?;
    world.reaches(kind, "fresh.acme.test", fresh);
    let (issued_recently, expires_later) = due(60);
    store_certificate(
        &world.pool,
        "fresh.acme.test",
        issued_recently,
        expires_later,
    )
    .await?;
    // A dashboard's certificate, due: not this run's.
    let board = world
        .add_domain(CustomDomainKind::Dashboard, "board.acme.test", ordered, now)
        .await?;
    world.reaches(CustomDomainKind::Dashboard, "board.acme.test", board);
    store_certificate(&world.pool, "board.acme.test", issued, expires).await?;
    // The ACME account's own record: no domain's.
    store_certificate(
        &world.pool,
        "__oneuptime_acme_account_key__",
        issued_long_ago,
        expired,
    )
    .await?;

    world.run(kind, CertificateStep::RenewCerts).await?;

    assert_eq!(world.ca.ordered(), vec!["renew.acme.test".to_string()]);
    let renewed_until = certificate_of(&world.pool, "renew.acme.test")
        .await?
        .ok_or("renewed away")?;
    assert!(renewed_until > now + Duration::days(80));

    assert_eq!(
        certificate_of(&world.pool, "blip.acme.test").await?,
        Some(expires)
    );
    let failures = failures_of(world.cache.as_ref(), &["blip.acme.test".to_string()]).await;
    let blip = failures
        .get("blip.acme.test")
        .ok_or("the CNAME failure was not kept")?;
    assert_eq!(blip.cause.as_deref(), Some("cname-removed"));
    assert!(blip
        .error
        .contains("because its CNAME record could not be verified"));

    assert_eq!(certificate_of(&world.pool, "dead.acme.test").await?, None);
    let dead_row = world.row(kind, dead).await?;
    assert!(
        !dead_row.ordered && !dead_row.provisioned && dead_row.verified,
        "{dead_row:?}"
    );

    assert_eq!(
        certificate_of(&world.pool, "fresh.acme.test").await?,
        Some(expires_later)
    );
    assert_eq!(
        certificate_of(&world.pool, "board.acme.test").await?,
        Some(expires)
    );
    assert!(
        certificate_of(&world.pool, "__oneuptime_acme_account_key__")
            .await?
            .is_some()
    );

    // The dashboards' run renews the dashboard's.
    world
        .run(CustomDomainKind::Dashboard, CertificateStep::RenewCerts)
        .await?;
    assert!(world.ca.ordered().contains(&"board.acme.test".to_string()));
    Ok(())
}

#[tokio::test]
async fn a_renewal_run_takes_the_certificates_closest_to_expiring_up_to_its_kinds_cap() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let now = Utc::now();
    let ordered = Flags {
        verified: true,
        ordered: true,
        provisioned: true,
        custom: false,
    };
    // Twelve of each kind due: `<kind>0` expires first, and two of them have expired already.
    let kinds = [
        (CustomDomainKind::StatusPage, "page"),
        (CustomDomainKind::Dashboard, "board"),
        (CustomDomainKind::Form, "form"),
    ];
    for (kind, prefix) in kinds {
        for index in 0..12_i64 {
            let name = format!("{prefix}{index}.acme.test");
            let id = world.add_domain(kind, &name, ordered, now).await?;
            world.reaches(kind, &name, id);
            let expires_at = now + Duration::days(index - 1) - Duration::hours(1);
            store_certificate(
                &world.pool,
                &name,
                expires_at - Duration::days(90),
                expires_at,
            )
            .await?;
        }
    }
    let names = |prefix: &str, indexes: std::ops::RangeInclusive<i64>| -> Vec<String> {
        indexes
            .map(|index| format!("{prefix}{index}.acme.test"))
            .collect()
    };
    let ordered_of = |prefix: &str| -> Vec<String> {
        let mut ordered: Vec<String> = world
            .ca
            .ordered()
            .into_iter()
            .filter(|name| name.starts_with(prefix))
            .collect();
        ordered.sort_by_key(|name| (name.len(), name.clone()));
        ordered
    };

    // Status pages: ten a run, the ten that still serve before the two that have expired.
    world
        .run(CustomDomainKind::StatusPage, CertificateStep::RenewCerts)
        .await?;
    assert_eq!(ordered_of("page"), names("page", 2..=11));
    // Dashboards and forms: five a run, the five closest to expiring.
    for (kind, prefix) in [
        (CustomDomainKind::Dashboard, "board"),
        (CustomDomainKind::Form, "form"),
    ] {
        world.run(kind, CertificateStep::RenewCerts).await?;
        assert_eq!(ordered_of(prefix), names(prefix, 2..=6));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Switched off
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_dashboards_jobs_do_nothing_without_its_cname_record() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets("")).await?;
    let kind = CustomDomainKind::Dashboard;
    let id = world
        .add_domain(
            kind,
            "off.acme.test",
            Flags {
                verified: true,
                ..Flags::default()
            },
            Utc::now(),
        )
        .await?;
    world.reaches(kind, "off.acme.test", id);
    for step in CertificateStep::ALL {
        let summary = world.run(kind, step).await?;
        assert!(
            summary.contains("DASHBOARD_CNAME_RECORD is not set"),
            "{summary}"
        );
    }
    assert!(world.ca.ordered().is_empty());
    assert!(world.reach.asked().is_empty());
    assert!(!world.row(kind, id).await?.ordered);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// CoreSSL:EnsurePrimaryHostCertificate
// ---------------------------------------------------------------------------------------

/// Runs the host's job as the worker does, on a server set up as `settings`.
async fn keep_host(
    world: &World,
    settings: TlsCertificateSettings,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut registry = DomainExecutorRegistry::new(Arc::new(InMemoryDomainExecutor::default()));
    register_primary_host_executor(&mut registry, &world.certs, settings);
    let spec = core_job_catalog()
        .iter()
        .find(|spec| spec.name == ENSURE_PRIMARY_HOST_CERTIFICATE)
        .ok_or("the host's job is not in the catalog")?;
    let ctx = WorkerJobContext::new(
        ENSURE_PRIMARY_HOST_CERTIFICATE,
        QueueName::Worker,
        Value::Null,
        JobDeadline::with_timeout(std::time::Duration::from_secs(1_800)),
    );
    Ok(registry.resolve(spec).execute(spec, &ctx).await?.summary)
}

/// A server whose HOST's certificate OneUptime orders (`PROVISION_SSL=true`).
fn provisioning(host: &str) -> TlsCertificateSettings {
    TlsCertificateSettings {
        host: host.to_string(),
        is_https: true,
        is_provisioning_ssl: true,
        ..TlsCertificateSettings::default()
    }
}

#[tokio::test]
async fn hosts_certificate_is_ordered_renewed_and_its_failure_kept_with_its_cause() -> TestResult {
    const HOST: &str = "oneuptime.host.test";
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let settings = provisioning(" OneUptime.Host.Test:8443 ");

    // Refused: the job fails with the reason, kept where OneUptime Health reads it.
    let closed = CertificateOrderError {
        message: "Let's Encrypt refused the certificate for oneuptime.host.test: Timeout during connect. Let's Encrypt must reach oneuptime.host.test on port 80.".to_string(),
        cause: CertificateOrderFailureCause::Connection,
    };
    world
        .ca
        .failing
        .lock()
        .insert(HOST.to_string(), closed.clone());
    let failed = keep_host(&world, settings.clone())
        .await
        .err()
        .ok_or("an order that failed")?;
    assert!(failed.to_string().contains(&closed.message), "{failed}");
    let kept = ou_admin::tls_certificates::read_certificate_order_failure(
        world.cache.as_ref(),
        &settings.host_domain(),
    )
    .await
    .ok_or("the failure was not kept")?;
    assert_eq!(kept.error, closed.message);
    assert_eq!(kept.cause.as_deref(), Some("connection"));

    // The next run orders it again, whatever the last one met, and forgets the failure. The
    // installation's own host comes before new custom domains: they have used their part up.
    world.ca.failing.lock().clear();
    let window = window_index(Utc::now());
    for _ in 0..12 {
        world
            .certs
            .orders()
            .take_allowance(
                CertificateOrderReason::FirstCertificate,
                Utc::now(),
                "new.acme.test",
            )
            .await;
    }
    let done = keep_host(&world, settings.clone()).await?;
    assert!(
        done.contains("certificate successfully issued or renewed for oneuptime.host.test"),
        "{done}"
    );
    assert!(certificate_of(&world.pool, HOST).await?.is_some());
    assert!(failures_of(world.cache.as_ref(), &[HOST.to_string()])
        .await
        .is_empty());
    if window_index(Utc::now()) == window {
        // The refused order, the new certificates' eleven left, and this one.
        let allowance = format!("{ALLOWANCE_NAMESPACE}-window-{window}");
        assert_eq!(world.count(&allowance).await?.as_deref(), Some("13"));
    }
    assert_eq!(world.ca.ordered(), vec![HOST.to_string(); 2]);

    // With more than 30 days left there is nothing to do; with less it is renewed.
    let done = keep_host(&world, settings.clone()).await?;
    assert!(done.contains("is valid until"), "{done}");
    assert_eq!(world.ca.ordered().len(), 2);
    let now = Utc::now();
    store_certificate(
        &world.pool,
        HOST,
        now - Duration::days(61),
        now + Duration::days(29),
    )
    .await?;
    // Another replica is ordering it.
    let other = world
        .certs
        .orders()
        .try_lock(HOST)
        .await
        .ok_or("the lock was not taken")?;
    let waited = keep_host(&world, settings.clone()).await?;
    assert!(waited.contains("another worker is ordering"), "{waited}");
    world.certs.orders().release(other).await;
    keep_host(&world, settings).await?;
    assert_eq!(world.ca.ordered().len(), 3);
    assert!(certificate_of(&world.pool, HOST)
        .await?
        .is_some_and(|expires_at| expires_at > now + Duration::days(80)));
    Ok(())
}

#[tokio::test]
async fn hosts_certificate_is_not_ordered_where_oneuptime_does_not_keep_it() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    for (settings, said) in [
        (
            TlsCertificateSettings {
                is_provisioning_ssl: false,
                ..provisioning("oneuptime.host.test")
            },
            "provisioning disabled",
        ),
        (
            TlsCertificateSettings {
                serves_own_host_certificate: true,
                ..provisioning("oneuptime.host.test")
            },
            "HOST is served with your own certificate (SSL_CERTIFICATE_FILE)",
        ),
        (provisioning(" "), "HOST environment variable is empty"),
        (
            provisioning("localhost"),
            "HOST \"localhost\" is not a valid domain",
        ),
        (
            provisioning("203.0.113.7:8080"),
            "HOST \"203.0.113.7\" is not a valid domain",
        ),
    ] {
        let done = keep_host(&world, settings).await?;
        assert!(done.contains(said), "{done}");
    }
    assert!(world.ca.ordered().is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// NotifyCustomDomainOwners
// ---------------------------------------------------------------------------------------

mod notices {
    use super::*;
    use ou_config::EnvSource;
    use ou_notifications::test_mail::TestMail;
    use ou_workers::testing::run_owed_notices;
    use ou_workers::ExecutorDeps;

    fn service_of(pool: &PgPool) -> Arc<PgService> {
        Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ))
    }

    /// The project's owner, as a member of its owners' team, and the server's mail settings
    /// the owners' email goes out with.
    async fn owner(world: &World, email: &str) -> Result<Uuid, sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
                   "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
               VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                       'certificates@example.com', 'OneUptime')
               ON CONFLICT ("_id") DO UPDATE SET
                   "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
                   "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
                   "smtpFromName" = EXCLUDED."smtpFromName""#,
        )
        .bind(Uuid::nil())
        .execute(&world.pool)
        .await?;
        let team = Uuid::new_v4();
        let user = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Owners', $3, 1)"#)
            .bind(team)
            .bind(world.project_id)
            .bind(format!("team-{}", team.simple()))
            .execute(&world.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "version")
               VALUES ($1, $2, $3, 'ProjectOwner', 'All', FALSE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(world.project_id)
        .bind(team)
        .execute(&world.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "version") VALUES ($1, 'Olive', $2, $3, TRUE, 1)"#)
            .bind(user)
            .bind(email)
            .bind(format!("usr-{}", user.simple()))
            .execute(&world.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, $4, TRUE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(world.project_id)
        .bind(team)
        .bind(user)
        .execute(&world.pool)
        .await?;
        Ok(user)
    }

    async fn notice_of(
        world: &World,
        kind: CustomDomainKind,
        id: Uuid,
    ) -> Result<Option<Value>, sqlx::Error> {
        let (table, _, _) = world.parent(kind);
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "certificateNotice" FROM "{table}" WHERE "_id" = $1"#
        )))
        .bind(id)
        .fetch_one(&world.pool)
        .await
    }

    /// The jobs that find what the owners are to hear, and tell them through `mail`.
    fn jobs(world: &World, mail: &TestMail, may_tell: &'static str) -> DomainExecutorRegistry {
        let service = service_of(&world.pool);
        let mail_service = mail.service(Arc::clone(&service));
        let deps = ExecutorDeps::new(world.pool.clone(), service, Arc::clone(&world.cache))
            .with_env(EnvSource::from_pairs([
                ("HOST", "oneuptime.acme.test"),
                ("HTTP_PROTOCOL", "https"),
                ("CUSTOM_DOMAIN_CERTIFICATE_EMAILS", may_tell),
            ]))
            .with_mail_service(mail_service);
        let mut registry = DomainExecutorRegistry::new(Arc::new(InMemoryDomainExecutor::default()));
        register_notify_executor(&mut registry, &world.certs, &deps);
        registry
    }

    /// Runs the daily job: what it says it did.
    async fn find(jobs: &DomainExecutorRegistry) -> Result<String, Box<dyn std::error::Error>> {
        let spec = core_job_catalog()
            .iter()
            .find(|spec| spec.name == NOTIFY_CUSTOM_DOMAIN_OWNERS)
            .ok_or("the notice is not in the catalog")?;
        let ctx = WorkerJobContext::new(
            NOTIFY_CUSTOM_DOMAIN_OWNERS,
            QueueName::Worker,
            Value::Null,
            JobDeadline::with_timeout(std::time::Duration::from_secs(1_800)),
        );
        Ok(jobs.resolve(spec).execute(spec, &ctx).await?.summary)
    }

    /// Adds the domain `name` of a form, whose uploaded certificate ends in `days`.
    async fn upload(world: &World, name: &str, days: i64) -> Result<Uuid, sqlx::Error> {
        let flags = Flags {
            custom: true,
            verified: true,
            ..Flags::default()
        };
        let since = micros(Utc::now() - Duration::days(30));
        let id = world
            .add_domain(CustomDomainKind::Form, name, flags, since)
            .await?;
        ends_in(world, id, days).await?;
        Ok(id)
    }

    async fn ends_in(world: &World, form_domain: Uuid, days: i64) -> Result<(), sqlx::Error> {
        sqlx::query(r#"UPDATE "FormDomain" SET "customCertificateExpiresAt" = $1 WHERE "_id" = $2"#)
            .bind(Utc::now() + Duration::days(days))
            .bind(form_domain)
            .execute(&world.pool)
            .await
            .map(|_| ())
    }

    /// Adds the status page's domain `name`, ten days from its certificate's end, whose renewal
    /// has failed for two days with `error`, of `cause`.
    async fn fails_to_renew(
        world: &World,
        now: DateTime<Utc>,
        name: &str,
        error: &str,
        cause: CertificateOrderFailureCause,
    ) -> Result<Uuid, sqlx::Error> {
        let since = micros(now - Duration::days(30));
        let ordered = Flags {
            verified: true,
            ordered: true,
            provisioned: true,
            custom: false,
        };
        let id = world
            .add_domain(CustomDomainKind::StatusPage, name, ordered, since)
            .await?;
        let (issued, expires) = (now - Duration::days(80), now + Duration::days(10));
        store_certificate(&world.pool, name, issued, expires).await?;
        for failed_at in [now - Duration::days(2), now - Duration::hours(1)] {
            record_failure(world.cache.as_ref(), name, error, Some(cause), failed_at).await;
        }
        Ok(id)
    }

    #[tokio::test]
    async fn the_owners_hear_once_of_each_domain_whose_certificate_is_about_to_stop_working(
    ) -> TestResult {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::new(pool, targets(TARGET)).await?;
        owner(&world, "olive@acme.test").await?;
        let now = Utc::now();
        let since = micros(now - Duration::days(30));
        let ordered = Flags {
            verified: true,
            ordered: true,
            provisioned: true,
            custom: false,
        };

        // A free certificate whose renewal has failed for two days, over a CAA record: ten days left.
        let failing = fails_to_renew(
            &world,
            now,
            "failing.acme.test",
            "A CAA record on failing.acme.test leaves Let's Encrypt out.",
            CertificateOrderFailureCause::Caa,
        )
        .await?;
        // A certificate its owner uploaded, expiring in 20 days.
        let uploaded = upload(&world, "uploaded.acme.test", 20).await?;
        // Port 80 closed for two domains: the server's, not a project's.
        for name in ["closed-a.acme.test", "closed-b.acme.test"] {
            let error = "Let's Encrypt could not connect to port 80.";
            fails_to_renew(
                &world,
                now,
                name,
                error,
                CertificateOrderFailureCause::Connection,
            )
            .await?;
        }
        // Healthy.
        let healthy = world
            .add_domain(
                CustomDomainKind::Dashboard,
                "healthy.acme.test",
                ordered,
                since,
            )
            .await?;
        store_certificate(
            &world.pool,
            "healthy.acme.test",
            now - Duration::days(10),
            now + Duration::days(80),
        )
        .await?;

        let mail = TestMail::default();
        let jobs = jobs(&world, &mail, "true");
        let summary = find(&jobs).await?;
        assert!(
            summary
                .contains("2 certificate notices kept, 2 domains told to the owners of 1 projects"),
            "{summary}"
        );

        // One email to the owner, naming both domains, once the mail server takes it.
        mail.refuse(1);
        assert_eq!(run_owed_notices(&jobs, &world.pool).await?.len(), 1);
        assert!(mail.taken().is_empty());
        assert!(run_owed_notices(&jobs, &world.pool).await?.is_empty());
        let subject = "2 custom domains of Acme stop opening over HTTPS soon";
        let told = ("olive@acme.test".to_string(), subject.to_string());
        assert_eq!(mail.taken(), [told]);
        let html = mail.bodies().concat();
        for said in [
            "failing.acme.test",
            "Its certificate has failed to renew for more than a day: A CAA record",
            "uploaded.acme.test",
            &format!(
                "https://oneuptime.acme.test/dashboard/{}/status-pages/{}/domains",
                world.project_id, world.status_page_id
            ),
        ] {
            assert!(html.contains(said), "{said}: {html}");
        }
        assert!(!html.contains("closed-a.acme.test"));

        // Each told domain's row keeps the notice, told; its updatedAt is left as it was.
        let kept = notice_of(&world, CustomDomainKind::StatusPage, failing)
            .await?
            .ok_or("no notice kept")?;
        assert_eq!(kept["state"], "renewal-failing");
        assert!(kept["toldAt"].is_string(), "{kept}");
        assert_eq!(
            world
                .row(CustomDomainKind::StatusPage, failing)
                .await?
                .updated_at,
            since
        );
        let kept_upload = notice_of(&world, CustomDomainKind::Form, uploaded)
            .await?
            .ok_or("no notice kept")?;
        assert_eq!(kept_upload["state"], "uploaded-expires-soon");
        assert_eq!(
            notice_of(&world, CustomDomainKind::Dashboard, healthy).await?,
            None
        );

        // The next run finds the same: nobody is told again.
        let again = find(&jobs).await?;
        assert!(
            again.contains("0 certificate notices kept, 0 domains told"),
            "{again}"
        );
        assert!(run_owed_notices(&jobs, &world.pool).await?.is_empty());
        assert_eq!(mail.taken().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn port_80_is_the_owners_to_hear_of_unless_nobody_gets_a_certificate_through_it(
    ) -> TestResult {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::new(pool, targets(TARGET)).await?;
        owner(&world, "olive@acme.test").await?;
        let mail = TestMail::default();
        let jobs = jobs(&world, &mail, "true");
        let cache = world.cache.as_ref();
        let error = "Let's Encrypt could not connect to port 80.";
        let cause = CertificateOrderFailureCause::Connection;
        let days = |days| Utc::now() + Duration::days(days);

        // HOST fails there too.
        fails_to_renew(&world, days(0), "one.acme.test", error, cause).await?;
        record_failure(cache, "oneuptime.acme.test", error, Some(cause), days(-3)).await;
        let summary = find(&jobs).await?;
        assert!(summary.contains("0 domains told"), "{summary}");
        clear_failure(cache, "oneuptime.acme.test").await;

        // HOST is fine, but another domain fails, and the last certificate is of last week.
        fails_to_renew(&world, days(0), "two.acme.test", error, cause).await?;
        store_certificate(&world.pool, "last.acme.test", days(-7), days(83)).await?;
        let summary = find(&jobs).await?;
        assert!(summary.contains("0 domains told"), "{summary}");

        // Somebody got one yesterday: each of the two has a reason of its own.
        store_certificate(&world.pool, "newer.acme.test", days(-1), days(89)).await?;
        let summary = find(&jobs).await?;
        assert!(
            summary.contains("2 domains told to the owners of 1 projects"),
            "{summary}"
        );
        assert!(run_owed_notices(&jobs, &world.pool).await?.is_empty());
        let html = mail.bodies().concat();
        for name in ["one.acme.test", "two.acme.test"] {
            assert!(html.contains(name), "{name}: {html}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_domain_that_has_its_certificate_by_now_is_not_told_of() -> TestResult {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::new(pool, targets(TARGET)).await?;
        owner(&world, "olive@acme.test").await?;
        upload(&world, "ends.acme.test", 20).await?;
        let first = upload(&world, "first.acme.test", 20).await?;
        let mail = TestMail::default();
        let jobs = jobs(&world, &mail, "true");
        find(&jobs).await?;
        mail.refuse(1);
        assert_eq!(run_owed_notices(&jobs, &world.pool).await?.len(), 1);

        // Another certificate is uploaded before the owners could be told.
        ends_in(&world, first, 300).await?;
        assert!(run_owed_notices(&jobs, &world.pool).await?.is_empty());
        let told = mail.taken();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told
            .iter()
            .all(|(_, subject)| subject.starts_with("ends.acme.test stops opening")));

        // Of a project whose every domain has its certificate, nobody is told anything.
        let second = upload(&world, "second.acme.test", 20).await?;
        find(&jobs).await?;
        mail.refuse(1);
        assert_eq!(run_owed_notices(&jobs, &world.pool).await?.len(), 1);
        ends_in(&world, second, 300).await?;
        assert!(run_owed_notices(&jobs, &world.pool).await?.is_empty());
        assert_eq!(mail.taken(), told);
        Ok(())
    }

    #[tokio::test]
    async fn with_the_emails_off_the_rows_keep_what_was_found_and_nobody_is_emailed() -> TestResult
    {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::new(pool, targets(TARGET)).await?;
        owner(&world, "olive@acme.test").await?;
        let now = Utc::now();
        let removed = world
            .add_domain(
                CustomDomainKind::Dashboard,
                "removed.acme.test",
                Flags {
                    verified: true,
                    ordered: true,
                    ..Flags::default()
                },
                now - Duration::days(5),
            )
            .await?;
        store_certificate(
            &world.pool,
            "removed.acme.test",
            now - Duration::days(60),
            now + Duration::days(30),
        )
        .await?;
        record_failure(world.cache.as_ref(), "removed.acme.test", "We could not renew the certificate of removed.acme.test because its CNAME record could not be verified.", Some(CertificateOrderFailureCause::CnameRemoved), now - Duration::days(2)).await;

        let mail = TestMail::default();
        let jobs = jobs(&world, &mail, "false");
        find(&jobs).await?;
        assert!(run_owed_notices(&jobs, &world.pool).await?.is_empty());
        assert!(mail.taken().is_empty());
        let kept = notice_of(&world, CustomDomainKind::Dashboard, removed)
            .await?
            .ok_or("no notice kept")?;
        assert_eq!(kept["state"], "cname-removed");
        assert!(kept["toldAt"].is_null(), "{kept}");
        Ok(())
    }
}
