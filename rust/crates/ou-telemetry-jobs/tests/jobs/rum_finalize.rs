//! `Rum:FinalizeEndedSessions`, `Rum:FinalizeSessions` and
//! `Rum:SweepNeverFinalizedSessions` against a real ClickHouse and the server's cache:
//! sessions are recorded as the ingest records them - a provisional header
//! and its chunks, and the spans and exceptions their requests stamped -
//! each job runs as the worker runs it, and the header it seals is read
//! back: under Node's seal reasons, with the traces and exception groups
//! the session took part in, and never for a session erasure took. The
//! cases are Node's (`SessionReplayFinalizer.test.ts`,
//! `SessionReplayFinalizerClickhouse.test.ts`, `FinalizeSessionsAggregates.test.ts`).

use crate::common::{clickhouse_with, deps, stores_on, AnyError, TestResult};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::testing::each_server_cache;
use ou_cache::{CacheBackend, CacheError, CacheStructures};
use ou_db_ch::ClickHouseClient;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const RETENTION_DATE: &str = "2099-01-01 00:00:00";

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

async fn insert(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> Result<(), AnyError> {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

/// Runs the catalog's job `name` as the worker runs it, on the worker's own
/// executors.
async fn run(deps: &ExecutorDeps, name: &'static str) -> Result<u64, AnyError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    let spec = find_job_spec(name, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{name} runs on the server");
    let ctx = WorkerJobContext::new(name, spec.queue, json!({}), JobDeadline::none());
    Ok(registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await?
        .records_processed)
}

/// A session as the ingest records it: a provisional header, and its chunks
/// (`(tab, index, isFinal)`), which arrived at `stored`.
#[allow(clippy::too_many_arguments)]
async fn record(
    ch: &ClickHouseClient,
    project: Uuid,
    application: Uuid,
    session: &str,
    started: DateTime<Utc>,
    chunks: &[(&str, i32, bool)],
    stored: DateTime<Utc>,
    header: Value,
) -> TestResult {
    let mut row = json!({
        "projectId": project.to_string(),
        "rumApplicationId": application.to_string(),
        "primaryEntityId": application.to_string(),
        "primaryEntityType": "RealUserMonitor",
        "sessionId": session,
        "startTime": ch_time(started),
        "endTime": ch_time(started),
        "version": stored.timestamp_millis(),
        "isFinalized": false,
        "sealedReason": "",
        "entryUrl": "https://shop.example/",
        "retentionDate": RETENTION_DATE,
    });
    if let (Some(row), Some(extra)) = (row.as_object_mut(), header.as_object()) {
        row.extend(extra.clone());
    }
    insert(ch, "RumSessionV1", &[row]).await?;
    let at = |ms: i32| ch_time(started + Duration::milliseconds(ms.into()));
    let rows: Vec<Value> = chunks
        .iter()
        .map(|(tab, index, is_final)| {
            json!({
                "projectId": project.to_string(),
                "rumApplicationId": application.to_string(),
                "sessionId": session,
                "tabId": tab,
                "chunkIndex": index,
                "version": stored.timestamp_millis(),
                "isFinal": is_final,
                "payload": "{}",
                "payloadBytes": 100,
                "eventCount": 3,
                "chunkStartOffsetMs": index * 1000,
                "chunkEndOffsetMs": index * 1000 + 900,
                "chunkStartTime": at(index * 1000),
                "chunkEndTime": at(index * 1000 + 900),
                "createdAt": stored.format("%Y-%m-%d %H:%M:%S").to_string(),
                "url": "https://shop.example/cart",
                "retentionDate": RETENTION_DATE,
            })
        })
        .collect();
    if !rows.is_empty() {
        insert(ch, "RumSessionChunkV1", &rows).await?;
    }
    Ok(())
}

/// The session's newest header.
async fn header(ch: &ClickHouseClient, project: Uuid, session: &str) -> Result<Value, AnyError> {
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT isFinalized, sealedReason, traceIds, exceptionFingerprints, chunkCount, errorCount, durationMs, exitUrl FROM {}.RumSessionV1 WHERE projectId = '{project}' AND sessionId = '{session}' ORDER BY version DESC LIMIT 1",
            ch.database()
        ))
        .await?;
    rows.into_iter()
        .next()
        .ok_or_else(|| format!("no header of {session}").into())
}

fn is_finalized(header: &Value) -> bool {
    header["isFinalized"] == json!(true) || header["isFinalized"] == json!(1)
}

#[tokio::test]
async fn sessions_are_sealed_under_nodes_reasons_with_their_traces_and_exceptions() -> TestResult {
    // The finalizers read and write ClickHouse and the server's cache only.
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let (_chdb, ch) = ou_testkit::or_skip!(
        clickhouse_with(&[
            "RumSessionV1",
            "RumSessionChunkV1",
            "SpanItemV3",
            "ExceptionItemV3"
        ])
        .await?
    );
    // Valkey where the tests have one, and the server's own cache where they do not.
    let cache = each_server_cache().await?.pop().ok_or("no cache")?;
    let deps = stores_on(&pool, cache.clone()).with_clickhouse(ch.clone());
    let project = Uuid::new_v4();
    let application = Uuid::new_v4();
    let now = Utc::now();
    let p = project.to_string();

    // A session whose tab said it was closing, a few minutes ago; it showed
    // one trace while live, and took part in another and in two exceptions,
    // one of them a repeat delivered by it.
    let ended_start = now - Duration::minutes(30);
    record(
        &ch,
        project,
        application,
        "ended",
        ended_start,
        &[("t1", 0, false), ("t1", 1, true)],
        now - Duration::minutes(5),
        json!({"traceIds": ["live-trace"]}),
    )
    .await?;
    insert(&ch, "SpanItemV3", &[
        json!({"projectId": p, "primaryEntityId": p, "sessionId": "ended", "traceId": "request-trace", "spanId": "s1", "startTime": ch_time(ended_start + Duration::minutes(1)), "retentionDate": RETENTION_DATE}),
    ]).await?;
    insert(&ch, "ExceptionItemV3", &[
        json!({"projectId": p, "primaryEntityId": p, "sessionId": "ended", "fingerprint": "crash", "duplicateOf": "", "time": ch_time(ended_start + Duration::minutes(2)), "retentionDate": RETENTION_DATE}),
        json!({"projectId": p, "primaryEntityId": p, "sessionId": "ended", "fingerprint": "repeat", "duplicateOf": "crash-id", "time": ch_time(ended_start + Duration::minutes(2)), "retentionDate": RETENTION_DATE}),
    ]).await?;
    // Quiet sessions: one plain, one the budget cut off, one erasure took,
    // one with no chunks yet.
    let quiet_start = now - Duration::minutes(60);
    let quiet = json!({"endTime": ch_time(now - Duration::minutes(20))});
    record(
        &ch,
        project,
        application,
        "idle",
        quiet_start,
        &[("t1", 0, false), ("t1", 1, false)],
        now - Duration::minutes(20),
        quiet.clone(),
    )
    .await?;
    record(
        &ch,
        project,
        application,
        "budget",
        quiet_start,
        &[("t1", 0, false)],
        now - Duration::minutes(20),
        quiet.clone(),
    )
    .await?;
    record(
        &ch,
        project,
        application,
        "erased",
        quiet_start,
        &[("t1", 0, false)],
        now - Duration::minutes(20),
        quiet.clone(),
    )
    .await?;
    record(
        &ch,
        project,
        application,
        "no-chunks",
        quiet_start,
        &[],
        now - Duration::minutes(20),
        quiet.clone(),
    )
    .await?;
    // Sessions never finalized, past the longest one records: one whose
    // chunks are gone (its first chunk counted three errors), one whose are not.
    let old_start = now - Duration::hours(6);
    record(
        &ch,
        project,
        application,
        "lost",
        old_start,
        &[],
        now - Duration::hours(6),
        json!({"errorCount": 3, "exitUrl": "https://shop.example/pay"}),
    )
    .await?;
    record(
        &ch,
        project,
        application,
        "abandoned",
        old_start,
        &[("t1", 0, false)],
        now - Duration::hours(6),
        json!({}),
    )
    .await?;

    let erased_key = format!("replay:erased:{project}");
    let hint_key = format!("replay:seal:{project}:budget");
    let while_testing = std::time::Duration::from_secs(300);
    cache
        .set_add_with_expiry(&erased_key, "erased", while_testing)
        .await?;
    cache
        .set(&hint_key, "budget".to_string(), while_testing)
        .await?;

    // The sweep: what is lost is sealed as lost, what is not, as Node seals it.
    run(&deps, "Rum:SweepNeverFinalizedSessions").await?;
    let lost = header(&ch, project, "lost").await?;
    assert!(is_finalized(&lost), "{lost}");
    assert_eq!(lost["sealedReason"], "recording-lost");
    assert_eq!(
        lost["errorCount"],
        json!(3),
        "the first chunk's count is kept"
    );
    assert_eq!(lost["exitUrl"], "https://shop.example/pay");
    let abandoned = header(&ch, project, "abandoned").await?;
    assert!(is_finalized(&abandoned), "{abandoned}");
    assert_eq!(abandoned["sealedReason"], "idle-timeout");

    // The ended finalizer: the tab's final chunk, and the session's links.
    run(&deps, "Rum:FinalizeEndedSessions").await?;
    let ended = header(&ch, project, "ended").await?;
    assert!(is_finalized(&ended), "{ended}");
    assert_eq!(ended["sealedReason"], "final-chunk");
    assert_eq!(ended["traceIds"], json!(["live-trace", "request-trace"]));
    assert_eq!(ended["exceptionFingerprints"], json!(["crash"]));
    assert_eq!(ended["chunkCount"], json!(2));
    // Not yet quiet sessions are left to the idle finalizer.
    assert!(!is_finalized(&header(&ch, project, "idle").await?));

    // The idle finalizer.
    run(&deps, "Rum:FinalizeSessions").await?;
    let idle = header(&ch, project, "idle").await?;
    assert!(is_finalized(&idle), "{idle}");
    assert_eq!(idle["sealedReason"], "idle-timeout");
    assert_eq!(idle["traceIds"], json!([]));
    let budget = header(&ch, project, "budget").await?;
    assert_eq!(budget["sealedReason"], "budget", "the gate's hint wins");
    // Erasure took it: no header is written for it.
    assert!(!is_finalized(&header(&ch, project, "erased").await?));
    // No chunks yet: the sweep's, once it can no longer receive any.
    assert!(!is_finalized(&header(&ch, project, "no-chunks").await?));

    cache.delete(&erased_key).await?;
    cache.delete(&hint_key).await?;
    Ok(())
}

struct FailingCache;

#[async_trait]
impl CacheBackend for FailingCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("cache unavailable".to_string()))
    }
    async fn set(
        &self,
        _key: &str,
        _value: String,
        _ttl: std::time::Duration,
    ) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache unavailable".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache unavailable".to_string()))
    }
}

#[tokio::test]
async fn without_valkey_zero_valkey_uses_local_cache_and_failing_cache_fails_closed() -> TestResult
{
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let (_chdb, ch) =
        ou_testkit::or_skip!(clickhouse_with(&["RumSessionV1", "RumSessionChunkV1"]).await?);
    let project = Uuid::new_v4();
    let now = Utc::now();

    // 1. Failing cache backend: fails closed — session is NOT sealed unchecked.
    let failing_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let failing_deps = ExecutorDeps::new(pool.clone(), failing_service, Arc::new(FailingCache))
        .with_clickhouse(ch.clone());
    record(
        &ch,
        project,
        Uuid::new_v4(),
        "quiet-fail-closed",
        now - Duration::minutes(60),
        &[("t1", 0, false)],
        now - Duration::minutes(20),
        json!({"endTime": ch_time(now - Duration::minutes(20))}),
    )
    .await?;
    run(&failing_deps, "Rum:FinalizeSessions").await?;
    assert!(!is_finalized(
        &header(&ch, project, "quiet-fail-closed").await?
    ));

    // 2. A server without Valkey: honors the tombstones in its own cache and seals the sessions
    //    that were not erased (`A4-T4-07`).
    let local_deps = deps(&pool).with_clickhouse(ch.clone());
    record(
        &ch,
        project,
        Uuid::new_v4(),
        "quiet-erased",
        now - Duration::minutes(60),
        &[("t1", 0, false)],
        now - Duration::minutes(20),
        json!({"endTime": ch_time(now - Duration::minutes(20))}),
    )
    .await?;
    local_deps
        .cache
        .set_add_with_expiry(
            &format!("replay:erased:{project}"),
            "quiet-erased",
            std::time::Duration::from_secs(600),
        )
        .await?;
    run(&local_deps, "Rum:FinalizeSessions").await?;
    assert!(is_finalized(
        &header(&ch, project, "quiet-fail-closed").await?
    ));
    assert!(!is_finalized(&header(&ch, project, "quiet-erased").await?));
    Ok(())
}
