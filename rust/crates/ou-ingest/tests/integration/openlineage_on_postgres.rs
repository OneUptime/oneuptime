//! OpenLineage events on PostgreSQL: which column feeds which, every table of a large job, and
//! an event that cannot be recorded beside those that can.

use crate::production_stores::{insert_project, insert_watched_store, own_cache};
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::testing::ToldWorkflows;
use ou_ingest::auth::{
    BasicJwtOidcVerifier, InMemoryTelemetryKeyStore, MemoryIngestBuffer, SheddingController,
    TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::secondary;
use ou_ingest::secondary_stores::PIPELINE_RUN_FAILED_METRIC;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const KEY: &str = "openlineage-secret";
const DATABASE: &str = "postgres://shop-db:5432";

/// A server whose key belongs to `project`, and what it writes to ClickHouse.
fn server(pool: &PgPool, project: Uuid) -> (Router, Arc<MemoryIngestBuffer>) {
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project.to_string(),
        KEY,
    ));
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let app = secondary::router(TelemetryState::postgres(
        keys,
        Arc::clone(&buffer) as Arc<dyn ou_db_ch::wal::IngestBuffer>,
        pool.clone(),
        own_cache(),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    ));
    (app, buffer)
}

async fn send(
    app: &Router,
    events: &Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
    let answer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/openlineage/api/v1/lineage")
                .header("x-oneuptime-token", KEY)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(events.to_string()))?,
        )
        .await?;
    let status = answer.status();
    let body = to_bytes(answer.into_body(), 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

/// An event of the run `run` of `job`, `seconds_ago`.
fn event(job: &str, kind: &str, run: Uuid, seconds_ago: i64) -> Value {
    json!({
        "eventType": kind,
        "eventTime": (Utc::now() - ChronoDuration::seconds(seconds_ago)).to_rfc3339(),
        "run": { "runId": run.to_string() },
        "job": { "namespace": "airflow://prod", "name": job }
    })
}

#[tokio::test]
async fn an_event_s_columns_and_every_table_that_it_names_are_on_the_lineage_map() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, false).await?;
    let names: Vec<String> = (0..60).map(|index| format!("source_{index:02}")).collect();
    let mut tables: Vec<(&str, &str, Option<&str>)> = vec![("public", "orders", None)];
    tables.extend(names.iter().map(|name| ("public", name.as_str(), None)));
    let watched = insert_watched_store(
        &pool,
        project,
        "Shop",
        "PostgreSQL",
        json!({ "databaseName": "shop", "host": "shop-db", "port": 5432 }),
        &tables,
    )
    .await?;
    let (orders, first_source) = (watched[0], watched[1]);
    let (app, _) = server(&pool, project);
    let dataset =
        |table: &str| json!({ "namespace": DATABASE, "name": format!("shop.public.{table}") });
    let fed_by = |table: &str, column: &str| json!({ "namespace": DATABASE, "name": format!("shop.public.{table}"), "field": column });
    let run = Uuid::new_v4();
    let mut started = event("load_orders", "START", run, 60);
    started["inputs"] = names.iter().map(|name| dataset(name)).collect();
    started["outputs"] = json!([dataset("orders")]);
    started["outputs"][0]["facets"] = json!({ "columnLineage": { "fields": {
        "customer": { "inputFields": [
            fed_by("source_00", "name"),
            fed_by("source_00", "id"),
            fed_by("orders", "customer"),
            fed_by("not_watched", "name")
        ] }
    } } });
    let (status, answer) = send(&app, &started).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({ "accepted": 1 })));

    let edges: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "DataAssetLineage"
           WHERE "projectId" = $1 AND "downstreamDataAssetId" = $2"#,
    )
    .bind(project)
    .bind(orders)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        edges, 61,
        "each table that was read, and the job that wrote"
    );
    let columns_kept = || async {
        sqlx::query_as::<_, (Option<Value>, i32)>(
            r#"SELECT "columnMappings", "version" FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "downstreamDataAssetId" = $2
                 AND "upstreamDataAssetId" = $3"#,
        )
        .bind(project)
        .bind(orders)
        .bind(first_source)
        .fetch_one(&pool)
        .await
    };
    let pair = |from: &str, to: &str| json!({ "upstreamColumn": from, "downstreamColumn": to });
    let first = json!([pair("id", "customer"), pair("name", "customer")]);
    assert_eq!(columns_kept().await?, (Some(first.clone()), 1));

    // An event that says nothing of columns takes none away, and one that names another adds it.
    let mut ended = event("load_orders", "COMPLETE", run, 30);
    ended["inputs"] = json!([dataset("source_00")]);
    ended["outputs"] = json!([dataset("orders")]);
    assert_eq!(send(&app, &ended).await?.0, StatusCode::OK);
    assert_eq!(columns_kept().await?, (Some(first), 1));
    ended["outputs"][0]["facets"] = json!({ "columnLineage": { "fields": {
        "total": { "inputFields": [fed_by("source_00", "amount")] }
    } } });
    assert_eq!(send(&app, &ended).await?.0, StatusCode::OK);
    let both = json!([
        pair("amount", "total"),
        pair("id", "customer"),
        pair("name", "customer")
    ]);
    assert_eq!(columns_kept().await?, (Some(both), 2));
    Ok(())
}

/// The jobs of a project and how often each ran.
async fn runs(pool: &PgPool, project: Uuid) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT job."jobName", count(run."_id") FROM "DataPipeline" job
           LEFT JOIN "DataPipelineRun" run ON run."dataPipelineId" = job."_id"
           WHERE job."projectId" = $1 GROUP BY job."jobName" ORDER BY job."jobName""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn an_event_that_cannot_be_recorded_costs_only_itself() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, false).await?;
    let (app, buffer) = server(&pool, project);
    // The database refuses the one job, and cannot be asked when the other comes.
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_jobs() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             IF NEW."jobName" = 'refused' THEN
               RAISE EXCEPTION 'refused' USING ERRCODE = '23514';
             ELSIF NEW."jobName" = 'not_now' THEN
               RAISE EXCEPTION 'not now' USING ERRCODE = '57P03';
             END IF;
             RETURN NEW;
           END $$;
           CREATE TRIGGER refuse_jobs BEFORE INSERT ON "DataPipeline"
             FOR EACH ROW EXECUTE FUNCTION refuse_jobs();"#,
    )
    .execute(&pool)
    .await?;

    let mut failed = event("a_failed", "FAIL", Uuid::new_v4(), 50);
    failed["run"]["facets"] = json!({ "errorMessage": { "message": "bad byte \u{0}here" } });
    let (status, answer) = send(
        &app,
        &json!([
            failed,
            event("refused", "START", Uuid::new_v4(), 40),
            event("z_last", "COMPLETE", Uuid::new_v4(), 30)
        ]),
    )
    .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({ "accepted": 2 })));
    let named = |job: &str| (job.to_string(), 1_i64);
    assert_eq!(
        runs(&pool, project).await?,
        [named("a_failed"), named("z_last")]
    );
    let error: String = sqlx::query_scalar(
        r#"SELECT "errorMessage" FROM "DataPipelineRun" WHERE "state" = 'FAIL'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(error, "bad byte here");

    // While the database cannot be asked the sender is told to try again, and what the runs that
    // are recorded already came to is written, once.
    let failures = || {
        let rows = buffer.rows_for_table("MetricItemV3");
        rows.iter()
            .filter(|row| row["name"] == PIPELINE_RUN_FAILED_METRIC)
            .count()
    };
    let before = failures();
    let again = json!([
        event("b_failed", "FAIL", Uuid::new_v4(), 20),
        event("not_now", "START", Uuid::new_v4(), 10),
        event("y_later", "START", Uuid::new_v4(), 5)
    ]);
    assert_eq!(
        send(&app, &again).await?.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(failures(), before + 1);
    sqlx::raw_sql(r#"DROP TRIGGER refuse_jobs ON "DataPipeline""#)
        .execute(&pool)
        .await?;
    let (status, answer) = send(&app, &again).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({ "accepted": 3 })));
    assert_eq!(failures(), before + 1);
    let jobs = ["a_failed", "b_failed", "not_now", "y_later", "z_last"];
    assert_eq!(runs(&pool, project).await?, jobs.map(named));
    Ok(())
}

/// Every run takes its pipeline from running to complete, which starts only a workflow that
/// watches the state. That a run ends in another way than the one before it is news, and so is
/// that one lifts the circuit breaker's stop.
#[tokio::test]
async fn a_pipeline_s_workflows_hear_of_a_run_that_ends_otherwise() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, false).await?;
    let (app, _) = server(&pool, project);
    let told = ToldWorkflows::install(&pool);
    let run = async |ends: &str, minutes_ago: i64| -> TestResult {
        let id = Uuid::new_v4();
        for (kind, seconds_ago) in [("START", minutes_ago * 60), (ends, minutes_ago * 60 - 30)] {
            let (status, answer) = send(&app, &event("load_orders", kind, id, seconds_ago)).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        Ok(())
    };
    for (ends, minutes_ago) in [
        ("COMPLETE", 60),
        ("COMPLETE", 50),
        ("FAIL", 40),
        ("ABORT", 30),
        ("COMPLETE", 20),
    ] {
        run(ends, minutes_ago).await?;
    }
    let news = told.news("DataPipeline");
    let ended: Vec<&Value> = news.iter().map(|(_, new)| &new["lastRunState"]).collect();
    assert_eq!(ended, ["FAIL", "COMPLETE"], "{news:?}");
    let states = (told.columns_updated("DataPipeline").iter())
        .filter(|column| *column == "lastRunState")
        .count();
    assert_eq!(states, 10, "as each run starts, and as it ends");

    let stop = r#"UPDATE "DataPipeline"
                  SET "circuitBreakerStoppedAt" = now() - interval '10 minutes'"#;
    sqlx::query(stop).execute(&pool).await?;
    run("COMPLETE", 5).await?;
    let news = told.news("DataPipeline").split_off(2);
    assert_eq!(news.len(), 1, "{news:?}");
    assert_eq!(news[0].1.get("circuitBreakerStoppedAt"), Some(&Value::Null));
    Ok(())
}

#[tokio::test]
async fn the_first_events_of_a_job_that_come_at_once_are_all_recorded() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, false).await?;
    let (app, _) = server(&pool, project);
    let shared = Uuid::new_v4();
    let events: Vec<Value> = (0..8)
        .map(|index| {
            let run = if index < 4 { shared } else { Uuid::new_v4() };
            event("new_job", "START", run, 10)
        })
        .collect();
    let answers = futures::future::join_all(events.iter().map(|event| send(&app, event))).await;
    for answer in answers {
        assert_eq!(answer?, (StatusCode::OK, json!({ "accepted": 1 })));
    }
    assert_eq!(runs(&pool, project).await?, [("new_job".to_string(), 5)]);
    Ok(())
}

/// Regression for #21762: OpenLineage START/COMPLETE events whose `eventTime` and
/// `nominalStartTime` omit a timezone (e.g. Python naive `isoformat()`) are parsed as UTC so
/// the run retains its start time, duration, and scheduled time instead of collapsing to arrival.
#[tokio::test]
async fn openlineage_run_without_timezone_keeps_event_time_duration_and_schedule() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, false).await?;
    let (app, _) = server(&pool, project);

    let now = Utc::now();
    let started_expected = now - ChronoDuration::hours(5);
    let completed_expected = started_expected + ChronoDuration::minutes(42);
    let scheduled_expected = started_expected - ChronoDuration::minutes(5);
    let fmt_naive = |dt: DateTime<Utc>| dt.format("%Y-%m-%dT%H:%M:%S%.3f").to_string();

    let run_id = Uuid::new_v4();
    let payload = json!([
        {
            "eventType": "START",
            "eventTime": fmt_naive(started_expected),
            "run": {
                "runId": run_id.to_string(),
                "facets": {
                    "nominalTime": {
                        "nominalStartTime": fmt_naive(scheduled_expected),
                    }
                }
            },
            "job": { "namespace": "airflow://prod", "name": "naive_tz_job" }
        },
        {
            "eventType": "COMPLETE",
            "eventTime": fmt_naive(completed_expected),
            "run": { "runId": run_id.to_string() },
            "job": { "namespace": "airflow://prod", "name": "naive_tz_job" }
        }
    ]);
    let (status, answer) = send(&app, &payload).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({ "accepted": 2 })));

    type PipelineRunTimes = (
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        Option<i32>,
        Option<DateTime<Utc>>,
    );
    let row: PipelineRunTimes = sqlx::query_as(
        r#"SELECT "startedAt", "endedAt", "durationInSeconds", "scheduledAt"
           FROM "DataPipelineRun"
           WHERE "projectId" = $1 AND "runId" = $2"#,
    )
    .bind(project)
    .bind(run_id.to_string())
    .fetch_one(&pool)
    .await?;

    let (started, completed, duration_secs, scheduled) = row;
    let started = started.ok_or("startedAt missing")?;
    let completed = completed.ok_or("completedAt missing")?;
    let scheduled = scheduled.ok_or("scheduledAt missing for naive nominalStartTime")?;
    assert!((started - started_expected).num_seconds().abs() <= 1);
    assert!((completed - completed_expected).num_seconds().abs() <= 1);
    assert!((scheduled - scheduled_expected).num_seconds().abs() <= 1);
    assert_eq!(duration_secs, Some(42 * 60));
    Ok(())
}
