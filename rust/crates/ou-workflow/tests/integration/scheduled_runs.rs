//! Workflows a schedule starts: when their runs start, and what their logs say of a schedule that
//! cannot be read (Node's `QueueWorkflow.addWorkflowToQueue` and
//! `buildScheduleCronFromVariables`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::{WorkerConfig, WorkerRuntime};
use ou_workflow::hooks::{register_model_hooks, WorkflowHookDeps, WorkflowServiceNotice};
use ou_workflow::{
    build_router, InMemoryBaseModelStore, InMemoryWorkflowQueue, InMemoryWorkflowStore,
    PgWorkflowStore, WorkflowDefinition, WorkflowEngine, WorkflowGraph, WorkflowJobExecutor,
    WorkflowRunAs, WorkflowScheduler, WorkflowState, WorkflowStatus, WorkflowStore,
    WORKFLOW_SCHEDULE_JOB_NAME,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::workflow_store::{seed_project, seed_workflow, start, Store};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

fn scheduled(id: &str, schedule: &str) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_string(),
        project_id: "project".to_string(),
        name: id.to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("schedule".to_string()),
        trigger_arguments: row(json!({ "schedule": schedule })),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph::default(),
    }
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// `millis` after 10:15 on a Tuesday.
fn at(millis: i64) -> Fallible<DateTime<Utc>> {
    let quarter_past = Utc.with_ymd_and_hms(2026, 12, 15, 10, 15, 0).single();
    Ok(quarter_past.ok_or("no such time")? + TimeDelta::milliseconds(millis))
}

/// The runs a tick queued: the workflow of each, how long it waits, and whether it has a row.
async fn tick(
    store: &InMemoryWorkflowStore,
    now: DateTime<Utc>,
) -> Fallible<(Vec<(String, u64, bool)>, BTreeSet<Option<String>>)> {
    let queue = InMemoryWorkflowQueue::default();
    let report = WorkflowScheduler::tick(store, &queue, now).await?;
    let jobs = queue.queued_jobs();
    assert_eq!(report.enqueued, jobs.len());
    let keys = jobs.iter().map(|job| job.idempotency_key.clone()).collect();
    let runs = jobs.into_iter().map(|job| {
        let has_row = job.request.workflow_log_id.is_some();
        (job.request.workflow_id, job.delay_ms, has_row)
    });
    Ok((runs.collect(), keys))
}

#[tokio::test]
async fn a_schedule_with_seconds_runs_at_those_seconds() -> TestResult {
    let store = InMemoryWorkflowStore::default();
    store.upsert_workflow(scheduled("minute", "*/15 * * * *"));
    store.upsert_workflow(scheduled("often", "*/20 * * * * *"));
    store.upsert_workflow(scheduled("twice", "15,45 * * * * *"));
    store.upsert_workflow(scheduled("weekend", "15,45 * * * * SAT,SUN"));
    let of = |id: &str, delay, has_row| (id.to_string(), delay, has_row);

    let (runs, keys) = tick(&store, at(0)?).await?;
    let expected = [
        of("minute", 0, true),
        of("often", 0, true),
        of("often", 20_000, false),
        of("often", 40_000, false),
        of("twice", 15_000, false),
        of("twice", 45_000, false),
    ];
    assert_eq!(runs, expected);
    assert_eq!(keys.len(), expected.len(), "each run has a key of its own");

    // The same minute, looked at again some seconds late: the seconds that have come are one run.
    let (runs, late_keys) = tick(&store, at(41_500)?).await?;
    let expected = [
        of("minute", 0, true),
        of("often", 0, true),
        of("twice", 0, true),
        of("twice", 3_500, false),
    ];
    assert_eq!(runs, expected);
    assert_eq!(late_keys.difference(&keys).count(), 1, "{late_keys:?}");

    // The next minute's runs are other runs.
    let (runs, next_keys) = tick(&store, at(60_000)?).await?;
    assert_eq!(runs.len(), 5);
    assert!(keys.is_disjoint(&next_keys));
    Ok(())
}

/// An installation's logs say once, as its first minute on this server passes, which of its
/// schedules cannot be read.
#[tokio::test]
async fn schedules_that_cannot_be_read_are_told_once_after_an_upgrade() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(scheduled("broken", "every day at nine"));
    store.upsert_workflow(scheduled("fine", "0 9 29 FEB *"));
    let mut off = scheduled("off", "every day at nine");
    off.is_enabled = false;
    store.upsert_workflow(off);
    let mut unset = scheduled("unset", "");
    unset.trigger_arguments.clear();
    store.upsert_workflow(unset);

    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&ou_config::EnvSource::new()));
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, queue as _);
    Arc::new(WorkflowJobExecutor::new(Arc::new(engine))).register_on(&runtime);
    let dictionary = runtime.dictionary();
    let minute = dictionary
        .get_handler(WORKFLOW_SCHEDULE_JOB_NAME)
        .ok_or("the job of the schedules")?;
    for _ in 0..2 {
        let ctx = WorkerJobContext::new(
            WORKFLOW_SCHEDULE_JOB_NAME,
            QueueName::Workflow,
            json!({}),
            JobDeadline::with_timeout(Duration::from_secs(60)),
        );
        minute.run(ctx).await?;
    }

    let told = store.list_logs_for_workflow("broken", 10).await?;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].workflow_status, WorkflowStatus::NotScheduled);
    for quiet in ["fine", "off", "unset"] {
        let logs = store.list_logs_for_workflow(quiet, 10).await?;
        assert!(logs.is_empty(), "{quiet}: {logs:?}");
    }
    Ok(())
}

/// The workflow service on `store`'s database, at the address answered, and a service that saves
/// workflows there with the workflow models' hooks, which tell it.
async fn serve(store: &Store) -> Fallible<PgService> {
    let cluster_key = Uuid::new_v4().to_string();
    let runs: Arc<dyn WorkflowStore> = Arc::new(store.store.clone());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let state = WorkflowState {
        cluster_key: cluster_key.clone(),
        server_products: None,
        store: Arc::clone(&runs),
        queue: Arc::clone(&queue) as _,
        model_store: Arc::new(InMemoryBaseModelStore::default()),
        engine: Arc::new(WorkflowEngine::in_memory(runs, queue as _)),
        schedule_reconciler: Default::default(),
        huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(1)),
        member_tokens: Default::default(),
        auth_resolver: None,
        cluster_key_authorization: None,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = build_router(Arc::new(state));
    tokio::spawn(async move { axum::serve(listener, app).await });

    let notice = WorkflowServiceNotice::new(
        format!("http://{address}"),
        Arc::new(move || {
            let key = cluster_key.clone();
            Box::pin(async move { Ok(key) })
        }),
    );
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &WorkflowHookDeps::new(store.pool.clone(), notice),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(store.pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "scheduled-runs".to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// Takes what the logs of `workflow` say, each with its status, oldest first.
async fn take_logs(pool: &PgPool, workflow: &str) -> Fallible<Vec<(String, String)>> {
    let logs = sqlx::query_as(
        r#"WITH taken AS (DELETE FROM "WorkflowLog" WHERE "workflowId" = $1::uuid RETURNING *)
           SELECT "workflowStatus", "logs" FROM taken ORDER BY "createdAt""#,
    )
    .bind(workflow)
    .fetch_all(pool)
    .await?;
    Ok(logs)
}

/// Whoever saves a schedule nothing can read finds that in the workflow's logs, in Node's words,
/// with no secret in them.
#[tokio::test]
async fn saving_a_schedule_that_cannot_be_read_says_why_in_the_workflows_logs() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let service = serve(&store).await?;
    let root = InteractionProps::root();
    let project = seed_project(pool).await?;
    let workflow = seed_workflow(pool, &project, json!({ "isEnabled": false })).await?;
    let workflows = find_table("Workflow").ok_or("Workflow")?;
    let variables = find_table("WorkflowVariable").ok_or("WorkflowVariable")?;
    let save = |data: Value| {
        let write = UpdateBy::new(row(json!({ "_id": workflow })), row(data), root.clone());
        service.update_by(workflows, write)
    };
    let mut ids = Vec::new();
    for (name, content, is_secret) in [
        ("when", "0 9 * * *", false),
        ("secret", "hunter2 * * *", true),
        ("empty", " ", false),
    ] {
        let data = json!({ "projectId": project, "workflowId": workflow, "name": name, "content": content, "isSecret": is_secret });
        let created = service
            .create(variables, row(data), &root, Vec::new())
            .await?;
        ids.push(created.record["_id"].clone());
    }

    // Off, whatever its schedule says.
    let on_schedule = |schedule: &str| json!({ "triggerId": "schedule", "triggerArguments": { "schedule": schedule } });
    save(on_schedule("nonsense")).await?;
    assert_eq!(take_logs(pool, &workflow).await?, []);

    let because = |why: &str| format!("Workflow could not be scheduled. {why}");
    let unread = [
        (
            "every minute",
            r#"The schedule "every minute" is not a valid cron expression. A cron expression must have 5 or 6 fields (got 2). Example: "0 */18 * * *"."#,
        ),
        (
            "0 9 * * MO",
            r#"The schedule "0 9 * * MO" is not a valid cron expression. Invalid day of week field: "MO" is not a recognized value."#,
        ),
        (
            "{{local.variables.gone}}",
            r#"The schedule "{{local.variables.gone}}" references a variable that could not be resolved. Make sure the referenced workflow or global variable exists and contains a valid cron expression."#,
        ),
        (
            "{{local.variables.empty}}",
            r#"The schedule "{{local.variables.empty}}" (resolved to "") is not a valid cron expression. Schedule is required."#,
        ),
        (
            "99 {{local.variables.secret}}",
            r#"The schedule "99 {{local.variables.secret}}" (resolved to "99 [REDACTED]") is not a valid cron expression. Invalid minute field: "99" is out of range (0-59)."#,
        ),
    ];
    save(json!({ "isEnabled": true })).await?;
    assert_eq!(take_logs(pool, &workflow).await?.len(), 1);
    for (schedule, why) in unread {
        save(on_schedule(schedule)).await?;
        let logs = take_logs(pool, &workflow).await?;
        assert_eq!(logs.len(), 1, "{schedule}: {logs:?}");
        assert_eq!(logs[0].0, "Not Scheduled", "{schedule}");
        assert!(logs[0].1.ends_with(&because(why)), "{schedule}: {logs:?}");
    }
    for schedule in [
        "0 9 * * MON-FRI",
        "15,45 * * * * *",
        "@daily",
        "{{local.variables.when}}",
    ] {
        save(on_schedule(schedule)).await?;
        assert_eq!(take_logs(pool, &workflow).await?, [], "{schedule}");
    }

    // A variable the schedule names, saved as something no schedule reads as.
    let set = |content: &str| {
        let write = UpdateBy::new(
            row(json!({ "_id": ids[0] })),
            row(json!({ "content": content })),
            root.clone(),
        );
        service.update_by(variables, write)
    };
    set("at nine").await?;
    let logs = take_logs(pool, &workflow).await?;
    let why = r#"The schedule "{{local.variables.when}}" (resolved to "at nine") is not a valid cron expression. A cron expression must have 5 or 6 fields (got 2). Example: "0 */18 * * *"."#;
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(logs[0].1.ends_with(&because(why)), "{logs:?}");
    set("0 10 * * *").await?;
    assert_eq!(take_logs(pool, &workflow).await?, []);

    // A new workflow, as one that is imported or duplicated.
    let mut new = on_schedule("nonsense");
    new["projectId"] = json!(project);
    new["name"] = json!("Copy");
    new["isEnabled"] = json!(true);
    let created = service
        .create(workflows, row(new), &root, Vec::new())
        .await?;
    let copy = created.record["_id"].as_str().unwrap_or_default();
    assert_eq!(take_logs(pool, copy).await?.len(), 1);
    Ok(())
}

/// What an installation was told once is kept with its other one-time work.
#[tokio::test]
async fn what_is_done_once_is_recorded_in_the_database() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let broken = json!({ "triggerId": "schedule", "triggerArguments": { "schedule": "nonsense" } });
    let workflow = seed_workflow(pool, &project, broken).await?;
    let runs: &PgWorkflowStore = &store.store;
    assert_eq!(
        WorkflowScheduler::tell_unread_schedules_once(runs).await?,
        1
    );
    assert_eq!(
        WorkflowScheduler::tell_unread_schedules_once(runs).await?,
        0
    );
    assert_eq!(take_logs(pool, &workflow).await?.len(), 1);
    Ok(())
}
