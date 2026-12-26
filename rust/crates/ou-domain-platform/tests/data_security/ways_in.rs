//! What lets a scan read the stores of a cloud: a connection that is turned on, at the level of
//! content samples. Nothing of what they hold is read through any other (#20529), and one that
//! takes the place of another has their scans due at once (#20406).

use crate::dataset_scans::{addresses, dataset, harness, Google, HELD};
use crate::support::{at, Harness, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_domain_platform::data_security::content_scan::runner::ScanOutcome;
use ou_domain_platform::data_security::discovery::discover_project;
use ou_domain_platform::data_security::exposure::log_reads::LogUnreadReason;
use ou_domain_platform::data_security::exposure::reader::read_access_logs;
use ou_domain_platform::data_security::exposure::s3_access_logs::S3LogReadLimitsInTime;
use ou_domain_platform::data_security::exposure::window::{Window, WindowEndKind, WindowStartKind};
use ou_runtime::job_places::JobPlaces;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

#[tokio::test]
async fn a_store_is_read_only_while_its_connection_is_on_and_allows_content_samples() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let google = Google::start(vec![addresses("customers", 3)]).await?;
    let store = dataset(&h, json!([])).await?;
    for (change, why) in [
        (
            r#""isEnabled" = false"#,
            Some("The store's cloud connection is turned off, so OneUptime does not read what the store holds. Turn the connection on in Cloud, under Connect."),
        ),
        (
            r#""isEnabled" = true, "config" = "config" || '{"dataSecurity": "configuration"}'"#,
            Some("Content scanning needs the connection's content permission, or a connection string for a store you run."),
        ),
        (r#""config" = "config" || '{"dataSecurity": "content"}'"#, None),
    ] {
        h.run(&[&format!(r#"UPDATE "CloudConnection" SET {change}"#)])
            .await?;
        let outcome = google.scan(&h, store).await?;
        match why {
            Some(why) => {
                assert_eq!(outcome, ScanOutcome::NotRead(why.to_string()));
                assert!(google.asked().is_empty(), "{change}");
            }
            None => assert!(
                matches!(outcome, ScanOutcome::Read { .. }),
                "{outcome:?}"
            ),
        }
    }
    Ok(())
}

async fn count(h: &Harness, of: &str) -> TestResult<i64> {
    let count = sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {of}"));
    Ok(sqlx::query_scalar(count).fetch_one(&h.pool).await?)
}

#[tokio::test]
async fn what_a_scan_read_is_kept_only_while_its_way_in_is_the_same() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let store = dataset(&h, json!([])).await?;
    let due = r#""DataStore" WHERE "nextContentScanAt" = '2026-12-01T08:00:00Z'
                   AND "contentScannedAt" IS NULL AND "contentScanStatus" IS NULL"#;
    h.run(&[r#"UPDATE "DataStore" SET "nextContentScanAt" = '2026-12-01T08:00:00Z'"#])
        .await?;
    for (change, is_kept) in [
        (r#""isEnabled" = false"#, false),
        (
            r#""isEnabled" = true, "config" = "config" || '{"dataSecurity": "configuration"}'"#,
            false,
        ),
        (r#""name" = 'Cloud of the shop'"#, true),
    ] {
        h.run(&[r#"UPDATE "CloudConnection" SET "isEnabled" = true,
                       "config" = "config" || '{"dataSecurity": "content"}'"#])
            .await?;
        let google = Google::start(vec![addresses(HELD, 3)]).await?;
        let change = format!(r#"UPDATE "CloudConnection" SET {change}"#);
        let changes = [change.as_str()];
        let (scanned, changed) =
            tokio::join!(google.scan(&h, store), google.meanwhile(h.run(&changes)));
        changed?;
        let is_read = matches!(scanned?, ScanOutcome::Read { .. });
        assert_eq!(is_read, is_kept, "{change}");
        // What is not kept leaves the store as it was, and its next scan when it was due.
        assert_eq!(count(&h, due).await?, i64::from(!is_kept), "{change}");
        let found = count(&h, r#""DataStoreFinding""#).await?;
        assert_eq!(found > 0, is_kept, "{change}");
    }
    Ok(())
}

/// While it reads a store, another job may use the database (#20550).
#[tokio::test]
async fn a_scan_reads_a_store_without_its_place_at_the_database() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let google = Google::start(vec![addresses(HELD, 3)]).await?;
    let store = dataset(&h, json!([])).await?;
    let places = Arc::new(JobPlaces::new(1, &[]));
    let scan = places
        .take("Worker")
        .await
        .hold_while(google.scan(&h, store));
    let another = async {
        let place = tokio::time::timeout(StdDuration::from_secs(5), places.take("Worker")).await;
        place.is_ok()
    };
    let (scanned, has_a_place) = tokio::join!(scan, google.meanwhile(another));
    assert!(has_a_place);
    assert!(matches!(scanned?, ScanOutcome::Read { .. }));
    Ok(())
}

#[tokio::test]
async fn the_access_logs_of_a_bucket_are_not_read_through_a_connection_that_is_off() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let store = dataset(&h, json!([])).await?;
    h.run(&[
        r#"UPDATE "DataStore" SET "kind" = 'AWS S3 Bucket', "posture" = '{"accessLogging": true}',
               "providerResourceId" = 'arn:aws:s3:::orders'"#,
    ])
    .await?;
    let now = Utc::now();
    let since = (now - Duration::hours(2)).to_rfc3339();
    let window = Window {
        found_at: since.clone(),
        start: since,
        start_kind: WindowStartKind::FirstSeen,
        start_operation: None,
        end: None,
        end_kind: WindowEndKind::StillOpen,
        end_operation: None,
        is_still_open: true,
        hours: 2,
        days: 0,
        earlier_periods: Vec::new(),
    };
    let limits = S3LogReadLimitsInTime {
        time_in_ms: 10_000,
        max_files: 5,
        max_bytes: 100_000,
        max_bytes_per_file: 50_000,
        concurrency: 2,
    };
    // This server has no way to a cloud: a read that is let in ends there.
    for (is_on, why) in [
        (true, LogUnreadReason::LogsUnreadable),
        (false, LogUnreadReason::NoContentAccess),
    ] {
        h.run(&[&format!(
            r#"UPDATE "CloudConnection" SET "isEnabled" = {is_on}"#
        )])
        .await?;
        let secrets = (h.deps.service.encryption_secret(), None);
        let read = read_access_logs(
            &h.pool,
            None,
            secrets,
            h.project,
            store,
            Some(&window),
            limits,
            now,
        )
        .await;
        assert_eq!(read.reason, Some(why), "{is_on}");
    }
    Ok(())
}

/// Finds the project's stores at `now`, its cloud read through `connection`: when the content of
/// its bucket is scanned next.
async fn found_through(
    h: &Harness,
    connection: Uuid,
    now: DateTime<Utc>,
) -> TestResult<Option<DateTime<Utc>>> {
    h.run(&[&format!(
        r#"UPDATE "CloudResource" SET "cloudConnectionId" = '{connection}'"#
    )])
    .await?;
    discover_project(&h.deps, h.project, now).await?;
    let next = r#"SELECT "nextContentScanAt" FROM "DataStore" WHERE "kind" = 'AWS S3 Bucket'"#;
    Ok(sqlx::query_scalar(next).fetch_one(&h.pool).await?)
}

#[tokio::test]
async fn a_store_is_due_at_once_through_a_connection_that_takes_the_place_of_another() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let [first, second] = [Uuid::new_v4(), Uuid::new_v4()];
    h.run(&[
        &format!(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ('{first}', 1, '{{project}}', 'First', 'aws', '{{"dataSecurity": "configuration"}}', '{{}}', true),
                      ('{second}', 1, '{{project}}', 'Second', 'aws', '{{"dataSecurity": "content"}}', '{{}}', true)"#
        ),
        r#"INSERT INTO "CloudResource" ("version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudRegion", "cloudAccountId", "cloudResourceType",
               "providerResourceId", "inventoriedAt")
           VALUES (1, '{project}', 'orders', 'orders', 'orders', 'aws', 'eu-west-1', '111122223333',
               'AWS::S3::Bucket', 'arn:aws:s3:::orders', '2026-12-01T07:00:00Z')"#,
    ])
    .await?;
    let hour = |number: i64| at("2026-12-01T08:00:00Z") + Duration::hours(number);
    assert_eq!(found_through(&h, first, hour(0)).await?, Some(hour(0)));

    // Its turn passed with nothing that let a scan in, and the next is a day later.
    h.run(&[r#"UPDATE "DataStore" SET "nextContentScanAt" = '2026-12-02T08:00:00Z'"#])
        .await?;
    assert_eq!(found_through(&h, first, hour(1)).await?, Some(hour(24)));
    assert_eq!(found_through(&h, second, hour(2)).await?, Some(hour(2)));

    // Read today, it waits for its next turn, whichever connection it is read through.
    h.run(&[
        r#"UPDATE "DataStore" SET "contentScannedAt" = '2026-12-01T10:00:00Z',
               "nextContentScanAt" = '2026-12-02T10:00:00Z'"#,
    ])
    .await?;
    for (through, now) in [(first, 3), (second, 4)] {
        assert_eq!(found_through(&h, through, hour(now)).await?, Some(hour(26)));
    }
    Ok(())
}
