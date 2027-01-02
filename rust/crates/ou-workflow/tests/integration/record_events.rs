//! The workflows a record's write starts on the Rust app (#14088), on Node's tables: the
//! database layer's writes start the project's enabled workflows that listen for them, as
//! Node's `DatabaseService` starts them, each run written to Node's `WorkflowLog` and queued on
//! the `Workflow` queue the worker runtime reads.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, NaiveDateTime, Utc};
use ou_base_api::{
    AuthResolver, BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, PgAuthResolver,
    PgAuthSettings, ProjectAuthState, SubscriptionPlan, UserSessionClaims, HEADER_PROJECT_ID,
};
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DbError, InteractionProps, ListChange, ListChanges, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission, WorkflowChange, WorkflowTriggerEmitter,
    WorkflowTriggerEvent,
};
use ou_testkit::TestPgDatabase;
use ou_wire::SERDE_JSON_KEY;
use ou_workers::queues::QueueName;
use ou_workers::{
    JobProcessOutcome, PgQueueBackend, WorkerConfig, WorkerQueueBackend, WorkerRuntime,
};
use ou_workflow::private_records::{
    is_about_private_record, private_record_columns, PrivateRecordColumn, ALSO_PART_OF,
    PRIVATE_RECORD_KINDS, READ_THROUGH,
};
use ou_workflow::run_queue::{
    run_again_values, run_log_time, runs_allowed, workflow_run_job, MAX_REFUSED_VALUES_LENGTH,
    MAX_TRIGGER_VALUES_LENGTH, PROJECT_BLOCKED_MESSAGE, STATUS_SCHEDULED,
    STATUS_WORKFLOW_COUNT_EXCEEDED, SUBSCRIPTION_UNPAID_REFUSAL,
    WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE,
};
use ou_workflow::{
    PgRunQueue, PgWorkflowTriggerEmitter, QueuedRun, RunQueueError, RunRequest,
    WORKFLOW_RUN_JOB_NAME,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

mod changes;
mod trigger_cycles;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// The `ENCRYPTION_SECRET` the app's database layer encrypts with here.
const ENCRYPTION_SECRET: &str = concat!("workflow-events", "-encryption");

/// Node's refusal of a run of a workflow that is off (`WORKFLOW_TURNED_OFF_MESSAGE`).
const TURNED_OFF: &str = "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again.";

/// The app's database layer, with the workflow emitter plugged in as `ou-app` plugs it: the
/// runs' log rows are written through a service whose writes start no workflow, and every
/// other write through one whose writes do.
struct App {
    _database: TestPgDatabase,
    pool: PgPool,
    runs: Arc<PgRunQueue>,
    emitter: Arc<PgWorkflowTriggerEmitter>,
    service: PgService,
}

impl App {
    /// The app on a database of its own, its job queue in it, billing as `settings` say.
    async fn start(settings: PgAuthSettings) -> Fallible<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let jobs = PgQueueBackend::new(pool.clone());
        jobs.ensure_schema().await?;
        Ok(Some(Self::wire(database, pool, settings, Arc::new(jobs))))
    }

    fn wire(
        database: TestPgDatabase,
        pool: PgPool,
        settings: PgAuthSettings,
        jobs: Arc<dyn WorkerQueueBackend>,
    ) -> Self {
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let config = PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        };
        let runs_service = Arc::new(PgService::new(executor.clone(), config.clone()));
        let standing: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            settings,
            concat!("workflow-events", "-signing").to_string(),
        ));
        let runs = Arc::new(PgRunQueue::new(pool.clone(), runs_service, standing, jobs));
        let emitter = Arc::new(PgWorkflowTriggerEmitter::new(pool.clone(), runs.clone()));
        let workflow_emitter: Arc<dyn WorkflowTriggerEmitter> = emitter.clone();
        let service = PgService::new(
            executor,
            PgServiceConfig {
                workflow_emitter: Some(workflow_emitter),
                ..config
            },
        );
        Self {
            _database: database,
            pool,
            runs,
            emitter,
            service,
        }
    }
}

/// OneUptime itself, writing in `project`.
fn in_project(project: &str) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project.to_string()),
        ..InteractionProps::root()
    }
}

fn row(value: Value) -> PgRow {
    match value {
        Value::Object(row) => row,
        _ => Map::new(),
    }
}

/// A project as Node writes it: on `plan` with its subscription `status`, blocked or not.
async fn seed_project(
    pool: &PgPool,
    plan: Option<&str>,
    status: Option<&str>,
    is_blocked: bool,
) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Project\" (\"_id\", version, name, slug, \"isBlocked\", \
         \"paymentProviderPlanId\", \"paymentProviderSubscriptionStatus\") \
         VALUES ($1::uuid, 1, 'Workflows', $2, $3, $4, $5)",
    )
    .bind(&id)
    .bind(format!("workflows-{id}"))
    .bind(is_blocked)
    .bind(plan)
    .bind(status)
    .execute(pool)
    .await?;
    Ok(id)
}

/// How a workflow is seeded.
#[derive(Clone, Copy)]
struct Seeded {
    is_enabled: bool,
    is_archived: bool,
    is_deleted: bool,
}

const ON: Seeded = Seeded {
    is_enabled: true,
    is_archived: false,
    is_deleted: false,
};

/// A workflow as Node writes it, listening on `trigger_id` with `arguments`.
async fn seed_workflow(
    pool: &PgPool,
    project: &str,
    trigger_id: &str,
    arguments: Option<Value>,
    seeded: Seeded,
) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Workflow\" (\"_id\", version, \"projectId\", name, slug, \"isEnabled\", \
         \"isArchived\", \"triggerId\", \"triggerArguments\", \"deletedAt\") \
         VALUES ($1::uuid, 1, $2::uuid, 'Workflow', $3, $4, $5, $6, $7, \
         CASE WHEN $8 THEN now() ELSE NULL END)",
    )
    .bind(&id)
    .bind(project)
    .bind(format!("workflow-{id}"))
    .bind(seeded.is_enabled)
    .bind(seeded.is_archived)
    .bind(trigger_id)
    .bind(arguments)
    .bind(seeded.is_deleted)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A run's log row, as Node's dashboard reads it.
#[derive(Debug, Clone, PartialEq)]
struct RunLog {
    id: String,
    workflow_id: String,
    status: String,
    logs: String,
    is_test_run: Option<bool>,
    can_run_again: Option<bool>,
    trigger_values: Option<Value>,
}

/// A `WorkflowLog` row as it is read: its id, workflow, status, logs, whether it is a test
/// run and can be run again, and the values it keeps, encrypted.
type RunLogRow = (
    String,
    String,
    String,
    String,
    Option<bool>,
    Option<bool>,
    Option<String>,
);

/// The runs of `project`, oldest first, their kept values decrypted.
async fn run_logs(pool: &PgPool, project: &str) -> Fallible<Vec<RunLog>> {
    let rows: Vec<RunLogRow> =
        sqlx::query_as(
            "SELECT \"_id\"::text, \"workflowId\"::text, \"workflowStatus\", logs, \"isTestRun\", \
             \"canRunAgain\", \"triggerValues\" FROM \"WorkflowLog\" WHERE \"projectId\" = $1::uuid \
             ORDER BY \"createdAt\", \"_id\"",
        )
        .bind(project)
        .fetch_all(pool)
        .await?;
    let mut logs = Vec::new();
    for (id, workflow_id, status, text, is_test_run, can_run_again, kept) in rows {
        let trigger_values = match kept {
            Some(cipher) => Some(serde_json::from_str(
                &ou_crypto::decrypt_strict(&cipher, ENCRYPTION_SECRET)
                    .ok_or("not encrypted with this secret")?,
            )?),
            None => None,
        };
        logs.push(RunLog {
            id,
            workflow_id,
            status,
            logs: text,
            is_test_run,
            can_run_again,
            trigger_values,
        });
    }
    Ok(logs)
}

/// The run of `workflow_id` among `logs`.
fn run_of<'a>(logs: &'a [RunLog], workflow_id: &str) -> Fallible<&'a RunLog> {
    let mut runs = logs.iter().filter(|log| log.workflow_id == workflow_id);
    let run = runs
        .next()
        .ok_or_else(|| format!("no run of {workflow_id}"))?;
    match runs.next() {
        Some(_) => Err(format!("more than one run of {workflow_id}").into()),
        None => Ok(run),
    }
}

/// A job on the queue: its queue, payload, attempts and key.
#[derive(Debug, Clone, PartialEq)]
struct Job {
    queue: String,
    payload: Value,
    max_attempts: i32,
    key: Option<String>,
}

async fn jobs(pool: &PgPool) -> Fallible<Vec<Job>> {
    let rows: Vec<(String, Value, i32, Option<String>)> = sqlx::query_as(
        "SELECT queue, payload, max_attempts, idempotency_key FROM ou_jobs ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(queue, payload, max_attempts, key)| Job {
            queue,
            payload,
            max_attempts,
            key,
        })
        .collect())
}

/// The job of the run `log`.
fn job_of<'a>(jobs: &'a [Job], log: &RunLog) -> Fallible<&'a Job> {
    Ok(jobs
        .iter()
        .find(|job| job.key.as_deref() == Some(log.id.as_str()))
        .ok_or_else(|| format!("no job of run {}", log.id))?)
}

/// That `log` is a run's line at the time it was written, within a minute of now: `<time>:
/// <line>`, the time as Node's server writes it.
fn assert_logged(log: &str, line: &str) -> TestResult {
    let (time, rest) = log.split_once(": ").ok_or("a time, then the line")?;
    assert_eq!(rest, line);
    let time = time.strip_suffix(" UTC").ok_or("the time is in UTC")?;
    let at = NaiveDateTime::parse_from_str(time, "%b %d, %Y, %H:%M:%S")?.and_utc();
    assert!((Utc::now() - at).num_seconds().abs() < 60, "{log}");
    Ok(())
}

/// That `job` queues the run `log` of `workflow_id` with `values`, as Node queues it, on the
/// worker runtime's `Workflow` queue.
fn assert_queued(job: &Job, log: &RunLog, values: &Value) -> TestResult {
    assert_eq!(job.queue, "Workflow");
    assert_eq!(job.max_attempts, 1);
    assert_eq!(job.payload["jobName"], json!(WORKFLOW_RUN_JOB_NAME));
    assert_eq!(job.payload["isScheduledRun"], json!(false));
    let due_at = job.payload["dueAt"].as_str().ok_or("dueAt")?;
    DateTime::parse_from_rfc3339(due_at)?;
    assert_eq!(
        job.payload["data"],
        json!({
            "data": values,
            "workflowLogId": log.id,
            "workflowId": log.workflow_id,
            "callChain": [],
            "runOnlyComponentId": null,
            "isResume": false,
        })
    );
    Ok(())
}

/// That `log` is the run of a write, scheduled, which can be run again with `values`.
fn assert_scheduled(log: &RunLog, values: &Value) -> TestResult {
    assert_eq!(log.status, STATUS_SCHEDULED);
    assert_logged(
        &log.logs,
        &format!("Workflow {} Scheduled.", log.workflow_id),
    )?;
    assert_eq!(log.is_test_run, Some(false));
    assert_eq!(log.can_run_again, Some(true));
    assert_eq!(log.trigger_values.as_ref(), Some(values));
    Ok(())
}

async fn create_label(app: &App, project: &str, name: &str) -> Fallible<String> {
    let table = find_table("Label").ok_or("Label")?;
    let created = app
        .service
        .create(
            table,
            row(json!({ "name": name, "color": "#ffffff", "projectId": project })),
            &in_project(project),
            Vec::new(),
        )
        .await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the label's id")?
        .to_string())
}

/// A create starts the project's enabled workflows that are not archived and listen on its
/// model's On Create, or On Create or Update with what happened; nothing else starts.
#[tokio::test]
async fn a_records_create_starts_the_workflows_listening_for_it() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let other_project = seed_project(pool, None, None, false).await?;
    let on_create = seed_workflow(pool, &project, "label-on-create", None, ON).await?;
    let on_either = seed_workflow(
        pool,
        &project,
        "label-on-create-or-update",
        Some(json!({ "listen-on": { "name": true } })),
        ON,
    )
    .await?;
    for seeded in [
        Seeded {
            is_enabled: false,
            ..ON
        },
        Seeded {
            is_archived: true,
            ..ON
        },
        Seeded {
            is_deleted: true,
            ..ON
        },
    ] {
        seed_workflow(pool, &project, "label-on-create", None, seeded).await?;
    }
    seed_workflow(pool, &project, "label-on-update", None, ON).await?;
    seed_workflow(pool, &project, "team-on-create", None, ON).await?;
    seed_workflow(pool, &other_project, "label-on-create", None, ON).await?;

    let label = create_label(&app, &project, "Production").await?;

    let logs = run_logs(pool, &project).await?;
    assert_eq!(logs.len(), 2, "{logs:?}");
    let jobs = jobs(pool).await?;
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    let created = json!({ "data": { "_id": label } });
    let run = run_of(&logs, &on_create)?;
    assert_scheduled(run, &created)?;
    assert_queued(job_of(&jobs, run)?, run, &created)?;
    let created_or_updated = json!({ "data": { "_id": label }, "what-happened": "created" });
    let run = run_of(&logs, &on_either)?;
    assert_scheduled(run, &created_or_updated)?;
    assert_queued(job_of(&jobs, run)?, run, &created_or_updated)?;
    assert!(run_logs(pool, &other_project).await?.is_empty());
    Ok(())
}

/// What a trigger is set to is saved as JSON, in which a person may give any name: also the one that
/// serde_json keeps for itself. The project's workflows start all the same.
#[tokio::test]
async fn workflows_start_whatever_names_the_settings_of_a_trigger_have() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let settings = Some(json!({ "note": { SERDE_JSON_KEY: 5 } }));
    let noted = seed_workflow(pool, &project, "label-on-create", settings, ON).await?;
    let ordinary = seed_workflow(pool, &project, "label-on-create", None, ON).await?;
    create_label(&app, &project, "Production").await?;
    let logs = run_logs(pool, &project).await?;
    for workflow in [&noted, &ordinary] {
        assert_eq!(run_of(&logs, workflow)?.status, STATUS_SCHEDULED);
    }
    Ok(())
}

/// An update starts the workflows that watch none of its fields or one it wrote, handed the
/// fields it wrote; one written as OneUptime itself, naming no project, starts those of the
/// record's project; a delete starts On Delete.
#[tokio::test]
async fn an_update_starts_the_workflows_watching_what_it_wrote() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let watches_name = seed_workflow(
        pool,
        &project,
        "label-on-update",
        Some(json!({ "listen-on": { "name": true } })),
        ON,
    )
    .await?;
    let watches_nothing = seed_workflow(
        pool,
        &project,
        "label-on-update",
        Some(json!({ "listen-on": {} })),
        ON,
    )
    .await?;
    let watches_color = seed_workflow(
        pool,
        &project,
        "label-on-create-or-update",
        Some(json!({ "listen-on": { "color": true } })),
        ON,
    )
    .await?;
    let on_delete = seed_workflow(pool, &project, "label-on-delete", None, ON).await?;
    let label = create_label(&app, &project, "Staging").await?;
    let id = Uuid::parse_str(&label)?;
    let table = find_table("Label").ok_or("Label")?;
    let created = run_logs(pool, &project).await?;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].workflow_id, watches_color);

    app.service
        .update_one_by_id(
            table,
            id,
            row(json!({ "color": "#000000" })),
            None,
            &in_project(&project),
        )
        .await?;
    let logs = run_logs(pool, &project).await?;
    let recolored = &logs[1..];
    assert_eq!(recolored.len(), 2, "{logs:?}");
    let wrote_color = json!({
        "data": { "_id": label, "miscData": { "updatedFields": {
            "color": { "_type": "Color", "value": "#000000" }
        } } }
    });
    assert_scheduled(run_of(recolored, &watches_nothing)?, &wrote_color)?;
    let mut either = wrote_color.clone();
    either["what-happened"] = json!("updated");
    assert_scheduled(run_of(recolored, &watches_color)?, &either)?;

    app.service
        .update_one_by_id(
            table,
            id,
            row(json!({ "name": "Renamed" })),
            None,
            &InteractionProps::root(),
        )
        .await?;
    let logs = run_logs(pool, &project).await?;
    let renamed = &logs[3..];
    assert_eq!(renamed.len(), 2, "{logs:?}");
    let wrote_name = json!({
        "data": { "_id": label, "miscData": { "updatedFields": { "name": "Renamed" } } }
    });
    assert_scheduled(run_of(renamed, &watches_name)?, &wrote_name)?;
    assert_scheduled(run_of(renamed, &watches_nothing)?, &wrote_name)?;

    app.service
        .delete_one_by_id(table, id, false, &in_project(&project))
        .await?;
    let logs = run_logs(pool, &project).await?;
    let deleted = &logs[5..];
    assert_eq!(deleted.len(), 1, "{logs:?}");
    assert_scheduled(
        run_of(deleted, &on_delete)?,
        &json!({ "data": { "_id": label } }),
    )?;
    assert_eq!(jobs(pool).await?.len(), 6);
    Ok(())
}

/// A change that leaves the watched fields as they are starts none of the workflows that watch
/// them, whatever it names: who deleted the record, the record's own project or state, a list, or
/// what the record holds already. A change of one of them starts those that watch it and no other.
#[tokio::test]
async fn a_change_of_nothing_watched_starts_none_of_its_watchers() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let event = seed_record_of_notes(pool, &project, "ScheduledMaintenance").await?;
    let state: Uuid = sqlx::query_scalar(
        "SELECT \"currentScheduledMaintenanceStateId\" FROM \"ScheduledMaintenance\"",
    )
    .fetch_one(pool)
    .await?;
    let [payments, search] = [
        create_label(&app, &project, "Payments").await?,
        create_label(&app, &project, "Search").await?,
    ];
    let mut watchers = BTreeMap::new();
    for watched in [
        "currentScheduledMaintenanceStateId",
        "currentScheduledMaintenanceState",
        "title",
        "labels",
    ] {
        let listens = Some(json!({ "listen-on": { watched: true } }));
        let on_update = "scheduled-maintenance-on-update";
        let workflow = seed_workflow(pool, &project, on_update, listens, ON).await?;
        watchers.insert(workflow, watched);
    }

    let editor = Uuid::new_v4().to_string();
    let auth = InMemoryAuthResolver::new("workflow-events-test");
    auth.add_project(ProjectAuthState {
        project_id: project.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        &editor,
        UserGlobalAccessPermission {
            project_ids: vec![project.clone()],
            global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
        },
    );
    auth.set_user_tenant_permissions(
        &editor,
        &project,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectScheduledMaintenance"),
                UserPermission::allow("EditProjectScheduledMaintenance"),
                UserPermission::allow("ReadProjectLabel"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: editor,
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let emitter: Arc<dyn WorkflowTriggerEmitter> = app.emitter.clone();
    let api = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::new(auth),
        service_config: PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            workflow_emitter: Some(emitter),
            ..PgServiceConfig::default()
        },
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });

    let mut runs_before = 0;
    for (change, started) in [
        (json!({ "data": { "deletedByUserId": null } }), None),
        (json!({ "data": { "deletedByUser": null } }), None),
        (json!({ "data": { "project": { "_id": project } } }), None),
        (
            json!({ "data": { "currentScheduledMaintenanceState": { "_id": state } } }),
            None,
        ),
        (json!({ "data": { "title": "Database upgrade" } }), None),
        (
            json!({ "data": { "title": "Upgrade tonight" } }),
            Some("title"),
        ),
        (json!({ "data": { "labels": [payments] } }), Some("labels")),
        (json!({ "data": { "labels": [payments] } }), None),
        (
            json!({ "data": {}, "addToList": { "labels": [search] } }),
            Some("labels"),
        ),
        (
            json!({ "data": {}, "addToList": { "labels": [search] } }),
            None,
        ),
    ] {
        let request = Request::put(format!("/api/scheduled-maintenance/{event}"))
            .header("authorization", format!("Bearer {token}"))
            .header(HEADER_PROJECT_ID, &project)
            .header("content-type", "application/json")
            .body(Body::from(change.to_string()))?;
        let answered = api.clone().oneshot(request).await?.status();
        let logs = run_logs(pool, &project).await?;
        let ran: Vec<&str> = logs[runs_before..]
            .iter()
            .filter_map(|log| watchers.get(&log.workflow_id).copied())
            .collect();
        runs_before = logs.len();
        assert_eq!(answered, StatusCode::OK, "{change}");
        assert_eq!(ran, Vec::from_iter(started), "{change}");
    }
    Ok(())
}

/// What an update writes to an encrypted column reaches the run as a secret's place, and to a
/// hashed one as asterisks beside its salt: never as it was given, as the row stores it, or as a
/// password's hash. A workflow that watches the column starts all the same.
#[tokio::test]
async fn an_updates_secret_columns_reach_the_run_without_their_secrets() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let status_page = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"StatusPage\" (\"_id\", version, \"projectId\", name, slug) \
         VALUES ($1, 1, $2::uuid, 'Status', $3)",
    )
    .bind(status_page)
    .bind(&project)
    .bind(format!("status-{status_page}"))
    .execute(pool)
    .await?;
    let private_user = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"StatusPagePrivateUser\" (\"_id\", version, \"projectId\", \"statusPageId\", email) \
         VALUES ($1, 1, $2::uuid, $3, 'reader@example.com')",
    )
    .bind(private_user)
    .bind(&project)
    .bind(status_page)
    .execute(pool)
    .await?;
    let on_user = seed_workflow(
        pool,
        &project,
        "status-page-private-user-on-update",
        None,
        ON,
    )
    .await?;
    let on_page = seed_workflow(pool, &project, "status-page-on-update", None, ON).await?;
    let watches = |column: &str| Some(json!({ "listen-on": { column: true } }));
    let watches_token = watches("embeddedOverallStatusToken");
    let on_token =
        seed_workflow(pool, &project, "status-page-on-update", watches_token, ON).await?;
    let watches_name = watches("name");
    seed_workflow(pool, &project, "status-page-on-update", watches_name, ON).await?;
    let password = concat!("reader", "-pass", "phrase");
    let master = concat!("master", "-pass", "phrase");
    let token = concat!("embedded", "-status", "-value");

    app.service
        .update_one_by_id(
            find_table("StatusPagePrivateUser").ok_or("StatusPagePrivateUser")?,
            private_user,
            row(json!({ "password": password })),
            None,
            &in_project(&project),
        )
        .await?;
    app.service
        .update_one_by_id(
            find_table("StatusPage").ok_or("StatusPage")?,
            status_page,
            row(json!({ "embeddedOverallStatusToken": token, "masterPassword": master })),
            None,
            &in_project(&project),
        )
        .await?;

    let (hash, salt): (String, String) = sqlx::query_as(
        "SELECT password, \"passwordSalt\" FROM \"StatusPagePrivateUser\" WHERE \"_id\" = $1",
    )
    .bind(private_user)
    .fetch_one(pool)
    .await?;
    let (cipher, master_hash): (String, String) = sqlx::query_as(
        "SELECT \"embeddedOverallStatusToken\", \"masterPassword\" FROM \"StatusPage\" WHERE \"_id\" = $1",
    )
    .bind(status_page)
    .fetch_one(pool)
    .await?;
    assert_ne!(hash, password);
    assert_ne!(cipher, token);
    assert_ne!(master_hash, master);
    let logs = run_logs(pool, &project).await?;
    assert_eq!(logs.len(), 3, "{logs:?}");
    assert_scheduled(
        run_of(&logs, &on_user)?,
        &json!({ "data": { "_id": private_user.to_string(), "miscData": {
            "updatedFields": {
                "password": { "_type": "HashedString", "value": "********" },
                "passwordSalt": salt
            }
        } } }),
    )?;
    for workflow in [&on_page, &on_token] {
        assert_scheduled(
            run_of(&logs, workflow)?,
            &json!({ "data": { "_id": status_page.to_string(), "miscData": {
                "updatedFields": {
                    "embeddedOverallStatusToken": "[REDACTED]",
                    "masterPassword": { "_type": "HashedString", "value": "********" }
                }
            } } }),
        )?;
    }
    let queued = serde_json::to_string(
        &jobs(pool)
            .await?
            .iter()
            .map(|job| &job.payload)
            .collect::<Vec<_>>(),
    )?;
    // Neither what was given nor what is stored of it, which a run's log would show.
    for secret in [
        password,
        master,
        token,
        cipher.as_str(),
        hash.as_str(),
        master_hash.as_str(),
    ] {
        assert!(!queued.contains(secret));
    }

    // A secret that is taken away is told as nothing.
    app.service
        .update_one_by_id(
            find_table("StatusPage").ok_or("StatusPage")?,
            status_page,
            row(json!({ "embeddedOverallStatusToken": null })),
            None,
            &in_project(&project),
        )
        .await?;
    let logs = run_logs(pool, &project).await?;
    assert_eq!(logs.len(), 5, "{logs:?}");
    for workflow in [&on_page, &on_token] {
        assert_scheduled(
            run_of(&logs[3..], workflow)?,
            &json!({ "data": { "_id": status_page.to_string(), "miscData": {
                "updatedFields": { "embeddedOverallStatusToken": null }
            } } }),
        )?;
    }
    Ok(())
}

/// The state and severity an incident of `project` needs.
async fn seed_incident_needs(pool: &PgPool, project: &str) -> Fallible<(Uuid, Uuid)> {
    let state = Uuid::new_v4();
    let severity = Uuid::new_v4();
    for (table, id) in [("IncidentState", state), ("IncidentSeverity", severity)] {
        let sql = format!(
            "INSERT INTO \"{table}\" (\"_id\", version, \"projectId\", name, slug, color, \"order\") \
             VALUES ($1, 1, $2::uuid, $3, $4, '#ff0000', 1)"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project)
            .bind(table)
            .bind(format!("{table}-{id}"))
            .execute(pool)
            .await?;
    }
    Ok((state, severity))
}

/// An incident as Node writes it, private or not, deleted or not.
async fn seed_incident(
    pool: &PgPool,
    project: &str,
    needs: (Uuid, Uuid),
    is_private: bool,
    is_deleted: bool,
) -> Fallible<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"Incident\" (\"_id\", version, \"projectId\", title, slug, \
         \"currentIncidentStateId\", \"incidentSeverityId\", \"isPrivate\", \"deletedAt\") \
         VALUES ($1, 1, $2::uuid, 'Database down', $3, $4, $5, $6, CASE WHEN $7 THEN now() ELSE NULL END)",
    )
    .bind(id)
    .bind(project)
    .bind(format!("incident-{id}"))
    .bind(needs.0)
    .bind(needs.1)
    .bind(is_private)
    .bind(is_deleted)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The create event of `id` in `table` of `project`, as the database layer tells it.
fn created(table: &str, id: Uuid, project: &str) -> WorkflowTriggerEvent {
    WorkflowTriggerEvent {
        table_name: table.to_string(),
        trigger: "on-create".to_string(),
        record_id: id.to_string(),
        tenant_id: Some(project.to_string()),
        data: Map::new(),
        is_part_of_create: false,
        heard_only_where_watched: false,
        updated_custom_fields: None,
        trigger_chain: Vec::new(),
    }
}

/// No workflow starts on a private incident, nor on a note or a call of one - read through
/// it, or part of it by a key of its own - while those of a public one start.
#[tokio::test]
async fn a_private_record_and_its_parts_start_no_workflow() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let needs = seed_incident_needs(pool, &project).await?;
    for trigger in [
        "incident-on-create",
        "incident-internal-note-on-create",
        "call-log-on-create",
    ] {
        seed_workflow(pool, &project, trigger, None, ON).await?;
    }
    let private = seed_incident(pool, &project, needs, true, false).await?;
    let public = seed_incident(pool, &project, needs, false, false).await?;
    let mut parts = BTreeMap::new();
    for incident in [private, public] {
        let note = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO \"IncidentInternalNote\" (\"_id\", version, \"projectId\", \"incidentId\", note) \
             VALUES ($1, 1, $2::uuid, $3, 'Restarted the primary')",
        )
        .bind(note)
        .bind(&project)
        .bind(incident)
        .execute(pool)
        .await?;
        let call = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO \"CallLog\" (\"_id\", version, \"projectId\", \"toNumber\", \"callData\", status, \"incidentId\") \
             VALUES ($1, 1, $2::uuid, '+15550100', '{}'::jsonb, 'Success', $3)",
        )
        .bind(call)
        .bind(&project)
        .bind(incident)
        .execute(pool)
        .await?;
        parts.insert(
            incident,
            [("IncidentInternalNote", note), ("CallLog", call)],
        );
    }
    for incident in [private, public] {
        let mut events = vec![created("Incident", incident, &project)];
        for (table, id) in parts.get(&incident).ok_or("the incident's parts")? {
            events.push(created(table, *id, &project));
        }
        for event in events {
            let runs = app.emitter.start_runs(&event).await?;
            let expected = usize::from(incident == public);
            assert_eq!(
                runs.len(),
                expected,
                "{} {}",
                event.table_name,
                incident == public
            );
        }
    }
    assert_eq!(run_logs(pool, &project).await?.len(), 3);

    // As the database holds it: a deleted private incident is still private.
    let gone = seed_incident(pool, &project, needs, true, true).await?;
    let incident = find_table("Incident").ok_or("Incident")?;
    assert!(is_about_private_record(pool, incident, &gone.to_string()).await?);
    assert!(!is_about_private_record(pool, incident, &Uuid::new_v4().to_string()).await?);
    let label = find_table("Label").ok_or("Label")?;
    assert!(!is_about_private_record(pool, label, &Uuid::new_v4().to_string()).await?);
    Ok(())
}

/// The incident, the episode or the maintenance event that a public note of `table` is of.
async fn seed_record_of_notes(pool: &PgPool, project: &str, table: &str) -> Fallible<Uuid> {
    if table != "ScheduledMaintenance" {
        let needs = seed_incident_needs(pool, project).await?;
        if table == "Incident" {
            return seed_incident(pool, project, needs, false, false).await;
        }
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO \"IncidentEpisode\" (\"_id\", version, \"projectId\", title, \
             \"currentIncidentStateId\") VALUES ($1, 1, $2::uuid, 'Database down', $3)",
        )
        .bind(id)
        .bind(project)
        .bind(needs.0)
        .execute(pool)
        .await?;
        return Ok(id);
    }
    let (state, id) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO \"ScheduledMaintenanceState\" (\"_id\", version, \"projectId\", name, slug, \
         color, \"order\") VALUES ($1, 1, $2::uuid, 'Scheduled', $3, '#000000', 1)",
    )
    .bind(state)
    .bind(project)
    .bind(format!("scheduled-{state}"))
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"ScheduledMaintenance\" (\"_id\", version, \"projectId\", title, slug, \
         \"currentScheduledMaintenanceStateId\", \"startsAt\", \"endsAt\") \
         VALUES ($1, 1, $2::uuid, 'Database upgrade', $3, $4, now(), now() + interval '1 hour')",
    )
    .bind(id)
    .bind(project)
    .bind(format!("maintenance-{id}"))
    .bind(state)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A public note that waits for approval starts no workflow, whoever writes or changes it. Those
/// of its create start once, when it is published; from then on it is a record like any other. One
/// that is deleted while it waits still starts On Delete.
#[tokio::test]
async fn a_public_note_starts_its_workflows_once_it_is_published() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    for (record, column, model) in [
        ("Incident", "incidentId", "incident-public-note"),
        (
            "IncidentEpisode",
            "incidentEpisodeId",
            "incident-episode-public-note",
        ),
        (
            "ScheduledMaintenance",
            "scheduledMaintenanceId",
            "scheduled-maintenance-public-note",
        ),
    ] {
        let project = seed_project(pool, None, None, false).await?;
        let mut names = BTreeMap::new();
        for trigger in ["create", "update", "create-or-update", "delete"] {
            let id = format!("{model}-on-{trigger}");
            names.insert(seed_workflow(pool, &project, &id, None, ON).await?, trigger);
        }
        let of = seed_record_of_notes(pool, &project, record).await?;
        let table = find_table(&format!("{record}PublicNote")).ok_or("the notes")?;
        let props = in_project(&project);
        let mut started = 0;
        // The workflows that started since this was asked last, by their triggers.
        let mut since = async || -> Fallible<Vec<String>> {
            let logs = run_logs(pool, &project).await?;
            let mut runs: Vec<String> = logs[started..]
                .iter()
                .map(|log| {
                    let happened = log
                        .trigger_values
                        .as_ref()
                        .and_then(|values| values.get("what-happened")?.as_str());
                    let trigger = names.get(&log.workflow_id).copied().unwrap_or("another");
                    happened.map_or(trigger.to_string(), |happened| {
                        format!("{trigger}: {happened}")
                    })
                })
                .collect();
            started = logs.len();
            runs.sort();
            Ok(runs)
        };
        let mut notes = Vec::new();
        for text in ["We are looking into it", "Never mind"] {
            let created = app
                .service
                .create(
                    table,
                    row(json!({
                        "projectId": project, column: of, "note": text, "isPublished": false,
                    })),
                    &props,
                    Vec::new(),
                )
                .await?;
            let id = created.record.get("_id").and_then(Value::as_str);
            notes.push(Uuid::parse_str(id.ok_or("the note's id")?)?);
        }
        let update = async |written: Value| {
            app.service
                .update_one_by_id(table, notes[0], row(written), None, &props)
                .await
        };
        update(json!({ "note": "We found the cause" })).await?;
        assert_eq!(since().await?, Vec::<String>::new(), "{record}: it waits");

        update(json!({ "isPublished": true })).await?;
        assert_eq!(since().await?, ["update"], "{record}: it is published");
        let new = (app.service)
            .awaited_create(table, notes[0], Some(project.clone()))
            .await
            .ok_or("its workflows wait for it")?;
        app.service.start_awaited_workflows(&new).await;
        assert_eq!(
            since().await?,
            ["create", "create-or-update: created"],
            "{record}: it is new"
        );

        update(json!({ "note": "It is fixed" })).await?;
        assert_eq!(
            since().await?,
            ["create-or-update: updated", "update"],
            "{record}: it changed"
        );
        app.service
            .delete_one_by_id(table, notes[1], false, &props)
            .await?;
        assert_eq!(since().await?, ["delete"], "{record}: one that waited");
    }
    Ok(())
}

/// An incident the database layer creates starts the project's workflows on it, as long as it
/// is not private.
#[tokio::test]
async fn an_incident_the_app_creates_starts_its_workflows_unless_private() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let (state, severity) = seed_incident_needs(pool, &project).await?;
    let on_create = seed_workflow(pool, &project, "incident-on-create", None, ON).await?;
    let table = find_table("Incident").ok_or("Incident")?;
    let mut ids = Vec::new();
    for is_private in [true, false] {
        let created = app
            .service
            .create(
                table,
                row(json!({
                    "title": "Checkout is failing",
                    "projectId": project,
                    "currentIncidentStateId": state.to_string(),
                    "incidentSeverityId": severity.to_string(),
                    "isPrivate": is_private,
                })),
                &in_project(&project),
                Vec::new(),
            )
            .await?;
        ids.push(
            created
                .record
                .get("_id")
                .cloned()
                .ok_or("the incident's id")?,
        );
    }
    let logs = run_logs(pool, &project).await?;
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert_scheduled(
        run_of(&logs, &on_create)?,
        &json!({ "data": { "_id": ids[1] } }),
    )?;
    Ok(())
}

/// What the server writes with SQL of its own on a private incident, and tells of afterwards,
/// starts no workflow either; the same write on a public one starts the workflows that watch
/// what it changed.
#[tokio::test]
async fn a_write_told_of_afterwards_starts_nothing_on_a_private_record() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let needs = seed_incident_needs(pool, &project).await?;
    let on_create = seed_workflow(pool, &project, "incident-on-create", None, ON).await?;
    let watches = json!({ "listen-on": { "rootCause": true } });
    let on_update = seed_workflow(pool, &project, "incident-on-update", Some(watches), ON).await?;
    let private = seed_incident(pool, &project, needs, true, false).await?;
    let public = seed_incident(pool, &project, needs, false, false).await?;
    for incident in [private, public] {
        app.service.announce_insert("Incident", &[incident]).await;
        for columns in [["rootCause"], ["showPostmortemOnStatusPage"]] {
            (app.service)
                .announce_update("Incident", &[incident], &columns)
                .await;
        }
    }
    let logs = run_logs(pool, &project).await?;
    assert_eq!(logs.len(), 2, "{logs:?}");
    for (workflow, trigger) in [(&on_create, "create"), (&on_update, "update")] {
        let run = run_of(&logs, workflow)?;
        let values = run.trigger_values.as_ref().ok_or("the run's values")?;
        assert_eq!(
            values["data"]["_id"],
            json!(public.to_string()),
            "{trigger}"
        );
    }
    Ok(())
}

/// The run of a test page of an on-call policy starts nothing, and a real one its own.
#[tokio::test]
async fn a_test_page_starts_no_workflow() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    for trigger in ["create", "update"] {
        let trigger = format!("on-call-duty-policy-execution-log-on-{trigger}");
        seed_workflow(pool, &project, &trigger, None, ON).await?;
    }
    let policy = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"OnCallDutyPolicy\" (\"_id\", version, \"projectId\", name, slug) \
         VALUES ($1, 1, $2::uuid, 'Database', $3)",
    )
    .bind(policy)
    .bind(&project)
    .bind(format!("database-{policy}"))
    .execute(pool)
    .await?;
    let table = "OnCallDutyPolicyExecutionLog";
    for (kind, expected) in [("Test Page", 0), ("Incident Created", 1)] {
        let run = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO \"OnCallDutyPolicyExecutionLog\" (\"_id\", version, \"projectId\", \"onCallDutyPolicyId\", \
             status, \"statusMessage\", \"userNotificationEventType\") \
             VALUES ($1, 1, $2::uuid, $3, 'Started', 'Started', $4)",
        )
        .bind(run)
        .bind(&project)
        .bind(policy)
        .bind(kind)
        .execute(pool)
        .await?;
        let updated = WorkflowTriggerEvent {
            trigger: "on-update".to_string(),
            data: row(json!({ "status": "Executing" })),
            ..created(table, run, &project)
        };
        for event in [created(table, run, &project), updated] {
            assert_eq!(
                app.emitter.start_runs(&event).await?.len(),
                expected,
                "{kind} {}",
                event.trigger
            );
        }
    }
    Ok(())
}

/// The plans billing holds projects to, by their price ids.
fn billing() -> PgAuthSettings {
    let plans = ["Free", "Growth", "Scale", "Enterprise"]
        .into_iter()
        .map(|name| SubscriptionPlan {
            name: name.to_string(),
            monthly_plan_id: format!("{}-monthly", name.to_lowercase()),
            yearly_plan_id: format!("{}-yearly", name.to_lowercase()),
        })
        .collect();
    PgAuthSettings {
        billing_enabled: true,
        subscription_plans: plans,
        ..PgAuthSettings::default()
    }
}

/// `count` runs of `workflow` in `project`, `status`, written `days_ago`.
async fn seed_runs(
    pool: &PgPool,
    (project, workflow): (&str, &str),
    count: i32,
    status: &str,
    days_ago: i32,
) -> TestResult {
    sqlx::query(
        "INSERT INTO \"WorkflowLog\" (version, \"projectId\", \"workflowId\", logs, \"workflowStatus\", \"createdAt\") \
         SELECT 1, $1::uuid, $2::uuid, '', $3, now() - make_interval(days => $4) FROM generate_series(1, $5)",
    )
    .bind(project)
    .bind(workflow)
    .bind(status)
    .bind(days_ago)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

fn label_run(workflow_id: &str) -> RunRequest {
    RunRequest {
        workflow_id: workflow_id.to_string(),
        return_values: row(json!({ "data": { "_id": Uuid::new_v4().to_string() } })),
        record_trigger_chain: Vec::new(),
    }
}

/// A plan that runs no workflows, one whose runs of the last 30 days are used up, and an unpaid
/// subscription each refuse the run, which its log row says, and queue nothing; the runs that
/// are refusals, unscheduled or older are not counted.
#[tokio::test]
async fn a_plan_that_allows_no_more_runs_refuses_them_in_their_log() -> TestResult {
    let Some(app) = App::start(billing()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let cases = [
        (Some("free-monthly"), None, 0, Some("Workflows do not run on the Free plan. Upgrade to the Growth plan or above to run them.".to_string())),
        (Some("growth-yearly"), Some("active"), 500, Some("Workflow cannot run because it already ran 500 in the last 30 days. Your current plan limit is 500".to_string())),
        (Some("growth-monthly"), Some("trialing"), 499, None),
        (Some("scale-monthly"), Some("canceled"), 0, Some(SUBSCRIPTION_UNPAID_REFUSAL.to_string())),
    ];
    for (plan, status, ran, refusal) in cases {
        let project = seed_project(pool, plan, status, false).await?;
        let workflow = seed_workflow(pool, &project, "label-on-create", None, ON).await?;
        seed_runs(pool, (&project, &workflow), ran, "Success", 1).await?;
        seed_runs(
            pool,
            (&project, &workflow),
            3,
            STATUS_WORKFLOW_COUNT_EXCEEDED,
            1,
        )
        .await?;
        seed_runs(pool, (&project, &workflow), 2, "Not Scheduled", 1).await?;
        seed_runs(pool, (&project, &workflow), 4, "Success", 31).await?;
        let jobs_before = jobs(pool).await?.len();
        let run = label_run(&workflow);
        let values = Value::Object(run.return_values.clone());
        let queued = app.runs.add_workflow_to_queue(run).await?;
        let logs = run_logs(pool, &project).await?;
        let log = logs.last().ok_or("the run's log row")?;
        match refusal {
            Some(refusal) => {
                assert_eq!(
                    queued,
                    QueuedRun::RefusedByPlan {
                        workflow_log_id: log.id.clone(),
                        refusal: refusal.clone()
                    }
                );
                assert_eq!(log.status, STATUS_WORKFLOW_COUNT_EXCEEDED);
                assert_logged(&log.logs, &refusal)?;
                assert_eq!(log.can_run_again, Some(true));
                assert_eq!(log.trigger_values.as_ref(), Some(&values));
                assert_eq!(jobs(pool).await?.len(), jobs_before);
            }
            None => {
                assert_eq!(
                    queued,
                    QueuedRun::Scheduled {
                        workflow_log_id: log.id.clone()
                    }
                );
                assert_scheduled(log, &values)?;
                assert_eq!(jobs(pool).await?.len(), jobs_before + 1);
            }
        }
    }

    // A project with no plan yet is refused as Node refuses it, and so is a blocked one,
    // before its plan is asked: neither writes a run.
    let no_plan = seed_project(pool, None, None, false).await?;
    let blocked = seed_project(pool, Some("growth-monthly"), None, true).await?;
    for (project, refusal) in [(no_plan, None), (blocked, Some(PROJECT_BLOCKED_MESSAGE))] {
        let workflow = seed_workflow(pool, &project, "label-on-create", None, ON).await?;
        let error = app
            .runs
            .add_workflow_to_queue(label_run(&workflow))
            .await
            .err()
            .ok_or("refused")?;
        match refusal {
            Some(refusal) => {
                assert!(matches!(error, RunQueueError::ProjectBlocked));
                assert_eq!(error.to_string(), refusal);
            }
            None => {
                assert!(matches!(error, RunQueueError::Store(_)), "{error:?}");
                assert!(error.to_string().contains("no plan yet"), "{error}");
            }
        }
        assert!(run_logs(pool, &project).await?.is_empty());
    }
    Ok(())
}

/// A run of a workflow that is not there, archived or turned off is refused with Node's words,
/// and writes nothing.
#[tokio::test]
async fn a_workflow_that_cannot_run_is_refused_with_nodes_words() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let archived = seed_workflow(
        pool,
        &project,
        "label-on-create",
        None,
        Seeded {
            is_archived: true,
            ..ON
        },
    )
    .await?;
    let off = seed_workflow(
        pool,
        &project,
        "label-on-create",
        None,
        Seeded {
            is_enabled: false,
            ..ON
        },
    )
    .await?;
    let deleted = seed_workflow(
        pool,
        &project,
        "label-on-create",
        None,
        Seeded {
            is_deleted: true,
            ..ON
        },
    )
    .await?;
    let cases = [
        (Uuid::new_v4().to_string(), "Workflow not found"),
        (deleted, "Workflow not found"),
        (archived, WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE),
        (off, TURNED_OFF),
    ];
    for (workflow, refusal) in cases {
        let error = app
            .runs
            .add_workflow_to_queue(label_run(&workflow))
            .await
            .err()
            .ok_or("refused")?;
        assert_eq!(error.to_string(), refusal);
    }
    assert!(run_logs(pool, &project).await?.is_empty());
    assert!(jobs(pool).await?.is_empty());
    Ok(())
}

/// A run that started with more than its log row keeps cannot be run again, and its job
/// carries all of it.
#[tokio::test]
async fn a_run_too_large_to_keep_cannot_be_run_again() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let workflow = seed_workflow(pool, &project, "label-on-create", None, ON).await?;
    let large = "x".repeat(MAX_TRIGGER_VALUES_LENGTH);
    let run = RunRequest {
        workflow_id: workflow.clone(),
        return_values: row(json!({ "data": { "note": large } })),
        record_trigger_chain: Vec::new(),
    };
    let values = Value::Object(run.return_values.clone());
    app.runs.add_workflow_to_queue(run).await?;
    let logs = run_logs(pool, &project).await?;
    let log = run_of(&logs, &workflow)?;
    assert_eq!(log.can_run_again, Some(false));
    assert_eq!(log.trigger_values, None);
    assert_queued(job_of(&jobs(pool).await?, log)?, log, &values)?;
    Ok(())
}

/// One write may reach very many workflows of a project whose plan runs none of them: each refused
/// run has its log row, and as many keep what they would have started with as
/// [`MAX_REFUSED_VALUES_LENGTH`] has room for.
#[tokio::test]
async fn the_refused_runs_of_one_write_keep_so_much_together() -> TestResult {
    let Some(app) = App::start(billing()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, Some("free-monthly"), None, false).await?;
    let have_room = MAX_REFUSED_VALUES_LENGTH / MAX_TRIGGER_VALUES_LENGTH;
    let listening = have_room + 2;
    for _ in 0..listening {
        seed_workflow(pool, &project, "label-on-update", None, ON).await?;
    }
    let description = "x".repeat(MAX_TRIGGER_VALUES_LENGTH - 1_000);
    let event = WorkflowTriggerEvent {
        trigger: "on-update".to_string(),
        data: row(json!({ "description": description })),
        ..created("Label", Uuid::new_v4(), &project)
    };
    // The next write has room of its own.
    for written in 1..=2 {
        let refused = app.emitter.start_runs(&event).await?;
        assert_eq!(refused.len(), listening);
        let (rows, can_run_again, kept): (i64, i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE \"canRunAgain\"), COUNT(\"triggerValues\") \
             FROM \"WorkflowLog\" WHERE \"workflowStatus\" = $1",
        )
        .bind(STATUS_WORKFLOW_COUNT_EXCEEDED)
        .fetch_one(pool)
        .await?;
        assert_eq!(rows, (written * listening) as i64);
        assert_eq!(kept, (written * have_room) as i64);
        assert_eq!(can_run_again, kept);
    }
    Ok(())
}

/// A job that cannot be queued is refused, and its run's log row stays scheduled, as Node
/// leaves it; the write that started it is done all the same.
#[tokio::test]
async fn a_run_whose_job_cannot_be_queued_is_refused() -> TestResult {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    // No job queue in this database.
    sqlx::query(r#"DROP TABLE "ou_jobs""#)
        .execute(&pool)
        .await?;
    let jobs = Arc::new(PgQueueBackend::new(pool.clone()));
    let app = App::wire(database, pool.clone(), PgAuthSettings::default(), jobs);
    let project = seed_project(&pool, None, None, false).await?;
    let workflow = seed_workflow(&pool, &project, "label-on-create", None, ON).await?;
    let label = create_label(&app, &project, "Queued").await?;
    let error = app
        .runs
        .add_workflow_to_queue(label_run(&workflow))
        .await
        .err()
        .ok_or("refused")?;
    assert!(matches!(error, RunQueueError::Queue(_)), "{error:?}");
    assert!(error
        .to_string()
        .starts_with("Failed to enqueue workflow job: "));
    let event = created("Label", Uuid::parse_str(&label)?, &project);
    let runs = app.emitter.start_runs(&event).await?;
    assert!(
        matches!(runs.as_slice(), [Err(RunQueueError::Queue(_))]),
        "{runs:?}"
    );
    let logs = run_logs(&pool, &project).await?;
    assert_eq!(logs.len(), 3);
    assert!(logs.iter().all(|log| log.status == STATUS_SCHEDULED));
    Ok(())
}

/// Whoever goes on with a record's create tells of it again, and two servers may at the same time:
/// each workflow that listens for it runs once, with one job.
#[tokio::test]
async fn a_new_records_workflows_start_once_however_often_it_is_told_of() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let listening = [
        seed_workflow(pool, &project, "label-on-create", None, ON).await?,
        seed_workflow(pool, &project, "label-on-create-or-update", None, ON).await?,
    ];
    let label = create_label(&app, &project, "Production").await?;
    let started = run_logs(pool, &project).await?;
    assert_eq!(started.len(), 2, "{started:?}");
    let new = WorkflowChange::new(created("Label", Uuid::parse_str(&label)?, &project));
    app.emitter.emit_change(&new).await?;
    assert_eq!(run_logs(pool, &project).await?, started);

    let other = WorkflowChange::new(created("Label", Uuid::new_v4(), &project));
    let told = || app.emitter.emit_change(&other);
    let (a, b, c, d) = tokio::join!(told(), told(), told(), told());
    for told in [a, b, c, d] {
        told?;
    }
    let runs = run_logs(pool, &project).await?;
    let queued = jobs(pool).await?;
    assert_eq!((runs.len(), queued.len()), (4, 4), "{runs:?} {queued:?}");
    for run in &runs {
        job_of(&queued, run)?;
    }
    for workflow in &listening {
        let records: BTreeSet<&str> = (runs.iter())
            .filter(|run| run.workflow_id == *workflow)
            .filter_map(|run| run.trigger_values.as_ref()?["data"]["_id"].as_str())
            .collect();
        assert_eq!(records, BTreeSet::from([label.as_str(), other.id.as_str()]));
    }
    Ok(())
}

/// While the workflows cannot be read, or the queue takes no job, who tells of a new record hears
/// that not all of its workflows started, and each starts once when it is told of again. A run that
/// is refused is not one to try again.
#[tokio::test]
async fn a_new_records_workflows_that_do_not_start_for_now_start_later() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let workflow = seed_workflow(pool, &project, "label-on-create", None, ON).await?;
    let new = WorkflowChange::new(created("Label", Uuid::new_v4(), &project));
    for table in ["Workflow", "ou_jobs"] {
        rename_table(pool, table, "away").await?;
        let told = app.emitter.emit_change(&new).await;
        rename_table(pool, "away", table).await?;
        assert!(
            matches!(told, Err(DbError::Database(_))),
            "{table}: {told:?}"
        );
        assert!(jobs(pool).await?.is_empty(), "{table}");
    }
    let waiting = run_logs(pool, &project).await?;
    app.emitter.emit_change(&new).await?;
    assert_eq!(run_logs(pool, &project).await?, waiting);
    let run = run_of(&waiting, &workflow)?;
    let values = json!({ "data": { "_id": new.event.record_id } });
    assert_scheduled(run, &values)?;
    let queued = jobs(pool).await?;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_queued(job_of(&queued, run)?, run, &values)?;

    let blocked = seed_project(pool, None, None, true).await?;
    seed_workflow(pool, &blocked, "label-on-create", None, ON).await?;
    let new = WorkflowChange::new(created("Label", Uuid::new_v4(), &blocked));
    app.emitter.emit_change(&new).await?;
    assert!(run_logs(pool, &blocked).await?.is_empty());
    Ok(())
}

async fn rename_table(pool: &PgPool, from: &str, to: &str) -> TestResult {
    let sql = format!("ALTER TABLE \"{from}\" RENAME TO \"{to}\"");
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// An event of a table the schema does not have, of a record the app cannot place in a
/// project, or that nothing listens for starts nothing; one whose reads fail starts nothing
/// either, and fails no write.
#[tokio::test]
async fn an_event_no_workflow_hears_starts_nothing() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    seed_workflow(pool, &project, "label-on-create", None, ON).await?;
    let label = Uuid::new_v4();
    let unplaced = [
        WorkflowTriggerEvent {
            table_name: "NoSuchTable".to_string(),
            ..created("Label", label, &project)
        },
        WorkflowTriggerEvent {
            table_name: "GlobalConfig".to_string(),
            tenant_id: None,
            ..created("Label", label, &project)
        },
        WorkflowTriggerEvent {
            tenant_id: None,
            ..created("Label", label, &project)
        },
        WorkflowTriggerEvent {
            trigger: "on-delete".to_string(),
            ..created("Label", label, &project)
        },
    ];
    for event in unplaced {
        assert!(app.emitter.start_runs(&event).await?.is_empty());
    }
    assert!(run_logs(pool, &project).await?.is_empty());

    pool.close().await;
    let event = created("Label", label, &project);
    assert!(app.emitter.start_runs(&event).await.is_err());
    app.emitter.emit_workflow(event).await;
    let error = app
        .runs
        .add_workflow_to_queue(label_run(&label.to_string()))
        .await
        .err()
        .ok_or("refused")?;
    assert!(format!("{error:?}").starts_with("Sql("), "{error}");
    assert!(!error.to_string().is_empty());
    assert!(format!("{:?}", app.emitter).starts_with("PgWorkflowTriggerEmitter { runs: PgRunQueue"));
    Ok(())
}

/// The worker runtime hands the job of a run to the handler of its name, on the `Workflow`
/// queue: the job the runner reads.
#[tokio::test]
async fn the_worker_runtime_hands_a_runs_job_to_its_runner() -> TestResult {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let runtime = WorkerRuntime::in_memory(config);
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    runtime.dictionary().register_handler(
        WORKFLOW_RUN_JOB_NAME,
        Some(150_000),
        ou_workers::cron::FnJobHandler::new("workflow run", move |ctx| {
            let kept = kept.clone();
            async move {
                kept.lock().push(ctx.payload);
                Ok(())
            }
        }),
    );
    runtime.open_boot_gate();
    let app = App::wire(
        database,
        pool.clone(),
        PgAuthSettings::default(),
        runtime.queue_backend().clone(),
    );
    let project = seed_project(&pool, None, None, false).await?;
    let workflow = seed_workflow(&pool, &project, "label-on-create", None, ON).await?;
    let run = label_run(&workflow);
    let values = Value::Object(run.return_values.clone());
    let queued = app.runs.add_workflow_to_queue(run).await?;
    match runtime.process_next_job(QueueName::Workflow).await? {
        Some(JobProcessOutcome::OneOff {
            job_name,
            succeeded,
            ..
        }) => {
            assert_eq!(job_name, WORKFLOW_RUN_JOB_NAME);
            assert!(succeeded);
        }
        other => return Err(format!("expected the run's job, got {other:?}").into()),
    }
    let logs = run_logs(&pool, &project).await?;
    let log = run_of(&logs, &workflow)?;
    assert_eq!(
        queued,
        QueuedRun::Scheduled {
            workflow_log_id: log.id.clone()
        }
    );
    let seen = seen.lock().clone();
    let [payload] = seen.as_slice() else {
        return Err(format!("one job, not {seen:?}").into());
    };
    let job = Job {
        queue: "Workflow".to_string(),
        payload: payload.clone(),
        max_attempts: 1,
        key: Some(log.id.clone()),
    };
    assert_queued(&job, log, &values)?;
    Ok(())
}

/// The job of a run, built without a database: Node's job, keyed by its log row.
#[test]
fn a_runs_job_is_nodes_job_on_the_workflow_queue() -> TestResult {
    let run = label_run("4d9c1f5e-8a3b-4c2d-9e7f-0a1b2c3d4e5f");
    let due_at = Utc::now();
    let job = workflow_run_job(&run, "log-id", due_at);
    assert_eq!(job.queue, QueueName::Workflow.as_str());
    assert_eq!(job.max_attempts, 1);
    assert_eq!(job.idempotency_key.as_deref(), Some("log-id"));
    assert_eq!(job.payload["dueAt"], json!(due_at.to_rfc3339()));
    assert_eq!(
        job.payload["data"]["data"],
        Value::Object(run.return_values)
    );
    Ok(())
}

/// The time before a run's log lines is Node's server's (`getCurrentDateAsFormattedString` with
/// seconds, in UTC), as Node wrote these.
#[test]
fn a_runs_log_time_is_written_as_nodes() -> TestResult {
    let node = [
        ("2026-12-13T17:05:09.123Z", "Dec 13, 2026, 17:05:09 UTC"),
        ("2026-01-02T03:04:05.000Z", "Jan 2, 2026, 03:04:05 UTC"),
        ("2026-07-04T00:00:00.000Z", "Jul 4, 2026, 00:00:00 UTC"),
        ("2026-12-31T23:59:59.999Z", "Dec 31, 2026, 23:59:59 UTC"),
    ];
    for (at, written) in node {
        let at = DateTime::parse_from_rfc3339(at)?.with_timezone(&Utc);
        assert_eq!(run_log_time(at), written);
    }
    Ok(())
}

/// The runs each plan allows in 30 days (`WorkflowPlan`), and what a run keeps to run again.
#[test]
fn plans_allow_nodes_runs_and_runs_keep_what_fits() {
    let allowed: Vec<i64> = [
        PlanType::Free,
        PlanType::Growth,
        PlanType::Scale,
        PlanType::Enterprise,
    ]
    .into_iter()
    .map(runs_allowed)
    .collect();
    assert_eq!(allowed, [0, 500, 2000, 9_999_999]);
    let kept = row(json!({ "data": { "_id": "1" }, "what-happened": "created" }));
    assert_eq!(
        run_again_values(&kept).as_deref(),
        Some("{\"data\":{\"_id\":\"1\"},\"what-happened\":\"created\"}")
    );
    // Counted in UTF-16 units, as JavaScript counts a string's length: `{"d":"…"}` is 8 of
    // them besides what it holds.
    let fits = row(json!({ "d": "\u{e9}".repeat(MAX_TRIGGER_VALUES_LENGTH - 8) }));
    assert!(run_again_values(&fits).is_some());
    let wide = row(json!({ "d": "\u{1F600}".repeat(MAX_TRIGGER_VALUES_LENGTH / 2 - 3) }));
    assert_eq!(run_again_values(&wide), None);
}

/// The lines of `source` from `start` to the first that is only `end`.
fn block<'a>(source: &'a str, start: &str, end: &str) -> Fallible<Vec<&'a str>> {
    let from = source
        .find(start)
        .ok_or_else(|| format!("{start} is in Node's source"))?;
    Ok(source[from..]
        .lines()
        .skip(1)
        .take_while(|line| line.trim() != end)
        .collect())
}

/// The quoted names on `lines`, in order.
fn quoted(lines: &[&str]) -> Vec<String> {
    lines
        .iter()
        .flat_map(|line| line.split('"').skip(1).step_by(2))
        .map(str::to_string)
        .collect()
}

/// The private records and their parts are Node's: `PRIVATE_RECORD_TABLES` and
/// `ALSO_PART_OF` as `PrivateRecordParts.ts` lists them, and every model whose
/// `@CanAccessIfCanReadOn` names one, as the schema Node's models compile to says.
#[test]
fn the_private_records_and_their_parts_are_nodes() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let parts = std::fs::read_to_string(
        root.join("packages/Common/Types/PrivateRecord/PrivateRecordParts.ts"),
    )?;
    let kinds = quoted(&block(&parts, "export const PRIVATE_RECORD_TABLES", "];")?);
    assert_eq!(kinds, PRIVATE_RECORD_KINDS);

    let mut node_parts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut model = String::new();
    for line in block(&parts, "export const ALSO_PART_OF", "};")? {
        let line = line.trim();
        if let Some((name, rest)) = line.split_once(':') {
            model = name.trim().to_string();
            node_parts
                .entry(model.clone())
                .or_default()
                .extend(quoted(&[rest]));
        } else {
            node_parts
                .entry(model.clone())
                .or_default()
                .extend(quoted(&[line]));
        }
    }
    let ours: BTreeMap<String, Vec<String>> = ALSO_PART_OF
        .iter()
        .map(|(table, keys)| {
            (
                table.to_string(),
                keys.iter().map(|key| key.to_string()).collect(),
            )
        })
        .collect();
    assert_eq!(ours, node_parts);

    let ir = ou_schema_ir::SchemaIrDocument::from_path(
        &root.join(ou_schema_ir::DEFAULT_SCHEMA_IR_REL_PATH),
    )?;
    let mut read_through = BTreeSet::new();
    for model in &ir.postgres_models {
        let Some(relation) = model.can_access_if_can_read_on.as_deref() else {
            continue;
        };
        let target = model
            .relations
            .iter()
            .find(|candidate| candidate.property_name == relation)
            .map(|candidate| candidate.target_table.as_str());
        if target.is_some_and(|target| PRIVATE_RECORD_KINDS.contains(&target)) {
            read_through.insert((model.table_name.clone(), relation.to_string()));
        }
    }
    let ours: BTreeSet<(String, String)> = READ_THROUGH
        .iter()
        .map(|(table, relation)| (table.to_string(), relation.to_string()))
        .collect();
    assert_eq!(ours, read_through);
    Ok(())
}

/// Every part reads its record by the key Node reads it by, and a record reads itself.
#[test]
fn every_part_reads_its_record_by_its_key() -> TestResult {
    let table = |name: &str| find_table(name).ok_or_else(|| format!("{name} is in the schema"));
    assert_eq!(
        private_record_columns(table("Incident")?),
        [PrivateRecordColumn {
            record_table: "Incident",
            column: "_id",
            is_record: true
        }]
    );
    assert_eq!(
        private_record_columns(table("IncidentEpisodeMember")?),
        [
            PrivateRecordColumn {
                record_table: "Incident",
                column: "incidentId",
                is_record: false
            },
            PrivateRecordColumn {
                record_table: "IncidentEpisode",
                column: "incidentEpisodeId",
                is_record: false
            },
        ]
    );
    assert!(private_record_columns(table("Label")?).is_empty());
    for (name, _) in READ_THROUGH {
        assert_eq!(
            private_record_columns(table(name)?).len(),
            1 + ALSO_PART_OF
                .iter()
                .filter(|(part, _)| part == name)
                .map(|(_, keys)| keys.len())
                .sum::<usize>(),
            "{name}"
        );
    }
    for (name, keys) in ALSO_PART_OF {
        let columns = private_record_columns(table(name)?);
        for key in *keys {
            assert!(
                columns.iter().any(|column| column.column == *key),
                "{name}.{key}"
            );
        }
    }
    Ok(())
}

/// #14146: Updates emit workflow events ONLY for rows whose stored values actually changed,
/// report only changed columns (including M2M list diffs and `updatedCustomFields`), honor
/// `heardOnlyWhereWatched`, and suppress `-on-create-or-update` when `isPartOfCreate` is true.
#[tokio::test]
async fn updates_report_only_changed_columns_m2m_custom_fields_and_event_flags() -> TestResult {
    let Some(app) = App::start(PgAuthSettings::default()).await? else {
        return Ok(());
    };
    let pool = &app.pool;
    let project = seed_project(pool, None, None, false).await?;
    let needs = seed_incident_needs(pool, &project).await?;

    // Seed an incident + two labels so we can test scalar diffs, M2M list diffs, and customFields.<k>.
    let label_table = find_table("Label").ok_or("Label")?;
    let l1_created = app
        .service
        .create(
            label_table,
            row(json!({ "projectId": project, "name": "L1", "color": "#111111" })),
            &in_project(&project),
            Vec::new(),
        )
        .await?;
    let l1_id = Uuid::parse_str(l1_created.record["_id"].as_str().ok_or("l1 _id")?)?;
    let l2_created = app
        .service
        .create(
            label_table,
            row(json!({ "projectId": project, "name": "L2", "color": "#222222" })),
            &in_project(&project),
            Vec::new(),
        )
        .await?;
    let l2_id = Uuid::parse_str(l2_created.record["_id"].as_str().ok_or("l2 _id")?)?;

    let inc_table = find_table("Incident").ok_or("Incident")?;
    let inc_created = app
        .service
        .create(
            inc_table,
            row(json!({
                "projectId": project,
                "title": "Checkout latency",
                "description": "Initial",
                "currentIncidentStateId": needs.0,
                "incidentSeverityId": needs.1,
                "customFields": { "region": "us-east", "tier": "gold" },
                "isPrivate": false,
                "labels": [l1_id.to_string()],
            })),
            &in_project(&project),
            Vec::new(),
        )
        .await?;
    let inc_id = Uuid::parse_str(inc_created.record["_id"].as_str().ok_or("inc _id")?)?;

    // Register workflows AFTER creating fixtures so counts start at 0.
    let watches_nothing = seed_workflow(pool, &project, "incident-on-update", None, ON).await?;
    let watches_title = seed_workflow(
        pool,
        &project,
        "incident-on-update",
        Some(json!({ "listen-on": { "title": true } })),
        ON,
    )
    .await?;
    let watches_labels = seed_workflow(
        pool,
        &project,
        "incident-on-update",
        Some(json!({ "listen-on": { "labels": true } })),
        ON,
    )
    .await?;
    let watches_cf_region = seed_workflow(
        pool,
        &project,
        "incident-on-update",
        Some(json!({ "listen-on": { "customFields.region": true } })),
        ON,
    )
    .await?;
    let watches_cf_tier = seed_workflow(
        pool,
        &project,
        "incident-on-update",
        Some(json!({ "listen-on": { "customFields.tier": true } })),
        ON,
    )
    .await?;
    let create_or_update =
        seed_workflow(pool, &project, "incident-on-create-or-update", None, ON).await?;

    // 1. No-op scalar + M2M + customFields update (same stored values) starts ZERO workflows!
    app.service
        .update_one_by_id(
            inc_table,
            inc_id,
            row(json!({
                "title": "Checkout latency",
                "description": "Initial",
                "customFields": { "tier": "gold", "region": "us-east" },
                "labels": [l1_id.to_string()],
            })),
            None,
            &in_project(&project),
        )
        .await?;
    assert!(
        run_logs(pool, &project).await?.is_empty(),
        "no-op update must start zero workflows"
    );

    // 2. Partial update: title unchanged, description changed -> ONLY description is in updatedFields!
    // watches_title must NOT fire; watches_nothing and create_or_update MUST fire.
    app.service
        .update_one_by_id(
            inc_table,
            inc_id,
            row(json!({ "title": "Checkout latency", "description": "Updated desc" })),
            None,
            &in_project(&project),
        )
        .await?;
    let logs = run_logs(pool, &project).await?;
    assert_eq!(
        logs.len(),
        2,
        "only watches_nothing + create_or_update should fire: {logs:?}"
    );
    let run_all = run_of(&logs, &watches_nothing)?;
    let updated_fields = &run_all.trigger_values.as_ref().ok_or("trigger values")?["data"]
        ["miscData"]["updatedFields"];
    assert_eq!(updated_fields, &json!({ "description": "Updated desc" }));

    // 3. customFields update changing ONLY `tier` -> watches_cf_tier fires, watches_cf_region does NOT!
    let before_cf = logs.len();
    app.service
        .update_one_by_id(
            inc_table,
            inc_id,
            row(json!({ "customFields": { "region": "us-east", "tier": "platinum" } })),
            None,
            &in_project(&project),
        )
        .await?;
    let logs = run_logs(pool, &project).await?;
    let cf_logs = &logs[before_cf..];
    assert!(
        cf_logs.iter().any(|l| l.workflow_id == watches_cf_tier),
        "watches_cf_tier must fire: {cf_logs:?}"
    );
    assert!(
        !cf_logs.iter().any(|l| l.workflow_id == watches_cf_region),
        "watches_cf_region must NOT fire when only tier changed: {cf_logs:?}"
    );
    let tier_run = run_of(cf_logs, &watches_cf_tier)?;
    assert_eq!(
        tier_run.trigger_values.as_ref().ok_or("tv")?["data"]["miscData"]["updatedCustomFields"],
        json!(["tier"])
    );

    // 4. M2M incremental addToList adding an already-present ID is a no-op -> zero workflows!
    let before_noop_m2m = logs.len();
    let mut noop_list: ListChanges = BTreeMap::new();
    noop_list.insert(
        "labels".to_string(),
        ListChange {
            add: vec![l1_id],
            remove: Vec::new(),
        },
    );
    app.service
        .update_one_by_id(
            inc_table,
            inc_id,
            Map::new(),
            Some(noop_list),
            &in_project(&project),
        )
        .await?;
    assert_eq!(
        run_logs(pool, &project).await?.len(),
        before_noop_m2m,
        "adding already-present M2M id must not start workflows"
    );

    // 5. M2M incremental addToList adding l2_id -> watches_labels fires!
    let mut add_list: ListChanges = BTreeMap::new();
    add_list.insert(
        "labels".to_string(),
        ListChange {
            add: vec![l2_id],
            remove: Vec::new(),
        },
    );
    app.service
        .update_one_by_id(
            inc_table,
            inc_id,
            Map::new(),
            Some(add_list),
            &in_project(&project),
        )
        .await?;
    let logs = run_logs(pool, &project).await?;
    let m2m_logs = &logs[before_noop_m2m..];
    assert!(
        m2m_logs.iter().any(|l| l.workflow_id == watches_labels),
        "watches_labels must fire when l2 is added: {m2m_logs:?}"
    );

    // 6. heard_only_where_watched = true on title update -> ONLY watches_title fires (NOT watches_nothing or create_or_update)!
    let before_heard = logs.len();
    let mut watched_only = UpdateBy::by_id(
        inc_id,
        row(json!({ "title": "Bookkeeping title" })),
        in_project(&project),
    );
    watched_only.heard_only_where_watched = true;
    app.service.update_by(inc_table, watched_only).await?;
    let logs = run_logs(pool, &project).await?;
    let heard_logs = &logs[before_heard..];
    assert_eq!(
        heard_logs.len(),
        1,
        "heard_only_where_watched must reach ONLY watches_title: {heard_logs:?}"
    );
    assert_eq!(heard_logs[0].workflow_id, watches_title);

    // 7. is_part_of_create = true -> on-update fires, on-create-or-update is skipped!
    let before_part = logs.len();
    let part_event = WorkflowTriggerEvent {
        table_name: "Incident".to_string(),
        trigger: "on-update".to_string(),
        record_id: inc_id.to_string(),
        tenant_id: Some(project.clone()),
        data: row(json!({ "title": "Create-hook update" })),
        is_part_of_create: true,
        heard_only_where_watched: false,
        updated_custom_fields: None,
        trigger_chain: Vec::new(),
    };
    app.emitter.start_runs(&part_event).await?;
    let logs = run_logs(pool, &project).await?;
    let part_logs = &logs[before_part..];
    assert!(
        part_logs.iter().any(|l| l.workflow_id == watches_nothing),
        "on-update still hears is_part_of_create"
    );
    assert!(
        part_logs.iter().any(|l| l.workflow_id == watches_title),
        "watched on-update still hears is_part_of_create"
    );
    assert!(
        !part_logs.iter().any(|l| l.workflow_id == create_or_update),
        "on-create-or-update MUST skip is_part_of_create: {part_logs:?}"
    );

    Ok(())
}
