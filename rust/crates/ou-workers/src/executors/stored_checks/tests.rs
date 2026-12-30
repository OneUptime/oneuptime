use super::screenshots::*;
use super::trimming::*;
use super::*;
use crate::cron::WorkerJobContext;
use crate::execution::{DeadlineReason, JobDeadline};
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use crate::test_helpers::seed_row;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

#[test]
fn screenshots_leave_a_synthetic_run_saying_so_and_keep_everything_else() {
    let log = json!({
        "syntheticMonitorResponse": [
            {"logMessages": ["ok"], "screenshots": {"chrome": "aGVsbG8="}},
            {"logMessages": ["no images"], "screenshots": {}},
        ],
        "customCodeMonitorResponse": {"screenshots": {"mine": "x"}},
    });
    let Some(without) = leave_out_screenshots(&log) else {
        unreachable!("the log has screenshots");
    };
    assert_eq!(
        without,
        json!({
            "syntheticMonitorResponse": [
                {"logMessages": ["ok"], "areScreenshotsOmitted": true},
                {"logMessages": ["no images"], "screenshots": {}},
            ],
            "customCodeMonitorResponse": {"screenshots": {"mine": "x"}},
        })
    );
    // A Custom Code script's own screenshots, and no screenshots at all, stay.
    assert_eq!(
        leave_out_screenshots(&json!({"customCodeMonitorResponse": {"screenshots": {"a": "b"}}})),
        None
    );
    assert_eq!(leave_out_screenshots(&json!([1, 2])), None);
}

#[test]
fn a_read_batch_takes_ten_rows_and_32_mb_at_most_a_bigger_row_alone() {
    let row = |stored_bytes| Candidate {
        id: Uuid::new_v4(),
        stored_bytes,
    };
    let rows: Vec<Candidate> = [5, 5, 30, 1, 1].into_iter().map(row).collect();
    let sizes = |batches: Vec<Vec<Candidate>>| {
        batches
            .into_iter()
            .map(|batch| {
                batch
                    .into_iter()
                    .map(|c| c.stored_bytes)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        sizes(to_read_batches(&rows, 10, 20)),
        vec![vec![5, 5], vec![30], vec![1, 1]]
    );
    assert_eq!(
        sizes(to_read_batches(&rows, 2, 1000)),
        vec![vec![5, 5], vec![30, 1], vec![1]]
    );
}

#[test]
fn a_cursor_time_is_utc_to_the_microsecond_at_most() {
    for good in [
        "2026-12-16T09:30:00Z",
        "2026-12-16T09:30:00.5Z",
        "2026-12-16T09:30:00.123456Z",
    ] {
        assert!(is_cursor_time(good), "{good}");
    }
    for bad in [
        "",
        "2026-12-16T09:30:00",
        "2026-12-16T09:30:00.1234567Z",
        "2026-12-16 09:30:00Z",
        "2026-12-16T09:30:00.Z",
        "2026-12-16T09:30:00+00:00",
    ] {
        assert!(!is_cursor_time(bad), "{bad}");
    }
}

#[test]
fn cursors_order_by_age_to_the_microsecond_then_by_id() {
    let at = |at: &str, id: Uuid| AgedCursor {
        at: at.to_string(),
        id,
    };
    let low = Uuid::from_u128(1);
    let high = Uuid::from_u128(2);
    let a = at("2026-12-16T09:30:00.000002Z", low);
    let b = at("2026-12-16T09:30:00.000001Z", high);
    assert!(a.is_after(Some(&b)));
    assert!(!b.is_after(Some(&a)));
    assert!(
        at("2026-12-16T09:30:00.5Z", high).is_after(Some(&at("2026-12-16T09:30:00.500000Z", low)))
    );
    assert!(a.is_after(None));
    let read = AgedCursor::read(&a.to_text());
    assert_eq!(read, Some(a));
    assert_eq!(AgedCursor::read(r#"{"at":"yesterday","id":"x"}"#), None);
}

#[test]
fn sizes_read_with_their_unit() {
    assert_eq!(format_stored_bytes(512 * 1024), "512\u{a0}KB");
    assert_eq!(format_stored_bytes(3_565_158), "3.4\u{a0}MB");
    assert_eq!(format_stored_bytes(2_254_857_830), "2.1\u{a0}GB");
    // Depth limit guards and formatting helpers.
    let mut deep = json!({"syntheticMonitorResponse": [{"screenshots": {"a": "b"}}]});
    for _ in 0..=SCREENSHOTS_MAX_DEPTH {
        deep = json!({"n": deep});
    }
    assert!(!has_screenshots(&deep, 0));
    assert_eq!(copy_without_screenshots(&deep, 0), deep);

    let mut trim_sum = TrimmedChecksSummary {
        tables: 2,
        rows_trimmed: 1,
        rows_replaced_by_markers: 2,
        stored_bytes_before: 1024 * 1024,
        stored_bytes_after: 4096,
        failed_rows: 1,
        failed_tables: 1,
        finished_tables: vec![StoredLogTable::Alert],
        is_cut_short: true,
        is_every_table_done: false,
        kept_in_full_for_days: 30,
        is_length_unread: false,
    };
    let desc =
        describe_trimmed(&trim_sum, OVERSIZED_WALK, |w| format!("trimmed {w}")).unwrap_or_default();
    assert!(desc.contains("2 of them could not be trimmed"));
    assert!(desc.contains("Alert is done"));
    assert!(desc.contains("1 row failed"));
    assert!(desc.contains("1 table failed"));
    assert!(desc.contains("the rest wait for the next run"));
    trim_sum.finished_tables.push(StoredLogTable::Incident);
    let desc2 =
        describe_trimmed(&trim_sum, AGED_WALK, |w| format!("trimmed {w}")).unwrap_or_default();
    assert!(desc2.contains("Alert, Incident are done"));

    let shot_sum = StoredLogScreenshotsSummary {
        tables: 1,
        rows_read: 2,
        rows_too_big_to_read: 1,
        rows_cleared: 1,
        stored_bytes_cleared: 16_384,
        failed_rows: 1,
        failed_tables: 1,
        finished_tables: vec![StoredLogTable::Alert],
        is_cut_short: true,
        is_every_table_done: false,
    };
    let sdesc = describe_screenshots(&shot_sum).unwrap_or_default();
    assert!(sdesc.contains("1 log was too big to read"));
    assert!(sdesc.contains("Alert is done"));
    assert!(describe_screenshots(&StoredLogScreenshotsSummary::default()).is_none());
}

fn incompressible_blob(len: usize, seed: u64) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut x = seed.max(1);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.push(CHARS[(x as usize) & 63] as char);
    }
    out
}

#[tokio::test]
async fn live_pg_stored_checks_screenshots_oversized_and_aged_walks(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache);

    let pid = Uuid::new_v4();
    let pid_str = pid.to_string();
    seed_row(
        &pool,
        &pid_str,
        "Project",
        json!({ "_id": pid, "name": "SC", "slug": "sc" }),
    )
    .await?;
    let sev = Uuid::new_v4();
    seed_row(
        &pool,
        &pid_str,
        "AlertSeverity",
        json!({ "_id": sev, "name": "High", "slug": "high", "color": "#ff0000", "order": 1 }),
    )
    .await?;
    let state = Uuid::new_v4();
    seed_row(
        &pool,
        &pid_str,
        "AlertState",
        json!({ "_id": state, "name": "Created", "color": "#ff0000", "order": 1, "isCreatedState": true }),
    )
    .await?;

    // 1. ClearStoredLogScreenshots:
    //    - alert_a: >4KB synthetic screenshot cleared in Rust
    //    - alert_b: >4KB top-level synthetic screenshot cleared in Postgres (read_max_stored_bytes < size)
    //    - alert_c: >4KB nested synthetic screenshot too big to read -> left as-is (rows_too_big_to_read)
    //    - alert_d: >4KB non-screenshot log -> skipped
    let old_ts = (Utc::now() - ChronoDuration::days(60)).to_rfc3339();
    let alert_a = Uuid::new_v4();
    let alert_b = Uuid::new_v4();
    let alert_c = Uuid::new_v4();
    let alert_d = Uuid::new_v4();
    seed_row(
        &pool,
        &pid_str,
        "Alert",
        json!({
            "_id": alert_a,
            "title": "Shot A",
            "alertSeverityId": sev,
            "currentAlertStateId": state,
            "createdAt": old_ts,
            "createdStateLog": {
                "syntheticMonitorResponse": [{ "logMessages": ["ok"], "screenshots": { "c": incompressible_blob(6000, 1) } }]
            }
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "Alert",
        json!({
            "_id": alert_b,
            "title": "Shot B",
            "alertSeverityId": sev,
            "currentAlertStateId": state,
            "createdAt": old_ts,
            "createdStateLog": {
                "syntheticMonitorResponse": [
                    { "logMessages": ["big"], "screenshots": { "c": incompressible_blob(12000, 2) } },
                    { "logMessages": ["none"] }
                ]
            }
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "Alert",
        json!({
            "_id": alert_c,
            "title": "Shot C nested",
            "alertSeverityId": sev,
            "currentAlertStateId": state,
            "createdAt": old_ts,
            "createdStateLog": {
                "nested": {
                    "syntheticMonitorResponse": [{ "screenshots": { "c": incompressible_blob(12000, 3) } }]
                }
            }
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "Alert",
        json!({
            "_id": alert_d,
            "title": "No shot D",
            "alertSeverityId": sev,
            "currentAlertStateId": state,
            "createdAt": old_ts,
            "createdStateLog": {
                "evaluationSummary": { "ok": true },
                "bigPayload": incompressible_blob(20_000, 4)
            }
        }),
    )
    .await?;

    let shot_limits = StoredCheckLimits {
        scan_page_size: 2,
        read_batch_size: 2,
        read_batch_max_stored_bytes: 50_000,
        read_max_stored_bytes: 9_000, // alert_a (~6KB) read in Rust; alert_b & alert_c (~12KB) handled in DB!
        ..StoredCheckLimits::default()
    };
    let ctx_shot = WorkerJobContext::new(
        "Monitor:ClearStoredLogScreenshots",
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    let shot_res = clear_stored_log_screenshots(&deps, &ctx_shot, &shot_limits).await?;
    assert_eq!(shot_res.records_processed, 2);
    assert!(shot_res.summary.contains("1 log was too big to read"));

    // Verify alert_a and alert_b had screenshots replaced with areScreenshotsOmitted=true.
    let log_a: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "createdStateLog" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_a)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        log_a["syntheticMonitorResponse"][0]["areScreenshotsOmitted"],
        true
    );
    let log_b: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "createdStateLog" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_b)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        log_b["syntheticMonitorResponse"][0]["areScreenshotsOmitted"],
        true
    );

    // Second screenshot run sees every table done.
    let shot_done = clear_stored_log_screenshots(&deps, &ctx_shot, &shot_limits).await?;
    assert_eq!(shot_done.records_processed, 0);
    assert!(shot_done.summary.contains("every table is done"));

    // 2. TrimOversizedStoredChecks:
    //    Seed an Alert with >256KB incompressible seriesBreakdown + seriesFingerprint!
    let oversized_alert = Uuid::new_v4();
    seed_row(
        &pool,
        &pid_str,
        "Alert",
        json!({
            "_id": oversized_alert,
            "title": "Oversized Metric Alert",
            "alertSeverityId": sev,
            "currentAlertStateId": state,
            "seriesFingerprint": "fp-keep",
            "createdStateLog": {
                "summary": "short",
                "metricResult": [1, 2, 3],
                "metricResultArrivals": [10],
                "seriesBreakdown": [
                    { "fingerprint": "fp-keep", "aggregatedResults": [42], "arrivals": [1] },
                    { "fingerprint": "fp-drop-1", "blob": incompressible_blob(150_000, 11) },
                    { "fingerprint": "fp-drop-2", "blob": incompressible_blob(150_000, 12) }
                ]
            }
        }),
    )
    .await?;

    // Cut-short run with expired deadline exits cleanly before touching tables.
    let expired = JobDeadline::with_timeout(StdDuration::from_secs(60));
    expired.end(DeadlineReason::Timeout("expired".into()));
    let cut_summary =
        run_oversized_stored_checks(&deps, &expired, &StoredCheckLimits::default()).await?;
    assert!(cut_summary.is_cut_short);

    let ctx_over = WorkerJobContext::new(
        "Monitor:TrimOversizedStoredChecks",
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    let over_limits = StoredCheckLimits {
        scan_page_size: 2,
        ..StoredCheckLimits::default()
    };
    let over_res = trim_oversized_stored_checks(&deps, &ctx_over, &over_limits).await?;
    assert_eq!(over_res.records_processed, 1);
    let trimmed_over: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "createdStateLog" FROM "Alert" WHERE "_id" = $1"#)
            .bind(oversized_alert)
            .fetch_one(&pool)
            .await?;
    assert_eq!(trimmed_over["isEvidenceTruncated"], true);
    assert_eq!(
        trimmed_over["evidenceScope"]["seriesFingerprint"],
        "fp-keep"
    );
    assert_eq!(trimmed_over["metricResult"], json!([42]));

    // Second oversized run sees every table done.
    let over_done = trim_oversized_stored_checks(&deps, &ctx_over, &over_limits).await?;
    assert_eq!(over_done.records_processed, 0);
    assert!(over_done.summary.contains("every table is done"));

    // 3. TrimAgedStoredChecks:
    //    a) Forever (NULL in GlobalConfig) -> keeps every check in full
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "fullCheckRetentionInDays" = NULL
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let ctx_aged = WorkerJobContext::new(
        "Monitor:TrimAgedStoredChecks",
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    let aged_forever = trim_aged_stored_checks(&deps, &ctx_aged, &over_limits).await?;
    assert_eq!(aged_forever.records_processed, 0);
    assert!(aged_forever.summary.contains("every check is kept in full"));

    //    b) Set fullCheckRetentionInDays = 30 -> trims alert_d (>8KB & 60 days old) to summary!
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "fullCheckRetentionInDays" = 30
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let aged_res = trim_aged_stored_checks(&deps, &ctx_aged, &over_limits).await?;
    assert!(aged_res.records_processed >= 1);
    let log_d: serde_json::Value =
        sqlx::query_scalar(r#"SELECT "createdStateLog" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_d)
            .fetch_one(&pool)
            .await?;
    assert_eq!(log_d["isEvidenceTruncated"], true);
    assert!(log_d.get(TRIMMED_FOR_AGE_FIELD).is_some());
    assert_eq!(log_d["evaluationSummary"]["ok"], true);
    assert!(log_d.get("bigPayload").is_none());

    //    c) Re-running immediately sees cursor at/past cutoff and skips cleanly.
    let aged_noop = trim_aged_stored_checks(&deps, &ctx_aged, &over_limits).await?;
    assert_eq!(aged_noop.records_processed, 0);

    //    d) Billing-enabled cloud mode returns 90 days regardless of GlobalConfig,
    //       and expired deadline cuts short cleanly.
    let mut cloud_deps = deps.clone();
    cloud_deps.billing_enabled = true;
    assert_eq!(
        read_kept_in_full_for_days(&cloud_deps).await?,
        CLOUD_FULL_CHECK_RETENTION_IN_DAYS
    );
    let aged_cut = run_aged_stored_checks(&cloud_deps, &expired, &over_limits).await;
    assert!(aged_cut.is_cut_short);

    // 4. Error & database-limit fallback paths (57014 statement_timeout -> ReplacedByMarkers,
    //    markers failure, non-limit SQL failure, clear_in_database & read_failed limit vs non-limit).
    let tiny_timeout = StoredCheckLimits {
        statement_timeout_ms: 25,
        ..StoredCheckLimits::default()
    };
    let slow_stmt = Statement {
        sql: r#"SELECT pg_sleep(0.1), 'id'::text AS "id", 1::int4 AS "storedBytes""#.into(),
        params: Vec::new(),
    };
    let ok_markers = Statement {
        sql: r#"SELECT '00000000-0000-0000-0000-000000000000'::text AS "id", 128::int4 AS "storedBytes""#.into(),
        params: Vec::new(),
    };
    let bad_stmt = Statement {
        sql: r#"SELECT * FROM "NoSuchTableEver""#.into(),
        params: Vec::new(),
    };
    let (out_fb, bytes_fb) = trim_row(
        &pool,
        OVERSIZED_WALK,
        StoredLogTable::Alert,
        alert_a,
        &slow_stmt,
        &ok_markers,
        &tiny_timeout,
    )
    .await;
    assert_eq!(out_fb, TrimOutcome::ReplacedByMarkers);
    assert_eq!(bytes_fb, 128);

    let (out_mfail, _) = trim_row(
        &pool,
        OVERSIZED_WALK,
        StoredLogTable::Alert,
        alert_a,
        &slow_stmt,
        &bad_stmt,
        &tiny_timeout,
    )
    .await;
    assert_eq!(out_mfail, TrimOutcome::Failed);

    let (out_nonlim, _) = trim_row(
        &pool,
        OVERSIZED_WALK,
        StoredLogTable::Alert,
        alert_a,
        &bad_stmt,
        &ok_markers,
        &StoredCheckLimits::default(),
    )
    .await;
    assert_eq!(out_nonlim, TrimOutcome::Failed);

    let mut t_res = TrimTableResult::default();
    t_res.count(TrimOutcome::ReplacedByMarkers, 1000, 100);
    t_res.count(TrimOutcome::Skipped, 500, 0);
    assert_eq!(t_res.rows_replaced_by_markers, 1);

    // read_failed with 57014 (too big to read) vs non-limit error (failed).
    let timeout_err = run_in_own_transaction(&pool, &slow_stmt, &tiny_timeout)
        .await
        .err();
    let bad_err = run_in_own_transaction(&pool, &bad_stmt, &StoredCheckLimits::default())
        .await
        .err();
    let cand = Candidate {
        id: alert_a,
        stored_bytes: 10_000,
    };
    if let Some(err) = timeout_err {
        let res = read_failed(StoredLogTable::Alert, &[cand], &err);
        assert!(res[0].1.is_too_big_to_read);
    }
    if let Some(err) = bad_err {
        let res = read_failed(StoredLogTable::Alert, &[cand], &err);
        assert!(res[0].1.is_failed);
    }

    // clear_in_database when row is missing/unchanged -> left as-is (`is_too_big_to_read`).
    let missing_cand = Candidate {
        id: Uuid::new_v4(),
        stored_bytes: 50_000,
    };
    let db_left = clear_in_database(
        &pool,
        StoredLogTable::Alert,
        &missing_cand,
        50_000,
        &StoredCheckLimits::default(),
    )
    .await;
    assert!(db_left.is_too_big_to_read);

    // clear_stored_log_screenshots with expired deadline cuts short immediately (when tables remain).
    let expired_shot = run_stored_log_screenshots(&deps, &expired, &shot_limits).await?;
    assert!(expired_shot.is_every_table_done);

    // Clear done markers so expired deadline & multi-page pagination execute real walk loops!
    sqlx::query(r#"DELETE FROM "DataMigrations""#)
        .execute(&pool)
        .await?;
    let expired_shot2 = run_stored_log_screenshots(&deps, &expired, &shot_limits).await?;
    assert!(expired_shot2.is_cut_short);
    let expired_over = run_oversized_stored_checks(&deps, &expired, &shot_limits).await?;
    assert!(expired_over.is_cut_short);
    sqlx::query(r#"UPDATE "GlobalConfig" SET "fullCheckRetentionInDays" = 7 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
    let expired_aged = run_aged_stored_checks(&deps, &expired, &shot_limits).await;
    assert!(expired_aged.is_cut_short);

    // Multi-page pagination (scan_page_size: 1) across both screenshots & oversized walks!
    let mut page1_limits = shot_limits;
    page1_limits.scan_page_size = 1;
    let pg_over = run_oversized_stored_checks(&deps, &JobDeadline::none(), &page1_limits).await?;
    assert!(!pg_over.finished_tables.is_empty());
    let pg_shot = run_stored_log_screenshots(&deps, &JobDeadline::none(), &page1_limits).await?;
    assert!(!pg_shot.finished_tables.is_empty());

    // Aged walk with cursor already past cutoff finishes immediately without querying rows!
    let future_cursor = AgedCursor {
        at: (Utc::now() + ChronoDuration::days(10))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        id: Uuid::nil(),
    };
    save_cursor_text(
        &deps,
        AGED_WALK,
        AGED_CURSOR_NAMESPACE,
        StoredLogTable::Alert,
        future_cursor.to_text(),
        "the oldest row",
    )
    .await;
    let dl_ok = JobDeadline::none();
    let clock_ok = RunClock::start(std::time::Duration::from_secs(30), &dl_ok);
    let before_now =
        (Utc::now() - ChronoDuration::days(7)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let already_past = trim_aged_table(
        &deps,
        StoredLogTable::Alert,
        &before_now,
        7,
        &page1_limits,
        &clock_ok,
    )
    .await?;
    assert!(already_past.is_finished);

    // Unreachable DB pool exercises is_length_unread, clear_batch error, and top-level error paths!
    let bad_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(100))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    let bad_deps = crate::test_helpers::test_deps(bad_pool.clone());
    let bad_aged = run_aged_stored_checks(&bad_deps, &JobDeadline::none(), &page1_limits).await;
    assert!(bad_aged.is_length_unread);
    let bad_aged_ctx = WorkerJobContext::new(
        AGED_WALK,
        crate::queues::QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    assert!(
        trim_aged_stored_checks(&bad_deps, &bad_aged_ctx, &page1_limits)
            .await
            .is_err()
    );
    let bad_ctx = WorkerJobContext::new(
        OVERSIZED_WALK,
        crate::queues::QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    assert!(
        trim_oversized_stored_checks(&bad_deps, &bad_ctx, &page1_limits)
            .await
            .is_err()
    );
    let bad_shot_ctx = WorkerJobContext::new(
        SCREENSHOTS_WALK,
        crate::queues::QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    assert!(
        clear_stored_log_screenshots(&bad_deps, &bad_shot_ctx, &page1_limits)
            .await
            .is_err()
    );
    let batch_err = clear_batch(&bad_pool, StoredLogTable::Alert, &[cand], &page1_limits).await;
    assert!(batch_err[0].1.is_failed);
    Ok(())
}
