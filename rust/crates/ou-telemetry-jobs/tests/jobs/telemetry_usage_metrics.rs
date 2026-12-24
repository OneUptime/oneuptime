//! `TelemetryUsage:PublishTelemetryUsageMetrics` posts what each resource
//! sent as `oneuptime.telemetry.usage.bytes`, as Node's
//! `TelemetryUsageMetrics` posted it: a point per signal and resource of each
//! finished five-minute bucket the ingest counted, for the projects that
//! publish their usage, each bucket posted once.

use crate::common::{
    clickhouse_with, deps, run_job, unreachable_clickhouse, write_unchecked, AnyError, TestResult,
};
use chrono::{DateTime, Duration, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_telemetry::ingest_attribution::counter::{
    delete_usage, list_usage_projects, usage_bucket_id, usage_bucket_start,
};
use ou_telemetry::{BatchCount, BudgetSignal, PgValkeyBudgetGate};
use ou_telemetry_jobs::telemetry_usage::usage_metrics::{
    publish_all, PublishTelemetryUsageMetrics, PUBLISH_TELEMETRY_USAGE_METRICS,
};
use ou_workers::execution::JobDeadline;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

async fn seed_project(pool: &PgPool, publishes: bool) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug, "publishTelemetryUsageMetrics")
               VALUES ('{id}', NOW(), NOW(), 1, 'Usage', 'usage-{}', {publishes})"#,
            &id.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(id)
}

/// The project's service `checkout`, which the catalog links to the series.
async fn seed_service(pool: &PgPool, project: Uuid) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Service" ("_id", version, "projectId", name, slug)
               VALUES ('{id}', 1, '{project}', 'checkout', 'checkout-{}')"#,
            &id.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(id)
}

async fn set_publishes(pool: &PgPool, project: Uuid, publishes: bool) -> TestResult {
    sqlx::query(r#"UPDATE "Project" SET "publishTelemetryUsageMetrics" = $2 WHERE "_id" = $1"#)
        .bind(project)
        .bind(publishes)
        .execute(pool)
        .await?;
    Ok(())
}

/// Counts a batch of `project`'s at `at`, as the ingest counts one it stored:
/// each of `resources` its type, id, name and stored bytes.
async fn count_batch(
    gate: &PgValkeyBudgetGate,
    project: Uuid,
    signal: BudgetSignal,
    at: DateTime<Utc>,
    resources: &[(&str, Uuid, &str, u64)],
) -> TestResult {
    let mut attribution = gate
        .attribute_at(&project.to_string(), signal, &BatchCount::default(), at)
        .await
        .ok_or("the project publishes its usage")?;
    for (kind, id, name, bytes) in resources {
        let resource = attribution
            .admit_resource(&id.to_string(), kind, name, 1)
            .ok_or("no budget drops it")?;
        attribution.record_stored_bytes(resource, *bytes);
    }
    gate.settle_attribution_at(&attribution, at).await;
    Ok(())
}

/// The points posted for `project`, oldest first.
async fn posted(ch: &ClickHouseClient, project: Uuid) -> Result<Vec<Value>, AnyError> {
    Ok(ch
        .query_json_rows(&format!(
            "SELECT name, toString(time) AS at, toFloat64(value) AS bytes, toString(primaryEntityId) AS entity, primaryEntityType AS entityType, aggregationTemporality AS temporality, attributes, toString(retentionDate) AS until FROM {}.MetricItemV3 WHERE projectId = '{project}' ORDER BY time, bytes",
            ch.database()
        ))
        .await?)
}

#[tokio::test]
async fn each_finished_bucket_is_posted_once_for_the_projects_that_publish_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["MetricItemV3"]).await?);
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let client = valkey.client().clone();

    let project = seed_project(&pool, true).await?;
    let stopped = seed_project(&pool, true).await?;
    let service = seed_service(&pool, project).await?;
    let host = Uuid::new_v4();
    let gate = PgValkeyBudgetGate::new(pool.clone(), Some(client.clone()));

    // Two finished buckets, the older first, and the one still counting.
    let now = Utc::now();
    let earlier = now - Duration::minutes(10);
    let earliest = now - Duration::minutes(50);
    count_batch(
        &gate,
        project,
        BudgetSignal::Logs,
        earliest,
        &[("OpenTelemetry", service, "checkout", 1_000)],
    )
    .await?;
    for bytes in [300, 200] {
        count_batch(
            &gate,
            project,
            BudgetSignal::Traces,
            earlier,
            &[
                ("OpenTelemetry", service, "checkout", bytes),
                ("Host", host, "host/web-1", 7),
                ("Unknown", project, "Unknown Service", 2),
            ],
        )
        .await?;
    }
    count_batch(
        &gate,
        project,
        BudgetSignal::Logs,
        now,
        &[("OpenTelemetry", service, "checkout", 9)],
    )
    .await?;
    // One that stopped publishing since.
    count_batch(
        &gate,
        stopped,
        BudgetSignal::Logs,
        earlier,
        &[("Host", host, "host/web-2", 5)],
    )
    .await?;
    set_publishes(&pool, stopped, false).await?;

    let outcome = async {
        let stores = deps(&pool)
            .with_clickhouse(ch.clone())
            .with_valkey(Arc::clone(&valkey));
        // At the test's own time, so no bucket ends while it runs.
        let swept = publish_all(&stores, &ch, now, &|| true).await?;
        assert_eq!((swept.stop_reason, swept.pages_failed), ("done", 0));

        let rows = posted(&ch, project).await?;
        let seen: Vec<(String, f64, String, String)> = rows
            .iter()
            .map(|row| {
                (
                    row["at"].as_str().unwrap_or_default()[..16].to_string(),
                    row["bytes"].as_f64().unwrap_or_default(),
                    row["attributes"]["signal"].as_str().unwrap_or_default().to_string(),
                    row["attributes"]["resourceName"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        let started = |at| {
            usage_bucket_start(usage_bucket_id(at))
                .format("%Y-%m-%d %H:%M")
                .to_string()
        };
        // A bucket's batches are added up; the one still counting waits.
        assert_eq!(
            seen,
            [
                (started(earliest), 1_000.0, "logs".to_string(), "checkout".to_string()),
                (started(earlier), 4.0, "traces".to_string(), "Unknown Service".to_string()),
                (started(earlier), 14.0, "traces".to_string(), "host/web-1".to_string()),
                (started(earlier), 500.0, "traces".to_string(), "checkout".to_string()),
            ],
            "{rows:#?}"
        );
        for row in &rows {
            assert_eq!(row["name"], "oneuptime.telemetry.usage.bytes");
            assert_eq!(row["temporality"], "Delta");
        }
        // Each point is its resource's own, so whoever may read the resource reads it.
        assert_eq!(rows[0]["entity"], service.to_string());
        assert_eq!(rows[0]["entityType"], "OpenTelemetry");
        assert_eq!(rows[0]["attributes"]["oneuptime.service.name"], "checkout");
        assert_eq!(rows[1]["entity"], project.to_string());
        assert_eq!(rows[1]["entityType"], "Unknown");
        assert_eq!(rows[2]["entityType"], "Host");
        assert!(posted(&ch, stopped).await?.is_empty());

        // The name is in the project's metric catalog, with its unit.
        let catalog: Vec<(String, Option<String>)> =
            sqlx::query_as(r#"SELECT "name", "unit" FROM "MetricType" WHERE "projectId" = $1"#)
                .bind(project)
                .fetch_all(&pool)
                .await?;
        assert_eq!(
            catalog,
            [("oneuptime.telemetry.usage.bytes".to_string(), Some("By".to_string()))]
        );

        // Posted once: both projects' finished buckets are forgotten.
        for at in [earliest, earlier] {
            let counting = list_usage_projects(&client, usage_bucket_id(at)).await?;
            for id in [project, stopped] {
                assert!(!counting.contains(&id.to_string()), "{counting:?}");
            }
        }
        publish_all(&stores, &ch, now, &|| true).await?;
        assert_eq!(posted(&ch, project).await?.len(), 4);

        // A sweep whose run ended posts nothing more, and forgets nothing.
        let ended = publish_all(&stores, &ch, now + Duration::minutes(5), &|| false).await?;
        assert_eq!((ended.stop_reason, ended.rows_written), ("deadline", 0));
        let counting = list_usage_projects(&client, usage_bucket_id(now)).await?;
        assert!(counting.contains(&project.to_string()));

        // Without Valkey the counts are unknown: nothing is posted, never 0.
        let without_valkey = PublishTelemetryUsageMetrics::new(deps(&pool).with_clickhouse(ch.clone()));
        let ran = run_job(&without_valkey, PUBLISH_TELEMETRY_USAGE_METRICS, JobDeadline::none())
            .await??;
        assert_eq!(
            ran.summary,
            format!("{PUBLISH_TELEMETRY_USAGE_METRICS}: counters-unavailable, 0 row(s) for 0 project(s) in 0 bucket(s).")
        );
        Ok::<(), AnyError>(())
    }
    .await;

    // The test's own counters, gone whatever it found.
    for at in [earliest, earlier, now, now + Duration::minutes(5)] {
        delete_usage(
            &client,
            usage_bucket_id(at),
            &[project.to_string(), stopped.to_string()],
        )
        .await?;
    }
    outcome
}

#[tokio::test]
async fn telemetry_usage_metrics_fails_without_clickhouse_and_counts_failed_pages() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let no_ch = PublishTelemetryUsageMetrics::new(deps(&pool));
    assert!(
        run_job(&no_ch, PUBLISH_TELEMETRY_USAGE_METRICS, JobDeadline::none())
            .await?
            .is_err()
    );

    let project = seed_project(&pool, true).await?;
    let service = seed_service(&pool, project).await?;
    let bad_ch = unreachable_clickhouse()?;
    // On a day of its own: a sweep reads what all projects counted in Valkey, and forgets the
    // counts of those its PostgreSQL does not know. The other test's would forget these.
    let now = Utc::now() + Duration::days(1 + i64::from(project.as_bytes()[0]));
    let buckets = [
        now - Duration::minutes(10),
        now - Duration::minutes(15),
        now - Duration::minutes(20),
    ];
    let gate = PgValkeyBudgetGate::new(pool.clone(), Some(valkey.client().clone()));
    for bucket_time in buckets {
        count_batch(
            &gate,
            project,
            BudgetSignal::Logs,
            bucket_time,
            &[("OpenTelemetry", service, "checkout", 256)],
        )
        .await?;
    }

    let stores = deps(&pool).with_valkey(Arc::clone(&valkey));
    let summary = publish_all(&stores, &bad_ch, now, &|| true).await?;
    for bucket_time in buckets {
        delete_usage(
            valkey.client(),
            usage_bucket_id(bucket_time),
            &[project.to_string()],
        )
        .await?;
    }
    assert_eq!(summary.stop_reason, "too-many-failed-pages");
    assert_eq!(summary.pages_failed, 3);
    Ok(())
}
