//! Workflows a schedule starts: when their runs start, also where a time of theirs passed while no
//! server worked, by which schedule, and what their logs say of one that cannot be read (Node's
//! `QueueWorkflow.addWorkflowToQueue`, `buildScheduleCronFromVariables` and
//! `WorkflowScheduleReconciler`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{
    DateTime, Datelike, DurationRound, NaiveDate, TimeDelta, TimeZone, Timelike, Utc, Weekday,
};
use ou_db_pg::testing::UnreadableRows;
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_security::ClusterKeyAuthorization;
use ou_workers::bullmq_cutover::WorkflowSchedules;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::{WorkerConfig, WorkerRuntime};
use ou_workflow::hooks::{register_model_hooks, WorkflowHookDeps, WorkflowServiceNotice};
use ou_workflow::{
    build_router, InMemoryBaseModelStore, InMemoryWorkflowQueue, InMemoryWorkflowStore,
    KeptSchedule, WorkflowDefinition, WorkflowEngine, WorkflowGraph, WorkflowJobExecutor,
    WorkflowRunAs, WorkflowScheduler, WorkflowState, WorkflowStatus, WorkflowStore,
    WORKFLOW_RUN_JOB_NAME, WORKFLOW_SCHEDULE_JOB_NAME,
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
    let workflows = || {
        let store = InMemoryWorkflowStore::default();
        store.upsert_workflow(scheduled("minute", "*/15 * * * *"));
        store.upsert_workflow(scheduled("often", "*/20 * * * * *"));
        store.upsert_workflow(scheduled("twice", "15,45 * * * * *"));
        store.upsert_workflow(scheduled("weekend", "15,45 * * * * SAT,SUN"));
        store
    };
    let of = |id: &str, delay, has_row| (id.to_string(), delay, has_row);

    let store = workflows();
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

    // The same minute, looked at again: all of its runs are queued.
    let (again, _) = tick(&store, at(41_500)?).await?;
    assert_eq!(again, []);

    // The same minute, looked at some seconds late: the seconds that have come are one run.
    let (runs, late_keys) = tick(&workflows(), at(41_500)?).await?;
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

/// The jobs of the workflows of `store` as a server has them, whose runs are queued on `queue`.
fn work(store: &Arc<InMemoryWorkflowStore>, queue: &Arc<InMemoryWorkflowQueue>) -> WorkerRuntime {
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&ou_config::EnvSource::new()));
    let engine = WorkflowEngine::in_memory(Arc::clone(store) as _, Arc::clone(queue) as _);
    Arc::new(WorkflowJobExecutor::new(Arc::new(engine))).register_on(&runtime);
    runtime
}

/// Does the job `name` of `runtime` with what `payload` says.
async fn run_job(runtime: &WorkerRuntime, name: &str, payload: Value) -> TestResult {
    let dictionary = runtime.dictionary();
    let handler = dictionary.get_handler(name).ok_or("no such job")?;
    let deadline = JobDeadline::with_timeout(Duration::from_secs(60));
    let ctx = WorkerJobContext::new(name, QueueName::Workflow, payload, deadline);
    handler.run(ctx).await?;
    Ok(())
}

/// The tick of a minute that passed while no server worked, or while the queue was full. What was
/// due runs once, for all of its times that passed; a workflow turned on since does not run for
/// them, nor does a second of the schedule that was queued ahead.
#[tokio::test]
async fn a_tick_taken_minutes_late_runs_what_was_due_once() -> TestResult {
    let due = Utc::now().duration_trunc(TimeDelta::minutes(1))? - TimeDelta::minutes(3);
    let at_due = due.format("%-M %-H * * *").to_string();
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(scheduled("at-due", &at_due));
    store.upsert_workflow(scheduled("every-minute", "* * * * *"));
    store.upsert_workflow(scheduled("turned-on-since", &at_due));
    store.set_saved_at("turned-on-since", due + TimeDelta::minutes(1));
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let runtime = work(&store, &queue);

    let payload = json!({ "dueAt": due.to_rfc3339() });
    run_job(&runtime, WORKFLOW_SCHEDULE_JOB_NAME, payload).await?;
    let jobs = queue.queued_jobs();
    let started: Vec<&str> = jobs
        .iter()
        .map(|job| job.request.workflow_id.as_str())
        .collect();
    assert_eq!(started, ["at-due", "every-minute"]);

    let rows = || store.list_logs_for_workflow("every-minute", 10);
    assert_eq!(rows().await?.len(), 1);
    for (due_at, rows_after) in [(due + TimeDelta::seconds(20), 1), (Utc::now(), 2)] {
        let payload = json!({
            "jobName": WORKFLOW_RUN_JOB_NAME,
            "dueAt": due_at.to_rfc3339(),
            "data": { "workflowId": "every-minute" },
        });
        run_job(&runtime, WORKFLOW_RUN_JOB_NAME, payload).await?;
        assert_eq!(rows().await?.len(), rows_after, "{due_at}");
    }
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

    let runtime = work(&store, &Arc::new(InMemoryWorkflowQueue::default()));
    for _ in 0..2 {
        run_job(&runtime, WORKFLOW_SCHEDULE_JOB_NAME, json!({})).await?;
    }

    let told = store.list_logs_for_workflow("broken", 10).await?;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].workflow_status, WorkflowStatus::NotScheduled);
    assert_eq!(
        Uuid::parse_str(&told[0].id)?.get_version_num(),
        7,
        "WorkflowLog is @TimeOrderedIds() and must stamp UUIDv7 IDs for NotScheduled rows"
    );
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
        cluster_key: ClusterKeyAuthorization::in_memory(Some(&cluster_key), "unused"),
        server_products: None,
        store: Arc::clone(&runs),
        queue: Arc::clone(&queue) as _,
        model_store: Arc::new(InMemoryBaseModelStore::default()),
        engine: Arc::new(WorkflowEngine::in_memory(runs, queue as _)),
        schedule_reconciler: Default::default(),
        huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(1)),
        member_tokens: Default::default(),
        auth_resolver: None,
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

/// A workflow of `project` on `schedule` that is turned on, saved through `service`.
async fn save_scheduled(
    service: &PgService,
    project: &str,
    name: &str,
    schedule: &str,
) -> Fallible<String> {
    let workflows = find_table("Workflow").ok_or("Workflow")?;
    let data = json!({
        "projectId": project,
        "name": name,
        "isEnabled": true,
        "triggerId": "schedule",
        "triggerArguments": { "schedule": schedule },
    });
    let root = InteractionProps::root();
    let created = service
        .create(workflows, row(data), &root, Vec::new())
        .await?;
    let id = created.record["_id"].as_str().ok_or("no id")?;
    Ok(id.to_string())
}

/// The schedule that each of the workflows `ids` runs by.
async fn kept(store: &Store, ids: &[String]) -> Fallible<Vec<KeptSchedule>> {
    let mut kept = Vec::new();
    for id in ids {
        let workflow = store.store.scheduled_workflow(id).await?;
        kept.push(workflow.ok_or("no schedule starts it")?.kept);
    }
    Ok(kept)
}

/// The workflows of `store` that a tick `now` starts, by name.
async fn started(store: &Store, now: DateTime<Utc>) -> Fallible<Vec<String>> {
    let queue = InMemoryWorkflowQueue::default();
    WorkflowScheduler::tick(&store.store, &queue, now).await?;
    let mut started = Vec::new();
    for job in queue.queued_jobs() {
        let workflow = store.store.get_workflow(&job.request.workflow_id).await?;
        started.push(workflow.ok_or("no such workflow")?.name);
    }
    started.sort();
    Ok(started)
}

/// A daily schedule whose next time is about twelve hours away.
fn daily() -> String {
    format!("0 {} * * *", (Utc::now().hour() + 12) % 24)
}

/// A weekday that a schedule names once a month is not that day of every week.
#[tokio::test]
async fn a_workflow_for_one_friday_of_a_month_runs_on_that_friday() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let service = serve(&store).await?;
    let project = seed_project(&store.pool).await?;
    let mut ids = Vec::new();
    for schedule in ["0 9 * * FRIL", "0 9 * * FRI#2", "0 9 L * *"] {
        ids.push(save_scheduled(&service, &project, schedule, schedule).await?);
    }
    let mut days = Vec::new();
    for kept in kept(&store, &ids).await? {
        days.push(kept.next_run_at.ok_or("no next run")?.date_naive());
    }
    let (last_friday, second_friday, last_day) = (days[0], days[1], days[2]);
    for friday in [last_friday, second_friday] {
        assert_eq!(friday.weekday(), Weekday::Fri, "{friday}");
    }
    let days_of = |day: NaiveDate| u32::from(day.num_days_in_month());
    assert!(
        last_friday.day() + 7 > days_of(last_friday),
        "{last_friday}"
    );
    assert!((8..=14).contains(&second_friday.day()), "{second_friday}");
    assert_eq!(last_day.day(), days_of(last_day));
    Ok(())
}

/// A schedule that can be read no more leaves its workflow the one it had, whether the variable it
/// names got another value or was deleted, or the schedule itself was saved wrong. The workflow's
/// logs say once what is wrong.
#[tokio::test]
async fn a_workflow_goes_on_by_the_schedule_it_had_when_it_can_be_read_no_more() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let service = serve(&store).await?;
    let root = InteractionProps::root();
    let project = seed_project(pool).await?;
    let workflows = find_table("Workflow").ok_or("Workflow")?;
    let variables = find_table("WorkflowVariable").ok_or("WorkflowVariable")?;
    let daily = daily();
    let mut named = Vec::new();
    for name in ["changed", "deleted"] {
        let data = json!({ "projectId": project, "name": name, "content": daily });
        let created = service
            .create(variables, row(data), &root, Vec::new())
            .await?;
        named.push(created.record["_id"].clone());
    }
    let mut ids = Vec::new();
    for schedule in [
        "{{global.variables.changed}}",
        "{{global.variables.deleted}}",
        daily.as_str(),
    ] {
        ids.push(save_scheduled(&service, &project, schedule, schedule).await?);
    }
    let before = kept(&store, &ids).await?;
    for schedule in &before {
        assert_eq!(schedule.schedule.as_ref(), Some(&daily));
        assert_eq!(schedule.unread, None);
        assert_eq!(schedule.next_run_at, before[0].next_run_at);
    }
    let next = before[0].next_run_at.ok_or("no next run")?;

    let content = |content: &str| {
        let data = row(json!({ "content": content }));
        let write = UpdateBy::new(row(json!({ "_id": named[0] })), data, root.clone());
        service.update_by(variables, write)
    };
    content("at five").await?;
    let gone = DeleteBy::new(row(json!({ "_id": named[1] })), root.clone());
    assert_eq!(service.delete_by(variables, gone).await?, 1);
    let data = json!({ "triggerArguments": { "schedule": "at five" } });
    let write = UpdateBy::new(row(json!({ "_id": ids[2] })), row(data), root.clone());
    service.update_by(workflows, write).await?;
    for _ in 0..2 {
        assert_eq!(started(&store, Utc::now()).await?, Vec::<String>::new());
    }

    let no_cron = r#"is not a valid cron expression. A cron expression must have 5 or 6 fields (got 2). Example: "0 */18 * * *"."#;
    let whys = [
        format!(r#"The schedule "{{{{global.variables.changed}}}}" (resolved to "at five") {no_cron}"#),
        r#"The schedule "{{global.variables.deleted}}" references a variable that could not be resolved. Make sure the referenced workflow or global variable exists and contains a valid cron expression."#.to_string(),
        format!(r#"The schedule "at five" {no_cron}"#),
    ];
    let after = kept(&store, &ids).await?;
    for ((id, why), after) in ids.iter().zip(whys).zip(after) {
        let logs = take_logs(pool, id).await?;
        assert_eq!(logs.len(), 1, "{logs:?}");
        assert_eq!(logs[0].0, "Not Scheduled");
        let said = format!("Workflow could not be scheduled. {why}");
        assert!(logs[0].1.ends_with(&said), "{logs:?}");
        let expected = KeptSchedule {
            schedule: Some(daily.clone()),
            next_run_at: Some(next),
            unread: Some(why),
        };
        assert_eq!(after, expected);
    }

    // All three run at their next time.
    assert_eq!(started(&store, next).await?.len(), 3);
    for (id, after) in ids.iter().zip(kept(&store, &ids).await?) {
        assert_eq!(after.next_run_at, Some(next + TimeDelta::days(1)));
        assert_eq!(take_logs(pool, id).await?.len(), 1);
    }

    // A schedule that can be read again counts at once.
    content("*/15 * * * *").await?;
    let again = kept(&store, &ids[..1]).await?.remove(0);
    assert_eq!(again.schedule.as_deref(), Some("*/15 * * * *"));
    assert_eq!(again.unread, None);
    let soon = Utc::now() + TimeDelta::minutes(16);
    assert!(again.next_run_at.is_some_and(|next| next < soon));
    Ok(())
}

/// A time that passed while no server worked is run for once, by the workflows that had it: not by
/// one that was turned on again, or given its schedule, since.
#[tokio::test]
async fn a_time_that_passed_is_not_run_for_by_a_workflow_turned_on_after_it() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let service = serve(&store).await?;
    let project = seed_project(&store.pool).await?;
    let workflows = find_table("Workflow").ok_or("Workflow")?;
    let mut ids = Vec::new();
    for name in ["left", "renamed", "off", "rescheduled"] {
        ids.push(save_scheduled(&service, &project, name, &daily()).await?);
    }
    let save = |id: &str, data: Value| {
        let query = row(json!({ "_id": id }));
        let write = UpdateBy::new(query, row(data), InteractionProps::root());
        service.update_by(workflows, write)
    };
    // Their time came twelve hours ago.
    sqlx::query(
        r#"UPDATE "ou_workflow_schedules" SET "next_run_at" = "next_run_at" - interval '1 day'"#,
    )
    .execute(&store.pool)
    .await?;

    save(&ids[1], json!({ "name": "renamed again" })).await?;
    save(&ids[2], json!({ "isEnabled": false })).await?;
    let is_kept: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "ou_workflow_schedules" WHERE "workflow_id" = $1::uuid)"#,
    )
    .bind(&ids[2])
    .fetch_one(&store.pool)
    .await?;
    assert!(!is_kept, "off, it has no time to run at");
    save(&ids[2], json!({ "isEnabled": true })).await?;
    let half_past = daily().replacen('0', "30", 1);
    let data = json!({ "triggerArguments": { "schedule": half_past } });
    save(&ids[3], data).await?;

    let now = Utc::now();
    assert_eq!(started(&store, now).await?, ["left", "renamed again"]);
    let kept = kept(&store, &ids).await?;
    assert!(kept.iter().all(|kept| kept.next_run_at > Some(now)));
    assert_eq!(started(&store, Utc::now()).await?, Vec::<String>::new());
    Ok(())
}

/// A time that came while an installation was updated from a Node.js release is one that the queue
/// of that release still names. A workflow runs once for it, however many of its times passed, and
/// whether a tick came first or not: not one that ran since, was turned off or on since, or has
/// another schedule now.
#[tokio::test]
async fn a_time_that_a_node_release_did_not_run_for_is_run_for_once() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let service = serve(&store).await?;
    let project = seed_project(pool).await?;
    let passed = Utc::now().duration_trunc(TimeDelta::minutes(1))? - TimeDelta::hours(1);
    let daily = passed.format("%-M %-H * * *").to_string();
    let an_hour_on = (passed + TimeDelta::hours(2)).format("%-M %-H * * *");
    let mut ids = Vec::new();
    for (name, schedule) in [
        ("once", daily.as_str()),
        ("three times", &daily),
        ("unreadable now", "{{global.variables.deleted}}"),
        ("ran since", &daily),
        ("off", &daily),
        ("on since", &daily),
        ("rescheduled", &an_hour_on.to_string()),
    ] {
        ids.push(save_scheduled(&service, &project, name, schedule).await?);
    }
    let (three_times, ran_since, off, on_since) = (&ids[1], &ids[3], &ids[4], &ids[5]);
    sqlx::query(
        r#"UPDATE "Workflow" SET "isEnabled" = "_id" <> $1::uuid, "updatedAt" = CASE
               WHEN "_id" = $2::uuid THEN NOW() ELSE NOW() - INTERVAL '9 days' END"#,
    )
    .bind(off)
    .bind(on_since)
    .execute(pool)
    .await?;

    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::new(store.store.clone()), queue);
    let workflows = WorkflowJobExecutor::new(Arc::new(engine));
    let hand_over = async || -> TestResult {
        for id in &ids {
            let days = if id == three_times { 2 } else { 0 };
            let due_at = passed - TimeDelta::days(days);
            workflows.take_over(id, &daily, due_at).await?;
        }
        Ok(())
    };
    for comes_after_a_tick in [false, true] {
        // As that release leaves the database: it kept no schedules there.
        for table in ["ou_workflow_schedules", "WorkflowLog"] {
            let sql = format!(r#"DELETE FROM "{table}""#);
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkflowLog"
                   ("_id", version, "projectId", "workflowId", logs, "workflowStatus", "createdAt")
               VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, '', 'Success', $3)"#,
        )
        .bind(&project)
        .bind(ran_since)
        .bind(passed + TimeDelta::seconds(1))
        .execute(pool)
        .await?;
        if comes_after_a_tick {
            assert_eq!(started(&store, Utc::now()).await?, Vec::<String>::new());
        }

        hand_over().await?;
        let expected = ["once", "three times", "unreadable now"];
        assert_eq!(started(&store, Utc::now()).await?, expected);
        let next = kept(&store, &ids[..4]).await?;
        assert!(next
            .iter()
            .all(|kept| kept.next_run_at == Some(passed + TimeDelta::days(1))));
        // As a server does that stopped before it could delete them there. The runs have ended.
        sqlx::query(r#"UPDATE "WorkflowLog" SET "workflowStatus" = 'Success'"#)
            .execute(pool)
            .await?;
        hand_over().await?;
        assert_eq!(started(&store, Utc::now()).await?, Vec::<String>::new());
    }
    Ok(())
}

/// A workflow that cannot be read holds up no other, of its project or of another.
#[tokio::test]
async fn the_workflows_beside_one_that_cannot_be_read_start() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let project = seed_project(&store.pool).await?;
    let schedule = json!({ "schedule": "* * * * *" });
    let columns = json!({ "triggerId": "schedule", "triggerArguments": schedule });
    let workflow = seed_workflow(&store.pool, &project, columns).await?;
    let unreadable = UnreadableRows::beside(&store.pool).await?;

    let queue = InMemoryWorkflowQueue::default();
    let now = Utc::now() + TimeDelta::minutes(2);
    let report = WorkflowScheduler::tick(&store.store, &queue, now).await?;
    let jobs = queue.queued_jobs().into_iter();
    let started: Vec<String> = jobs.map(|job| job.request.workflow_id).collect();
    // Three of the four beside it can be read, though not as serde_json reads.
    assert_eq!((report.failed, started.len()), (0, 4));
    assert_eq!(started.last(), Some(&workflow));
    assert_eq!(unreadable.lost(&store.pool).await?, Vec::<String>::new());
    Ok(())
}

/// The scheduled workflows are read some at a time, each once and none left out but those that
/// cannot be read: no page is shorter for them but the last.
#[tokio::test]
async fn the_scheduled_workflows_are_read_page_by_page() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let nine = json!({ "schedule": "0 9 * * *" });
    let with = |columns: Value| {
        let mut workflow = row(json!({ "triggerId": "schedule", "triggerArguments": nine }));
        workflow.extend(row(columns));
        Value::Object(workflow)
    };
    // Its trigger's settings are in its graph alone, as they were before they had a column.
    let trigger = json!({ "id": "schedule-1", "metadataId": "schedule", "componentType": "Trigger", "nodeType": "Node", "arguments": nine });
    let graph = json!({ "nodes": [{ "id": "a", "data": trigger }], "edges": [] });
    let mut live = Vec::new();
    for columns in [
        json!({}),
        json!({ "triggerArguments": null, "graph": graph }),
        json!({ "runAs": "ProjectOwner" }),
        json!({ "triggerArguments": { "schedule": " " } }),
        json!({}),
    ] {
        live.push(seed_workflow(pool, &project, with(columns)).await?);
    }
    for columns in [
        json!({ "isEnabled": false }),
        json!({ "isArchived": true }),
        json!({ "deletedAt": Utc::now().to_rfc3339() }),
        json!({ "triggerId": "webhook" }),
    ] {
        let other = seed_workflow(pool, &project, with(columns)).await?;
        assert_eq!(store.store.scheduled_workflow(&other).await?, None);
    }
    let _ = UnreadableRows::that_nobody_reads(pool).await?;

    let (mut pages, mut found) = (Vec::new(), Vec::new());
    let mut after = String::new();
    loop {
        let page = store.store.scheduled_workflows(&after, 2).await?;
        let Some(last) = page.last() else {
            break;
        };
        after.clone_from(&last.id);
        pages.push(page.len());
        found.extend(page);
    }
    assert_eq!(pages, [2, 2, 1]);
    let mut schedules = vec![Some("0 9 * * *".to_string()); 5];
    schedules[3] = None;
    let mut expected: Vec<_> = live.iter().zip(schedules).collect();
    expected.sort();
    let read: Vec<_> = found
        .iter()
        .map(|workflow| (&workflow.id, workflow.schedule.clone()))
        .collect();
    assert_eq!(read, expected);
    let withheld: Vec<&String> = found
        .iter()
        .filter(|workflow| workflow.withholds_global_variables)
        .map(|workflow| &workflow.id)
        .collect();
    assert_eq!(withheld, [&live[2]]);

    // Whoever read a schedule before another server moved it on does not write over that.
    let none = KeptSchedule::default();
    let by = |hour: u32| KeptSchedule {
        schedule: Some(format!("0 {hour} * * *")),
        ..KeptSchedule::default()
    };
    for schedule in [by(9), by(10)] {
        store
            .store
            .keep_schedule(&live[0], &none, &schedule)
            .await?;
    }
    assert_eq!(kept(&store, &live[..1]).await?, [by(9)]);
    Ok(())
}

/// What the logs were told of a schedule is kept in the database: no server says it again.
#[tokio::test]
async fn what_the_logs_were_told_once_is_recorded_in_the_database() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let project = seed_project(&store.pool).await?;
    let broken = json!({ "triggerId": "schedule", "triggerArguments": { "schedule": "nonsense" } });
    let workflow = seed_workflow(&store.pool, &project, broken).await?;
    for _ in 0..2 {
        assert_eq!(started(&store, Utc::now()).await?, Vec::<String>::new());
    }
    assert_eq!(take_logs(&store.pool, &workflow).await?.len(), 1);
    Ok(())
}
