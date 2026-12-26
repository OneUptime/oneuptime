//! What ClickHouse does not take is told all the same: what changed in a table, the value a check
//! read, a reconciliation that drifted and a pipeline's run that failed.

use crate::support::{
    at, data_asset, data_check, data_store, database, project, run, RecordingWriter, TestResult,
};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_database_agent::rows::CheckValue;
use ou_database_agent::work::{DatabaseAgentDataObservabilityPosture, DatabaseAgentEngine};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::check_ingest::{record_check_results, IngestStore};
use ou_domain_platform::data_observability::database_agents::{
    accept_result, read_table_health_snapshot, AgentCollectContext, AuthenticatedDatabaseAgent,
    DATABASE_SERVER_RESOURCE_TYPE,
};
use ou_domain_platform::data_observability::owed_metrics::{
    OwedMetrics, OwedOutcome, WRITE_OWED_METRICS_JOB,
};
use ou_domain_platform::data_observability::reconciliation_compare::compare_all_reconciliations;
use ou_domain_platform::data_observability::table_health::DataCheckRunResult;
use ou_domain_platform::data_observability::table_health_ingest::{
    record_snapshot, IngestContext, NoWatchedTableLimit,
};
use ou_domain_platform::data_observability::trace_job_discovery::{
    ingest_trace_job_events, TraceJobEvent,
};
use ou_jobs::PgJobQueue;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// A project with a database that is watched, and what records of it.
struct Watched {
    pool: PgPool,
    service: PgService,
    writer: RecordingWriter,
    project: Uuid,
    store: Uuid,
    /// The Database Agent that may read it.
    agent: AuthenticatedDatabaseAgent,
    _postgres: ou_testkit::TestPgDatabase,
}

/// Who reads the database.
#[derive(Debug, Clone, Copy)]
enum ReadBy {
    ThisServer,
    ItsAgent,
}

async fn watched() -> TestResult<Option<Watched>> {
    let Some((postgres, pool)) = database().await? else {
        return Ok(None);
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let [project_id, store_id, server_id] = [(); 3].map(|()| Uuid::new_v4());
    project(&pool, project_id).await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" (_id, version, "projectId", name, slug,
                                         "databaseIdentifier", "dbSystem")
           VALUES ($1, 1, $2, 'pg-1', 'pg-1', 'pg-1', 'postgresql')"#,
    )
    .bind(server_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    data_store(&pool, project_id, store_id).await?;
    sqlx::query(
        r#"UPDATE "DataStore" SET kind = 'PostgreSQL', "tableHealthDatabaseServerId" = $2
           WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .bind(server_id)
    .execute(&pool)
    .await?;
    Ok(Some(Watched {
        service: PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ),
        writer: RecordingWriter::default(),
        project: project_id,
        store: store_id,
        agent: AuthenticatedDatabaseAgent {
            id: Uuid::new_v4(),
            project_id,
            resource_id: Some(server_id),
            resource_type: DATABASE_SERVER_RESOURCE_TYPE.to_string(),
            posture: Some(DatabaseAgentDataObservabilityPosture {
                is_on: true,
                setting: None,
                off_reason: None,
                engine: Some(DatabaseAgentEngine::Postgresql),
                runs_checks: true,
                runs_custom_sql: false,
                work_version: 2,
            }),
        },
        pool,
        _postgres: postgres,
    }))
}

impl Watched {
    fn ingest_store(&self) -> IngestStore {
        IngestStore {
            id: self.store,
            project_id: self.project,
            name: "Shop database".to_string(),
            kind: "PostgreSQL".to_string(),
        }
    }

    fn clickhouse_refuses(&self, refuses: bool) {
        *self.writer.refused.lock() = if refuses { vec![self.project] } else { vec![] };
    }

    /// One collection of the table `orders`, as `read_by` reads it.
    async fn collect(&self, read_by: ReadBy, rows: u64, columns: &[&str]) -> TestResult {
        let columns: Vec<Value> = columns
            .iter()
            .enumerate()
            .map(|(position, name)| {
                json!({ "name": name, "dataType": "text", "isNullable": false, "position": position })
            })
            .collect();
        let snapshot = json!({
            "engine": "postgresql",
            "isComplete": true,
            "tables": [{
                "schema": "public",
                "name": "orders",
                "kind": "Table",
                "estimatedRows": rows,
                "columns": columns,
            }],
        });
        match read_by {
            ReadBy::ThisServer => {
                let mut snapshot =
                    read_table_health_snapshot(&snapshot, Utc::now()).ok_or("no snapshot")?;
                let ctx = IngestContext {
                    pool: &self.pool,
                    service: &self.service,
                    writer: &self.writer,
                    watched_tables: &NoWatchedTableLimit,
                };
                record_snapshot(&ctx, &self.ingest_store(), &mut snapshot).await?;
            }
            ReadBy::ItsAgent => {
                let ctx = AgentCollectContext {
                    pool: &self.pool,
                    service: &self.service,
                    cache: &LocalCacheBackend::new(16),
                    writer: &self.writer,
                    watched_tables: &NoWatchedTableLimit,
                };
                let report = json!({ "dataStoreId": self.store, "snapshot": snapshot });
                accept_result(&ctx, &self.agent, &report).await??;
            }
        }
        Ok(())
    }

    /// The values of `metric` in the last insert that ClickHouse took, the lowest first.
    fn last_told(&self, metric: &str) -> Vec<f64> {
        let inserts = self.writer.inserts.lock();
        let mut values: Vec<f64> = inserts
            .last()
            .into_iter()
            .flatten()
            .filter(|row| row["name"] == metric)
            .filter_map(|row| row["value"].as_f64())
            .collect();
        values.sort_by(f64::total_cmp);
        values
    }

    /// What is owed, as the worker's queue holds it, taken out of it. Each waits a minute.
    async fn take_owed(&self) -> TestResult<Vec<OwedMetrics>> {
        let jobs: Vec<(Value, bool)> = sqlx::query_as(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = 'Worker' AND "status" = 'queued' AND "payload"->>'jobName' = $1
               RETURNING "payload"->'data',
                         "available_at" BETWEEN now() + interval '30 seconds'
                                            AND now() + interval '60 seconds'"#,
        )
        .bind(WRITE_OWED_METRICS_JOB)
        .fetch_all(&self.pool)
        .await?;
        jobs.into_iter()
            .map(|(data, waits_a_minute)| {
                assert!(waits_a_minute);
                Ok(serde_json::from_value(data)?)
            })
            .collect()
    }

    /// How a check stands: the status and the message of its last run, its value and its health.
    async fn check(&self, check: Uuid) -> TestResult<[Option<String>; 4]> {
        let (status, message, value, health) = sqlx::query_as(
            r#"SELECT "lastRunStatus", "lastRunMessage", "lastValue"::text, "health"
               FROM "DataCheck" WHERE "_id" = $1"#,
        )
        .bind(check)
        .fetch_one(&self.pool)
        .await?;
        Ok([status, message, value, health])
    }
}

fn texts<const N: usize>(values: [Option<&str>; N]) -> [Option<String>; N] {
    values.map(|value| value.map(str::to_string))
}

/// What a check read.
fn read(check: Uuid, value: f64) -> DataCheckRunResult {
    DataCheckRunResult {
        check_id: check.to_string(),
        values: vec![CheckValue {
            segment: None,
            value,
        }],
        error: None,
        failing_rows: None,
        restarted_after: None,
    }
}

#[tokio::test]
async fn what_changed_in_a_table_is_told_once_clickhouse_is_back() -> TestResult {
    for read_by in [ReadBy::ThisServer, ReadBy::ItsAgent] {
        let Some(watched) = watched().await? else {
            return Ok(());
        };
        let told = || {
            [
                "oneuptime.data.table.schema_changes",
                "oneuptime.data.table.breaking_schema_changes",
                "oneuptime.data.table.row_count_change_percent",
            ]
            .map(|metric| watched.last_told(metric))
        };
        watched.collect(read_by, 10_000, &["id", "email"]).await?;
        assert_eq!(told(), [vec![0.0], vec![0.0], vec![]], "{read_by:?}");

        // A column is gone and with it most rows, then a column is new.
        watched.clickhouse_refuses(true);
        watched.collect(read_by, 1_000, &["id"]).await?;
        let kept: (Option<i64>, Option<i32>, Option<String>, Option<String>) = sqlx::query_as(
            r#"SELECT a."rowCount", a."columnCount", s."tableHealthStatus", s."tableHealthMessage"
               FROM "DataAsset" a JOIN "DataStore" s ON s."_id" = a."dataStoreId""#,
        )
        .fetch_one(&watched.pool)
        .await?;
        assert_eq!(
            kept,
            (
                Some(1_000),
                Some(1),
                Some("Collected".to_string()),
                Some("OneUptime could not store the metrics of this collection, so no alert has seen it yet. What changed in the tables is told to their alerts with the next collection.".to_string()),
            ),
            "{read_by:?}"
        );
        watched.collect(read_by, 1_000, &["id", "name"]).await?;
        assert_eq!(watched.writer.inserts.lock().len(), 1);

        watched.clickhouse_refuses(false);
        watched.collect(read_by, 1_000, &["id", "name"]).await?;
        assert_eq!(
            told(),
            [vec![0.0, 2.0], vec![0.0, 1.0], vec![-90.0, 0.0]],
            "{read_by:?}"
        );

        // Once.
        watched.collect(read_by, 1_000, &["id", "name"]).await?;
        assert_eq!(told(), [vec![0.0], vec![0.0], vec![0.0]], "{read_by:?}");
    }
    Ok(())
}

/// A table named `orders`, a monitor that is not told anything yet, and a daily check of the one
/// that the other alerts on.
async fn daily_check(watched: &Watched) -> TestResult<Uuid> {
    let [asset, check, monitor, status] = [(); 4].map(|()| Uuid::new_v4());
    let (pool, project) = (&watched.pool, watched.project);
    data_asset(pool, project, watched.store, asset, None).await?;
    data_check(pool, project, asset, check).await?;
    for statement in [
        format!(
            r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                                             "priority")
                VALUES ('{status}', 1, '{project}', 'Up', 'up', '#00ff00', 1)"##
        ),
        format!(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                      "currentMonitorStatusId")
               VALUES ('{monitor}', 1, '{project}', 'Orders', 'orders', 'Metrics', '{status}')"#
        ),
        format!(
            r#"UPDATE "DataCheck"
               SET "dataStoreId" = '{store}', "monitorId" = '{monitor}', "intervalInMinutes" = 1440,
                   "isEnabled" = true
               WHERE "_id" = '{check}'"#,
            store = watched.store
        ),
    ] {
        run(pool, &statement).await?;
    }
    Ok(check)
}

const NOT_STORED: &str = "The check read its value, but OneUptime could not store it yet, so no alert has seen it. OneUptime tries again every few minutes.";

#[tokio::test]
async fn a_checks_value_reaches_its_alert_within_minutes() -> TestResult {
    let Some(watched) = watched().await? else {
        return Ok(());
    };
    let check = daily_check(&watched).await?;
    let ran_at = Utc::now();
    let record = async |result: DataCheckRunResult, at: DateTime<Utc>| {
        record_check_results(
            &watched.pool,
            &watched.service,
            &watched.writer,
            &watched.ingest_store(),
            &[result],
            at,
        )
        .await
    };
    watched.clickhouse_refuses(true);
    assert_eq!(record(read(check, 42.0), ran_at).await?, 0);
    let waiting = texts([
        Some("Failed"),
        Some(NOT_STORED),
        Some("42"),
        Some("Could Not Run"),
    ]);
    assert_eq!(watched.check(check).await?, waiting);

    // Tried again after a minute, and then less and less often.
    let [owed] = <[OwedMetrics; 1]>::try_from(watched.take_owed().await?)
        .map_err(|owed| format!("{owed:?}"))?;
    let since = owed.owed_since;
    let write = async |after: Duration| {
        let owed = owed.clone();
        owed.write(&watched.pool, &watched.writer, since + after)
            .await
    };
    for (after, wait) in [
        (Duration::minutes(1), 60),
        (Duration::minutes(4), 240),
        (Duration::hours(2), 600),
    ] {
        assert_eq!(
            write(after).await?,
            OwedOutcome::TriedAgainIn(StdDuration::from_secs(wait))
        );
    }
    let queued: Vec<(Value, f64)> = sqlx::query_as(
        r#"SELECT "payload"->'data', extract(epoch FROM "available_at" - now())::float8
           FROM "ou_jobs" ORDER BY "available_at""#,
    )
    .fetch_all(&watched.pool)
    .await?;
    assert_eq!(queued.len(), 3);
    for ((data, waits), wait) in queued.iter().zip([60.0, 240.0, 600.0]) {
        assert_eq!(*data, json!(owed));
        assert!((wait - 30.0..=wait).contains(waits), "{waits}");
    }
    assert_eq!(write(Duration::days(4)).await?, OwedOutcome::GivenUp);
    assert_eq!(watched.check(check).await?, waiting);

    // ClickHouse is back: the value is that of the run, and the check passes until its monitor
    // says otherwise.
    watched.clickhouse_refuses(false);
    assert_eq!(write(Duration::hours(3)).await?, OwedOutcome::Written);
    let rows = watched.writer.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "oneuptime.data.check.value");
    assert_eq!(rows[0]["value"], 42);
    assert_eq!(
        rows[0]["time"],
        ran_at.format("%Y-%m-%d %H:%M:%S").to_string()
    );
    assert_eq!(
        watched.check(check).await?,
        texts([Some("Ran"), None, Some("42"), Some("Passing")])
    );

    // A run since then speaks for itself, whenever the value comes.
    let failed =
        DataCheckRunResult::failed(check.to_string(), "relation \"orders\" does not exist");
    record(failed, ran_at + Duration::days(1)).await?;
    let could_not_run = watched.check(check).await?;
    assert_eq!(
        could_not_run[1].as_deref(),
        Some("relation \"orders\" does not exist")
    );
    assert_eq!(write(Duration::hours(4)).await?, OwedOutcome::Written);
    assert_eq!(watched.check(check).await?, could_not_run);
    Ok(())
}

#[tokio::test]
async fn a_drift_reaches_its_alert_within_minutes() -> TestResult {
    let Some(watched) = watched().await? else {
        return Ok(());
    };
    let (source, target) = (daily_check(&watched).await?, Uuid::new_v4());
    let reconciliation = Uuid::new_v4();
    let read_at = "2026-11-04T09:58:00Z";
    for statement in [
        format!(
            r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataAssetId", name, "checkType")
               SELECT '{target}', 1, "projectId", "dataAssetId", 'Copy', "checkType"
               FROM "DataCheck" WHERE "_id" = '{source}'"#
        ),
        format!(
            r#"UPDATE "DataCheck"
               SET "lastValue" = CASE WHEN "_id" = '{source}' THEN 1000 ELSE 900 END,
                   "lastRunAt" = '{read_at}', "lastRunStatus" = 'Ran'"#
        ),
        format!(
            r#"INSERT INTO "DataReconciliation" (_id, version, "projectId", name, "toleranceType",
                   tolerance, "sourceMeasure", "targetMeasure", "sourceDataCheckId",
                   "targetDataCheckId", "intervalInMinutes")
               VALUES ('{reconciliation}', 1, '{}', 'Orders', 'Percent', 1, 'Row Count',
                       'Row Count', '{source}', '{target}', 1440)"#,
            watched.project
        ),
    ] {
        run(&watched.pool, &statement).await?;
    }
    let compare = async |now: &str| {
        compare_all_reconciliations(
            &watched.pool,
            &watched.writer,
            &MonitorMetricRetention::new(),
            at(now),
        )
        .await
    };
    watched.clickhouse_refuses(true);
    assert_eq!(compare("2026-11-04T10:00:00Z").await?, 1);
    let noted: (Option<String>, Option<DateTime<Utc>>, i64) = sqlx::query_as(
        r#"SELECT r."status", r."comparedAt",
                  (SELECT count(*) FROM "DataCheck" WHERE "nextRunAt" = '2026-11-05T09:58:00Z')
           FROM "DataReconciliation" r"#,
    )
    .fetch_one(&watched.pool)
    .await?;
    assert_eq!(noted, (Some("Drifted".to_string()), Some(at(read_at)), 2));

    // The pair is compared once, and what it came to is owed until ClickHouse takes it.
    watched.clickhouse_refuses(false);
    compare("2026-11-04T10:15:00Z").await?;
    assert_eq!(watched.writer.rows(), Vec::<Value>::new());
    let [owed] = <[OwedMetrics; 1]>::try_from(watched.take_owed().await?)
        .map_err(|owed| format!("{owed:?}"))?;
    let outcome = owed
        .write(&watched.pool, &watched.writer, Utc::now())
        .await?;
    assert_eq!(outcome, OwedOutcome::Written);
    assert_eq!(
        watched.writer.summary(),
        [
            format!("{reconciliation} oneuptime.data.reconciliation.drifted = 1"),
            format!("{reconciliation} oneuptime.data.reconciliation.difference = -100"),
            format!("{reconciliation} oneuptime.data.reconciliation.difference_percent = 10"),
        ]
    );
    assert_eq!(watched.writer.rows()[0]["time"], "2026-11-04 09:58:00");
    Ok(())
}

#[tokio::test]
async fn a_failed_run_found_in_traces_reaches_its_alert() -> TestResult {
    let Some(watched) = watched().await? else {
        return Ok(());
    };
    let event = |run: &str, event_type: &'static str, time: &str| TraceJobEvent {
        event_type,
        event_time: at(time),
        run_id: run.to_string(),
        job_namespace: "jobs".to_string(),
        job_name: "nightly-export".to_string(),
        error_message: None,
        input_data_asset_ids: Vec::new(),
        output_data_asset_ids: Vec::new(),
        trace_id: None,
    };
    let ingest = async |run: &str| {
        ingest_trace_job_events(
            &watched.pool,
            &watched.service,
            &watched.writer,
            &MonitorMetricRetention::new(),
            watched.project,
            vec![
                event(run, "START", "2026-11-04T10:00:00Z"),
                event(run, "FAIL", "2026-11-04T10:01:30Z"),
            ],
        )
        .await
    };
    // What ClickHouse takes is written once.
    assert_eq!(ingest("one").await?, 2);
    let told = |rows: &[Value]| -> Vec<(Value, Value, Value)> {
        rows.iter()
            .map(|row| {
                (
                    row["name"].clone(),
                    row["value"].clone(),
                    row["time"].clone(),
                )
            })
            .collect()
    };
    let as_of = |time: &str| {
        [
            ("oneuptime.data.pipeline.run_failed", 1),
            ("oneuptime.data.pipeline.run_duration", 90),
        ]
        .map(|(name, value)| (json!(name), json!(value), json!(time)))
    };
    assert_eq!(told(&watched.writer.rows()), as_of("2026-11-04 10:01:30"));
    assert_eq!(watched.take_owed().await?, []);

    watched.writer.inserts.lock().clear();
    watched.clickhouse_refuses(true);
    assert_eq!(ingest("two").await?, 2);
    // The run ended: no later discovery tells of it.
    watched.clickhouse_refuses(false);
    assert_eq!(ingest("two").await?, 2);
    assert_eq!(watched.writer.rows(), Vec::<Value>::new());

    let [owed] = <[OwedMetrics; 1]>::try_from(watched.take_owed().await?)
        .map_err(|owed| format!("{owed:?}"))?;
    let since = owed.owed_since;
    // Its alert looks back an hour: a run that is told late is told as of then.
    for (after, time) in [
        (Duration::minutes(1), "2026-11-04 10:01:30".to_string()),
        (
            Duration::hours(2),
            (since + Duration::hours(2))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
        ),
    ] {
        watched.writer.inserts.lock().clear();
        let outcome = owed
            .clone()
            .write(&watched.pool, &watched.writer, since + after)
            .await?;
        assert_eq!(outcome, OwedOutcome::Written);
        assert_eq!(told(&watched.writer.rows()), as_of(&time));
    }
    Ok(())
}
