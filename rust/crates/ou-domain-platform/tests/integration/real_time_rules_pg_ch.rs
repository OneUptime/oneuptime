//! The events of a write are queued for the project's rules that run in real time before they are
//! stored (#18824): none is stored that the rules do not hear of, and each is judged once, whatever
//! fails or stops in between, and however late it is stored.

use crate::common::real_time::{
    add_rule, close_queue, fired, last_error, open_queue, rename, waiting, EVERY_EVENT, NOT_TOLD,
};
use crate::common::stored_jobs::StoredJobs;
use crate::detection_rules_pg_ch::{
    fresh_clickhouse, hooked_service, seed_project, sign_in_event, store_events,
};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{metadata::find_table, testing::fresh_pool, DbError, InteractionProps, UpdateBy};
use ou_jobs::PgJobQueue;
use ou_security_rules::real_time::{self, MAX_LOOKS, REAL_TIME_JOB};
use ou_testkit::or_skip;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// `count` events that arrive now.
fn events(project: Uuid, count: usize) -> Vec<Value> {
    let now = Utc::now();
    let event = |_| sign_in_event(project, "root", "203.0.113.7", now, now);
    (0..count).map(event).collect()
}

/// What a server with `clickhouse` runs its jobs with.
fn deps(pool: &PgPool, clickhouse: ClickHouseClient) -> TestResult<ExecutorDeps> {
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let deps = ExecutorDeps::new(pool.clone(), hooked_service(pool)?, cache);
    Ok(deps.with_clickhouse(clickhouse))
}

#[tokio::test]
async fn all_events_of_a_write_are_queued_or_none_and_whoever_writes_them_hears_why() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?.project_id;
    let write = events(project, 1_200);
    let is_refused = async || -> TestResult {
        let screened = real_time::screen(&pool, project, &write).await;
        let why = screened.err().unwrap_or_default();
        assert!(why.contains(NOT_TOLD), "{why}");
        assert!(waiting(&pool).await?.is_empty());
        Ok(())
    };

    // Nobody can say which rules there are, or what one of them looks for.
    add_rule(&pool, project, EVERY_EVENT, 1).await?;
    add_rule(&pool, project, "'user|expand': '%admins%'", 1).await?;
    let watchlist = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType",
               "source", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'admins', 'User', 'Manual', 'System', NOW(), NOW())"#,
    )
    .bind(watchlist)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId",
               "value", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, 'root', 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(watchlist)
    .execute(&pool)
    .await?;
    for table in [
        "DetectionRule",
        "SecurityWatchlist",
        "SecurityWatchlistItem",
    ] {
        rename(&pool, table, "Away").await?;
        is_refused().await?;
        rename(&pool, "Away", table).await?;
    }

    // The queue takes the first two of the three jobs, and then none.
    sqlx::query(
        r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "closed"
           CHECK (jsonb_array_length("payload"->'data'->'events') = 500) NOT VALID"#,
    )
    .execute(&pool)
    .await?;
    is_refused().await?;
    open_queue(&pool).await?;
    close_queue(&pool).await?;
    is_refused().await?;
    open_queue(&pool).await?;

    assert_eq!(real_time::screen(&pool, project, &write).await?, 3);
    let ids = write.iter().filter_map(|event| event["_id"].as_str());
    let mut ids: Vec<String> = ids.map(str::to_string).collect();
    ids.sort();
    assert_eq!(waiting(&pool).await?, ids);
    Ok(())
}

/// The server that queued them stopped, or ClickHouse refused them, and whoever brought them
/// brings them again as other events.
#[tokio::test]
async fn events_that_are_never_stored_are_let_go() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_chdb, ch) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let worker = StoredJobs::new(&deps(&pool, ch)?).await?;
    let each = add_rule(&pool, project, EVERY_EVENT, 1).await?;
    let burst = add_rule(&pool, project, EVERY_EVENT, 2).await?;
    assert_eq!(
        real_time::screen(&pool, project, &events(project, 3)).await?,
        1
    );

    let ends = worker.run(REAL_TIME_JOB).await?;
    assert_eq!(ends.len(), usize::try_from(MAX_LOOKS)?);
    assert!(ends.iter().all(Result::is_ok), "{ends:?}");
    for rule in [each, burst] {
        assert!(fired(&pool, rule).await?.is_empty());
        assert_eq!(last_error(&pool, rule).await?, None);
    }
    Ok(())
}

/// The server that accepted them had them on its disk while ClickHouse took no rows, or while it
/// was down itself.
#[tokio::test]
async fn events_that_are_stored_hours_later_are_judged_once() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_chdb, ch) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let worker = StoredJobs::new(&deps(&pool, ch.clone())?).await?;
    let each = add_rule(&pool, project, EVERY_EVENT, 1).await?;
    let burst = add_rule(&pool, project, EVERY_EVENT, 3).await?;
    let write = events(project, 3);
    assert_eq!(real_time::screen(&pool, project, &write).await?, 1);

    // The ninth look finds two of them, and waits for the third as after any write.
    for look in 1..=9 {
        if look == 9 {
            store_events(&ch, &write[..2]).await?;
        }
        assert!(matches!(worker.run_next(REAL_TIME_JOB).await?, Some(Ok(_))));
        assert!(fired(&pool, each).await?.is_empty(), "look {look}");
    }
    store_events(&ch, &write[2..]).await?;
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(
        ends.len() == 2 && ends.iter().all(Result::is_ok),
        "{ends:?}"
    );
    for rule in [each, burst] {
        assert_eq!(fired(&pool, rule).await?, [(1, 3)]);
    }
    Ok(())
}

#[tokio::test]
async fn events_that_arrive_while_clickhouse_does_not_answer_are_judged_once_it_does() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_chdb, ch) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let away = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let without = StoredJobs::new(&deps(&pool, away)?).await?;
    let worker = StoredJobs::new(&deps(&pool, ch.clone())?).await?;
    let rule = add_rule(&pool, project, EVERY_EVENT, 1).await?;
    let write = events(project, 1);
    assert_eq!(real_time::screen(&pool, project, &write).await?, 1);

    // The job is tried until its queue would give up on it: then the events are looked for again.
    let try_again = async || -> TestResult<bool> {
        let ended = without.run_next(REAL_TIME_JOB).await?;
        Ok(ended.ok_or("nobody looks for the events any more")?.is_ok())
    };
    while !try_again().await? {}
    let why = last_error(&pool, rule).await?;
    assert!(why.is_some_and(|why| !why.contains("gave up")));

    store_events(&ch, &write).await?;
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(ends.len() == 1 && ends[0].is_ok(), "{ends:?}");
    assert_eq!(fired(&pool, rule).await?, [(1, 1)]);
    assert_eq!(last_error(&pool, rule).await?, None);
    Ok(())
}

/// What arrived since the last scheduled run of a rule, only its handover judges; and what a rule
/// judged as it arrived, its schedule does not judge again.
#[tokio::test]
async fn a_rule_moves_to_real_time_and_back_with_what_the_move_takes_or_not_at_all() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = seed_project(&pool).await?.project_id;
    let service = hooked_service(&pool)?;
    let table = find_table("DetectionRule").ok_or("DetectionRule")?;
    let row =
        |columns: Value| -> Map<String, Value> { columns.as_object().cloned().unwrap_or_default() };
    let create = async |is_real_time: bool| {
        let rule = row(json!({
            "projectId": project, "isEnabled": true, "isRealTime": is_real_time,
            "sigmaRuleYaml": "title: Root\ndetection:\n  s: {user: root}\n  condition: s",
        }));
        let root = InteractionProps::root();
        let created = service.create(table, rule, &root, Vec::new()).await;
        created.map(|_| ())
    };
    let move_all = async |is_real_time: bool| {
        let (of_project, column) = (
            row(json!({ "projectId": project })),
            row(json!({ "isRealTime": is_real_time })),
        );
        let update = UpdateBy::new(of_project, column, InteractionProps::root());
        service.update_by(table, update).await.map(|_| ())
    };
    // How many rules there are, how many of them run in real time, and the handovers that wait.
    let state = async || -> TestResult<(i64, i64, i64)> {
        Ok(sqlx::query_as(
            r#"SELECT COUNT(*), COUNT(*) FILTER (WHERE "isRealTime"),
                      (SELECT COUNT(*) FROM "ou_jobs" WHERE "payload"->'data' ? 'window')
               FROM "DetectionRule" WHERE "projectId" = $1"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?)
    };
    let is_refused = |written: Result<(), DbError>| {
        assert!(
            matches!(written, Err(DbError::ServiceUnavailable(_))),
            "{written:?}"
        );
    };
    for _ in 0..2 {
        create(false).await?;
    }

    close_queue(&pool).await?;
    is_refused(create(true).await);
    is_refused(move_all(true).await);
    assert_eq!(state().await?, (2, 0, 0));
    open_queue(&pool).await?;
    move_all(true).await?;
    assert_eq!(state().await?, (2, 2, 2));

    // Nothing can say from when on the schedule judges.
    sqlx::query(
        r#"ALTER TABLE "DetectionRule" ADD CONSTRAINT "closed"
           CHECK ("lastEvaluatedAt" IS NULL) NOT VALID"#,
    )
    .execute(&pool)
    .await?;
    is_refused(move_all(false).await);
    assert_eq!(state().await?, (2, 2, 2));
    Ok(())
}
