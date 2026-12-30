//! Telemetry OneUptime took and then lost is recorded in `InstanceIngestLossPeriod` as Node's
//! `InstanceIngestLossPeriodService.recordLoss` recorded it: a stretch started, then extended back
//! to the earliest loss and up to now, its batches and each reason's count added. The ledger
//! gathers losses and writes them as one stretch, and `ReceivingCoverage` reads the stretch as
//! time OneUptime was not receiving.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_monitor::ingest_loss::{record_ingest_loss, IngestLossLedger, STORAGE_REFUSED};
use ou_monitor::receiving_coverage::ReceivingCoverage;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The stretches, oldest first: (started, lost batches, reasons).
async fn stretches(pool: &PgPool) -> Result<Vec<(DateTime<Utc>, i64, Value)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "startedAt", "lostBatches", "reasons" FROM "InstanceIngestLossPeriod" WHERE "deletedAt" IS NULL ORDER BY "startedAt""#,
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok((
                row.try_get("startedAt")?,
                row.try_get("lostBatches")?,
                row.try_get("reasons")?,
            ))
        })
        .collect()
}

fn close(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    (a - b).num_milliseconds().abs() < 5
}

#[tokio::test]
async fn a_loss_starts_a_stretch_that_later_losses_extend_and_add_to() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();

    let started = record_ingest_loss(
        &pool,
        now - Duration::minutes(2),
        3,
        &BTreeMap::from([(STORAGE_REFUSED.to_string(), 3)]),
    )
    .await?;
    assert!(started);
    let extended = record_ingest_loss(
        &pool,
        now - Duration::minutes(5),
        2,
        &BTreeMap::from([
            (STORAGE_REFUSED.to_string(), 1),
            ("scrub-rules-unreadable".to_string(), 1),
        ]),
    )
    .await?;
    assert!(!extended);

    let recorded = stretches(&pool).await?;
    assert_eq!(recorded.len(), 1);
    let (started_at, batches, reasons) = &recorded[0];
    assert!(close(*started_at, now - Duration::minutes(5)));
    assert_eq!(*batches, 5);
    assert_eq!(
        reasons,
        &json!({ "storage-refused": 4, "scrub-rules-unreadable": 1 })
    );

    // Read as time OneUptime was not receiving.
    let coverage = ReceivingCoverage::new(pool.clone()).without_cache();
    let gaps = coverage
        .get_gaps(now - Duration::minutes(10), Utc::now(), Utc::now())
        .await?;
    assert!(gaps
        .iter()
        .any(|gap| gap.starts_at <= now - Duration::minutes(4) && gap.ends_at >= now));
    Ok(())
}

#[tokio::test]
async fn the_ledger_writes_what_it_gathered_as_one_stretch() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let ledger = IngestLossLedger::new(pool.clone());
    ledger.record(now - Duration::minutes(1), STORAGE_REFUSED, 2);
    ledger.record(now - Duration::minutes(3), STORAGE_REFUSED, 1);
    // A loss can not have been received after now.
    ledger.record(now + Duration::minutes(10), STORAGE_REFUSED, 1);
    assert!(ledger.has_pending());
    ledger.flush().await;
    assert!(!ledger.has_pending());

    let recorded = stretches(&pool).await?;
    assert_eq!(recorded.len(), 1);
    let (started_at, batches, reasons) = &recorded[0];
    assert!(close(*started_at, now - Duration::minutes(3)));
    assert_eq!(*batches, 4);
    assert_eq!(reasons, &json!({ "storage-refused": 4 }));

    // Nothing gathered: nothing written.
    ledger.flush().await;
    assert_eq!(stretches(&pool).await?.len(), 1);
    Ok(())
}
