//! `Rum:PublishSessionReplayBudgetMetrics` posts the session replay storage
//! budgets as Node's `SessionReplayBudgetMetrics` posted them: the project's
//! daily use and percent under every application that records, and an
//! application's monthly use and percent while it has a monthly budget, from
//! the counters the ingest gate charges in the server's cache - and nothing,
//! never 0, for a count it cannot read.

use crate::common::{
    clickhouse_with, deps, passed_deadline, run_job, unreachable_clickhouse, unreachable_pool,
    write_unchecked, AnyError, TestResult,
};
use chrono::{Duration, Utc};
use fred::interfaces::{ClientLike, KeysInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::testing::{each_server_cache, ValkeyAway};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_telemetry_jobs::rum::replay_budget_metrics::{
    daily_project_byte_key, monitor_metric_retention_days, monthly_application_byte_key,
    publish_all, PublishSessionReplayBudgetMetrics, PUBLISH_SESSION_REPLAY_BUDGET_METRICS,
};
use ou_telemetry_jobs::rum::tombstone::{
    erasure_user_keys_key, forget_erasure_user_keys, read_erasure_user_keys,
    remember_erasure_user_keys,
};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const MIB: i64 = 1024 * 1024;

/// The stores of a server whose cache is `cache`.
fn stores_on(pool: &PgPool, cache: Arc<dyn CacheBackend>) -> ExecutorDeps {
    let mut stores = deps(pool);
    stores.cache = cache;
    stores
}

async fn seed_project(pool: &PgPool, replay_allowed: bool) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug, "isSessionReplayAllowed")
               VALUES ('{id}', NOW(), NOW(), 1, 'Replays', 'replays-{}', {replay_allowed})"#,
            &id.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(id)
}

/// An application: recording or not, having recorded or not, with a
/// monthly budget or none.
async fn seed_application(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    enabled: bool,
    recorded: bool,
    monthly_budget_in_gb: Option<i32>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let short = &id.simple().to_string()[..8];
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "RumApplication" ("_id", version, "projectId", name, slug, "appIdentifier",
                 "isSessionReplayEnabled", "sessionReplayLastChunkReceivedAt", "sessionReplayMonthlyBudgetInGB")
               VALUES ('{id}', 1, '{project}', '{name}', '{name}-{short}', 'app-{short}', {enabled},
                 {}, {})"#,
            if recorded { "NOW()" } else { "NULL" },
            monthly_budget_in_gb.map_or_else(|| "NULL".to_string(), |gb| gb.to_string()),
        ),
    )
    .await?;
    Ok(id)
}

/// The rows posted for `project`.
async fn posted(ch: &ClickHouseClient, project: Uuid) -> Result<Vec<Value>, AnyError> {
    Ok(ch
        .query_json_rows(&format!(
            "SELECT name, attributes, toFloat64(value) AS value, toString(primaryEntityId) AS entity, primaryEntityType AS entityType FROM {}.MetricItemV3 WHERE projectId = '{project}' ORDER BY entity, name",
            ch.database()
        ))
        .await?)
}

#[tokio::test]
async fn the_replay_budgets_are_posted_from_the_ingest_counters() -> TestResult {
    for cache in each_server_cache().await? {
        the_budgets_are_posted_from(cache).await?;
    }
    Ok(())
}

async fn the_budgets_are_posted_from(cache: Arc<dyn CacheBackend>) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["MetricItemV3"]).await?);

    let project = seed_project(&pool, true).await?;
    let not_allowed = seed_project(&pool, false).await?;
    let budgeted = seed_application(&pool, project, "web", true, true, Some(1)).await?;
    let unbudgeted = seed_application(&pool, project, "admin", true, true, None).await?;
    // Never recorded, or recording off: not swept.
    seed_application(&pool, project, "quiet", true, false, Some(1)).await?;
    seed_application(&pool, project, "off", false, true, Some(1)).await?;
    // A project that may not record: read, never posted.
    let elsewhere = seed_application(&pool, not_allowed, "blocked", true, true, Some(1)).await?;

    // What the gate charged: half the project's daily GiB, a quarter of the
    // web application's monthly one.
    let now = Utc::now();
    let keys = [
        (daily_project_byte_key(project, now), 512 * MIB),
        (
            monthly_application_byte_key(project, budgeted, now),
            256 * MIB,
        ),
        (daily_project_byte_key(not_allowed, now), 100 * MIB),
        (
            monthly_application_byte_key(not_allowed, elsewhere, now),
            100 * MIB,
        ),
    ];
    for (key, bytes) in &keys {
        cache
            .set(key, bytes.to_string(), std::time::Duration::from_secs(600))
            .await?;
    }

    let outcome = async {
        let stores = stores_on(&pool, Arc::clone(&cache)).with_clickhouse(ch.clone());
        let job = PublishSessionReplayBudgetMetrics::new(stores);
        let ran = run_job(&job, PUBLISH_SESSION_REPLAY_BUDGET_METRICS, JobDeadline::none()).await??;
        assert_eq!(
            ran.summary,
            format!("{PUBLISH_SESSION_REPLAY_BUDGET_METRICS}: done, 6 row(s) for 3 application(s).")
        );
        assert_eq!(ran.records_processed, 6);

        let rows = posted(&ch, project).await?;
        let of = |application: Uuid, name: &str| -> Option<&Value> {
            rows.iter()
                .find(|row| row["entity"] == application.to_string() && row["name"] == name)
        };
        assert_eq!(rows.len(), 6, "{rows:#?}");
        for application in [budgeted, unbudgeted] {
            let daily = of(application, "oneuptime.rum.session.replay.budget.project.daily.used.bytes")
                .ok_or("the daily bytes")?;
            assert_eq!(daily["value"].as_f64(), Some((512 * MIB) as f64));
            assert_eq!(daily["entityType"], "RealUserMonitor");
            assert_eq!(daily["attributes"]["projectId"], project.to_string());
            assert!(daily["attributes"].get("rumApplicationId").is_none());
            let percent = of(application, "oneuptime.rum.session.replay.budget.project.daily.used.percent")
                .ok_or("the daily percent")?;
            assert_eq!(percent["value"].as_f64(), Some(50.0));
        }
        let monthly = of(budgeted, "oneuptime.rum.session.replay.budget.application.monthly.used.bytes")
            .ok_or("the monthly bytes")?;
        assert_eq!(monthly["value"].as_f64(), Some((256 * MIB) as f64));
        assert_eq!(monthly["attributes"]["rumApplicationId"], budgeted.to_string());
        assert_eq!(monthly["attributes"]["rumApplicationName"], "web");
        let monthly_percent = of(budgeted, "oneuptime.rum.session.replay.budget.application.monthly.used.percent")
            .ok_or("the monthly percent")?;
        assert_eq!(monthly_percent["value"].as_f64(), Some(25.0));
        assert!(of(unbudgeted, "oneuptime.rum.session.replay.budget.application.monthly.used.bytes").is_none());
        assert!(posted(&ch, not_allowed).await?.is_empty());

        // The names are in the project's metric catalog, with their units.
        let units: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "unit" FROM "MetricType" WHERE "projectId" = $1 ORDER BY "name""#,
        )
        .bind(project)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            units,
            [
                ("oneuptime.rum.session.replay.budget.application.monthly.used.bytes".to_string(), Some("By".to_string())),
                ("oneuptime.rum.session.replay.budget.application.monthly.used.percent".to_string(), Some("%".to_string())),
                ("oneuptime.rum.session.replay.budget.project.daily.used.bytes".to_string(), Some("By".to_string())),
                ("oneuptime.rum.session.replay.budget.project.daily.used.percent".to_string(), Some("%".to_string())),
            ]
        );

        // While Valkey does not answer the counts are unknown: nothing is posted, never 0.
        let stores = stores_on(&pool, Arc::new(ValkeyAway)).with_clickhouse(ch.clone());
        let unanswered = PublishSessionReplayBudgetMetrics::new(stores);
        let ran = run_job(&unanswered, PUBLISH_SESSION_REPLAY_BUDGET_METRICS, JobDeadline::none()).await??;
        assert_eq!(
            ran.summary,
            format!("{PUBLISH_SESSION_REPLAY_BUDGET_METRICS}: counters-unavailable, 0 row(s) for 3 application(s).")
        );
        assert_eq!(posted(&ch, project).await?.len(), 6);
        Ok::<(), AnyError>(())
    }
    .await;

    // The test's own counters, gone whatever it found.
    for (key, _) in &keys {
        cache.delete(key).await?;
    }
    outcome
}

#[tokio::test]
async fn replay_budget_metrics_handles_lock_lost_deadline_mismatch_and_store_errors() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let bad_pool = unreachable_pool()?;
    let bad_ch = unreachable_clickhouse()?;
    let now = Utc::now();

    // Missing ClickHouse returns HandlerError::Failed.
    let no_ch_job = PublishSessionReplayBudgetMetrics::new(deps(&pool));
    assert!(run_job(
        &no_ch_job,
        PUBLISH_SESSION_REPLAY_BUDGET_METRICS,
        JobDeadline::none()
    )
    .await?
    .is_err());

    // Unreachable PG falls back to default retention and stops with page-fetch-failed.
    assert_eq!(monitor_metric_retention_days(&bad_pool).await, 30);
    let bad_pg_deps = stores_on(&bad_pool, valkey.clone());
    let failed_pg = publish_all(&bad_pg_deps, &bad_ch, 1024.0, now, &|| true).await;
    assert_eq!(failed_pg.stop_reason, "page-fetch-failed");

    // Lock-lost and deadline stop reasons.
    let stores = stores_on(&pool, valkey.clone());
    let lock_lost = publish_all(&stores, &bad_ch, 1024.0, now, &|| false).await;
    assert_eq!(lock_lost.stop_reason, "lock-lost");
    let past_deadline =
        publish_all(&stores, &bad_ch, 1024.0, now - Duration::hours(2), &|| true).await;
    assert_eq!(past_deadline.stop_reason, "deadline");

    // Seed a GlobalConfig row with explicit retention days so the positive-days branch runs.
    write_unchecked(
        &pool,
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", version, "monitorMetricRetentionInDays")
           VALUES ('00000000-0000-0000-0000-000000000000', NOW(), NOW(), 1, 45)
           ON CONFLICT ("_id") DO UPDATE SET "monitorMetricRetentionInDays" = 45, "deletedAt" = NULL"#,
    )
    .await?;
    assert_eq!(monitor_metric_retention_days(&pool).await, 45);

    // Page containing only a disallowed project returns early (`applications.is_empty()`).
    let blocked_project = seed_project(&pool, false).await?;
    let _blocked_app =
        seed_application(&pool, blocked_project, "blocked", true, true, None).await?;
    let blocked_only = publish_all(&stores, &bad_ch, 1024.0, now, &|| true).await;
    assert_eq!(blocked_only.stop_reason, "done");
    assert_eq!(blocked_only.rows_written, 0);

    // Seed an allowed app with zero usage (hits `rows.is_empty()` early return), then mismatch +
    // ClickHouse failure, then WRONGTYPE Valkey counter failure (`counters-unavailable`), and
    // tombstone empty-member / WRONGTYPE paths.
    let project = seed_project(&pool, true).await?;
    let _app = seed_application(&pool, project, "web", true, true, Some(1)).await?;
    let zero_usage = publish_all(&stores, &bad_ch, 1024.0, now, &|| true).await;
    assert_eq!(zero_usage.stop_reason, "done");
    assert_eq!(zero_usage.rows_written, 0);

    let daily_key = daily_project_byte_key(project, now);
    let _: () = valkey
        .client()
        .set(&daily_key, "10000", None, None, false)
        .await?;
    let failed_ch = publish_all(&stores, &bad_ch, 100.0, now, &|| true).await;
    assert_eq!(failed_ch.pages_failed, 1);

    if let Some((_chdb, live_ch)) = clickhouse_with(&["MetricItemV3"]).await? {
        let mismatch_run = publish_all(&stores, &live_ch, 100.0, now, &|| true).await;
        assert!(mismatch_run.daily_limit_mismatch_suspected);
        assert!(mismatch_run.rows_written >= 2);
    }
    let _: i64 = valkey.client().del(&daily_key).await?;

    // WRONGTYPE key at `daily_key` causes `get` to return Err -> `counters-unavailable`.
    let _: i64 = valkey
        .client()
        .custom(
            CustomCommand::new_static("HSET", ClusterHash::FirstKey, false),
            vec![
                daily_key.clone(),
                "field".to_string(),
                "not-a-string".to_string(),
            ],
        )
        .await?;
    let wrongtype_run = publish_all(&stores, &bad_ch, 100.0, now, &|| true).await;
    let _: i64 = valkey.client().del(&daily_key).await?;
    assert_eq!(wrongtype_run.stop_reason, "counters-unavailable");

    // Tombstone empty-member no-op and WRONGTYPE read error.
    let req_id = Uuid::new_v4().to_string();
    remember_erasure_user_keys(Some(&valkey), &req_id, &[]).await?;
    let user_keys_key = erasure_user_keys_key(&req_id);
    let _: () = valkey
        .client()
        .set(&user_keys_key, "wrongtype-string", None, None, false)
        .await?;
    assert!(read_erasure_user_keys(Some(&valkey), &req_id)
        .await
        .is_err());
    forget_erasure_user_keys(Some(&valkey), &req_id).await;
    let _: i64 = valkey.client().del(&user_keys_key).await?;

    // Passed deadline via execute stops cleanly.
    let job = PublishSessionReplayBudgetMetrics::new(stores.with_clickhouse(bad_ch));
    let ran = run_job(
        &job,
        PUBLISH_SESSION_REPLAY_BUDGET_METRICS,
        passed_deadline(),
    )
    .await??;
    assert!(ran.summary.contains("lock-lost"), "{}", ran.summary);
    Ok(())
}
