//! The workflows that wait for what the server does itself (#17122), on the server as it is
//! composed: its own workers move a page on, fire a burn rate rule and find a missed deadline,
//! and each of them starts the workflow that listens for it. So does each new record, once, also
//! where a server stopped while it created it (#18198), and an action item that is added
//! (#16786) or closed (#18694).

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_ai::code_fix::fix_pull_request_read::{
    FixPullRequestRead, FixPullRequestReads, FixPullRequestRow, RunTaskTypes,
};
use ou_app::features::Composition;
use ou_app::workers;
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
    WorkflowChange, WorkflowTriggerEmitter, WorkflowTriggerEvent,
};
use ou_testkit::or_skip;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

use crate::support::{composition, logged, on_a_stack_of_its_own, Services, TestResult, LIMIT};

mod changes;

/// What the evaluation of an SLO over a monitor's uptime writes.
const SLO_TABLES: [&str; 3] = ["MetricItemV3", "SloHistory", "SpanItemV3"];

async fn execute(pool: &PgPool, sql: String) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    execute(
        pool,
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{project}', 1, 'Triggers', 'triggers-{project}')"#
        ),
    )
    .await?;
    Ok(project)
}

/// A workflow of `project` that is on and listens on `trigger` for a change of `columns`, as the
/// Dashboard saves it.
async fn listen(pool: &PgPool, project: Uuid, trigger: &str, columns: &[&str]) -> TestResult<Uuid> {
    let workflow = Uuid::new_v4();
    let listen_on: Map<String, Value> = (columns.iter())
        .map(|column| ((*column).to_owned(), json!(true)))
        .collect();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled",
               "isArchived", "triggerId", "triggerArguments")
           VALUES ($1, 1, $2, $3, $4, true, false, $3, $5)"#,
    )
    .bind(workflow)
    .bind(project)
    .bind(trigger)
    .bind(format!("workflow-{workflow}"))
    .bind(json!({ "listen-on": listen_on }))
    .execute(pool)
    .await?;
    Ok(workflow)
}

/// How often `workflow` has been started.
async fn runs_of(pool: &PgPool, workflow: Uuid) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "WorkflowLog" WHERE "workflowId" = $1"#)
            .bind(workflow)
            .fetch_one(pool)
            .await?,
    )
}

/// An incident somebody acknowledged, whose on-call policy still runs and whose time to be
/// resolved is over.
async fn seed_acknowledged_incident(pool: &PgPool, project: Uuid) -> TestResult {
    let [created, acknowledged, resolved, severity, incident, policy, rule] =
        [(); 7].map(|()| Uuid::new_v4());
    let (began, answered) = (
        Utc::now() - Duration::hours(3),
        Utc::now() - Duration::hours(2),
    );
    let (began, answered) = (began.to_rfc3339(), answered.to_rfc3339());
    let over = (Utc::now() - Duration::hours(1)).to_rfc3339();
    execute(
        pool,
        format!(
            r##"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ('{created}', 1, '{project}', 'Identified', 'identified', '#dc2626', 1, true, false, false),
                      ('{acknowledged}', 1, '{project}', 'Acknowledged', 'acknowledged', '#eab308', 2, false, true, false),
                      ('{resolved}', 1, '{project}', 'Resolved', 'resolved', '#22c55e', 3, false, false, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{project}', 'Critical', 'critical', '#dc2626', 1);
               INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               VALUES ('{incident}', 1, '{project}', 'Checkout is down', 'incident-{incident}', '{acknowledged}', '{severity}');
               INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{policy}', 1, '{project}', 'Payments', 'policy-{policy}');
               INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
                   "status", "statusMessage", "userNotificationEventType", "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes")
               VALUES (gen_random_uuid(), 1, '{project}', '{policy}', '{incident}', 'Executing', 'Paged the first level.', 'Incident Created', '{began}', 5);
               INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "resolutionTimeInMinutes")
               VALUES ('{rule}', 1, '{project}', 'Critical', 1, true, 120);
               INSERT INTO "IncidentSla" ("_id", "version", "projectId", "incidentId", "incidentSlaRuleId", "status", "slaStartedAt", "respondedAt", "resolutionDeadline")
               VALUES (gen_random_uuid(), 1, '{project}', '{incident}', '{rule}', 'On Track', '{began}', '{answered}', '{over}')"##
        ),
    )
    .await
}

/// An SLO over a monitor that has been down for an hour, with a burn rate rule that fires.
async fn seed_burning_slo(pool: &PgPool, project: Uuid) -> TestResult {
    let [operational, offline, monitor, slo, severity] = [(); 5].map(|()| Uuid::new_v4());
    let day_ago = (Utc::now() - Duration::hours(24)).to_rfc3339();
    let hour_ago = (Utc::now() - Duration::hours(1)).to_rfc3339();
    execute(
        pool,
        format!(
            r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
               VALUES ('{operational}', 1, '{project}', 'Operational', 'operational', '#22c55e', true, false, 1),
                      ('{offline}', 1, '{project}', 'Offline', 'offline', '#ef4444', false, true, 2);
               INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ('{monitor}', 1, '{project}', 'Checkout API', 'monitor-{monitor}', 'Website', '{offline}');
               INSERT INTO "MonitorStatusTimeline" ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "isMonitoringOff", "isOwnerNotified")
               VALUES (gen_random_uuid(), 1, '{project}', '{monitor}', '{operational}', '{day_ago}', '{hour_ago}', false, true),
                      (gen_random_uuid(), 1, '{project}', '{monitor}', '{offline}', '{hour_ago}', NULL, false, true);
               INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "isCreatedState", "isResolvedState", "order")
               VALUES (gen_random_uuid(), 1, '{project}', 'Triggered', '#ef4444', true, false, 1),
                      (gen_random_uuid(), 1, '{project}', 'Resolved', '#22c55e', false, true, 2);
               INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{project}', 'Critical', 'critical', '#ef4444', 1);
               INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage", "windowType", "windowDays", "isEnabled", "atRiskThresholdPercentage")
               VALUES ('{slo}', 1, '{project}', 'Checkout availability', 'slo-{slo}', 'Monitor Uptime', 99.0, 'Rolling', 1, true, 20);
               INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
               VALUES ('{slo}', '{monitor}');
               INSERT INTO "ServiceLevelObjectiveBurnRateRule" ("_id", "version", "projectId", "serviceLevelObjectiveId", "name",
                   "burnRateThreshold", "longWindowInMinutes", "shortWindowInMinutes", "isEnabled", "shouldCreateAlert", "autoResolveAlert", "alertSeverityId")
               VALUES (gen_random_uuid(), 1, '{project}', '{slo}', 'Fast burn', 5.0, 60, 5, true, true, true, '{severity}')"##
        ),
    )
    .await
}

/// A page that moves on starts the workflow of "Tell Slack when an on-call policy changes
/// status", a burn rate rule that fires the ones that turn a LaunchDarkly or an Unleash flag off,
/// and a missed deadline one on the incident's SLA: each once, from the job the server runs.
#[tokio::test]
async fn what_the_servers_jobs_change_starts_the_workflows_that_wait_for_it() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let (clickhouse, _) = or_skip!(fresh_clickhouse_tables(&SLO_TABLES).await?);
    let comp = composition(&services, &[("CLICKHOUSE_DATABASE", clickhouse.database())]).await?;
    let pool = comp.datastores.postgres.clone();
    let project = seed_project(&pool).await?;
    seed_acknowledged_incident(&pool, project).await?;
    seed_burning_slo(&pool, project).await?;
    let fired = ["lastAlertCreatedAt", "lastIncidentCreatedAt"];
    let mut waiting = Vec::new();
    for (job, trigger, columns) in [
        (
            "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
            "on-call-duty-policy-execution-log-on-update",
            &["status"][..],
        ),
        (
            "Slo:EvaluateSlos",
            "service-level-objective-burn-rate-rule-on-update",
            &fired[..],
        ),
        (
            "IncidentSla:CheckSlaBreaches",
            "incident-sla-on-update",
            &["status"][..],
        ),
    ] {
        waiting.push((job, listen(&pool, project, trigger, columns).await?));
    }

    workers::ensure_queue(&pool).await?;
    let jobs = workers::start(&comp).await?;
    for (job, workflow) in waiting {
        assert_eq!(runs_of(&pool, workflow).await?, 0, "{job}");
        let handler = (jobs.runtime.dictionary().get_handler(job)).ok_or("the job's handler")?;
        for _ in 0..2 {
            let run = WorkerJobContext::new(job, QueueName::Worker, json!({}), JobDeadline::none());
            handler.run(run).await?;
        }
        // The server's own schedule may have taken the first of them: it ends in a moment.
        let started = tokio::time::timeout(LIMIT, async {
            while runs_of(&pool, workflow).await? == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            runs_of(&pool, workflow).await
        });
        let runs = (started.await).map_err(|_| format!("{job} started no workflow"))??;
        assert_eq!(runs, 1, "{job}");
    }
    comp.gate.begin_shutdown();
    let _report = tokio::time::timeout(LIMIT, jobs.driver).await???;
    Ok(())
}

/// A row written in a crate that holds only a pool is told through the service the server
/// installed when it was composed.
#[tokio::test]
async fn a_writer_with_only_a_pool_starts_workflows_through_the_servers_service() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let comp = composition(&services, &[]).await?;
    let pool = comp.datastores.postgres.clone();
    workers::ensure_queue(&pool).await?;
    let project = seed_project(&pool).await?;
    let workflow = listen(&pool, project, "label-on-create", &[]).await?;
    let label = Uuid::new_v4();
    execute(
        &pool,
        format!(
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ('{label}', 1, '{project}', 'Production', 'label-{label}', '#ff0000')"##
        ),
    )
    .await?;
    assert_eq!(runs_of(&pool, workflow).await?, 0);
    ou_db_pg::announce_insert("Label", &[label]).await;
    assert_eq!(runs_of(&pool, workflow).await?, 1);
    comp.gate.begin_shutdown();
    Ok(())
}

/// What goes wrong where the workflows that wait for a write start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trouble {
    None,
    /// The server stops before they start.
    StopBefore,
    /// The server stops right after they started.
    StopAfter,
    /// They cannot be started for a moment.
    Failure,
}

const TROUBLES: [Trouble; 4] = [
    Trouble::None,
    Trouble::StopBefore,
    Trouble::StopAfter,
    Trouble::Failure,
];

/// The server's emitter, with `trouble` where the workflows that wait for a write of `table`
/// start: what makes up for it is what the server left.
struct Troubled {
    real: Arc<dyn WorkflowTriggerEmitter>,
    table: &'static str,
    trouble: Trouble,
    stopped: Notify,
}

#[async_trait]
impl WorkflowTriggerEmitter for Troubled {
    async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
        if event.table_name != self.table || self.trouble == Trouble::None {
            self.real.emit_workflow(event).await;
        }
    }

    async fn emit_change(&self, change: &WorkflowChange) -> Result<(), DbError> {
        if change.event.table_name != self.table || self.trouble == Trouble::None {
            return self.real.emit_change(change).await;
        }
        match self.trouble {
            Trouble::Failure => return Err(DbError::Database("no connection".to_string())),
            Trouble::StopAfter => self.real.emit_change(change).await?,
            Trouble::StopBefore | Trouble::None => {}
        }
        self.stopped.notify_one();
        std::future::pending().await
    }

    async fn is_awaited(&self, event: &WorkflowTriggerEvent) -> bool {
        self.real.is_awaited(event).await
    }
}

/// Has another server than the one of `comp`, which has `trouble` where the workflows that wait
/// for a write of `table` start, do `work`.
async fn in_trouble(
    comp: &Composition,
    (table, trouble): (&'static str, Trouble),
    work: impl AsyncFnOnce(PgService) -> TestResult,
) -> TestResult {
    let emitter = Arc::new(Troubled {
        real: comp.database.emitters().workflow,
        table,
        trouble,
        stopped: Notify::new(),
    });
    let config = PgServiceConfig {
        workflow_emitter: Some(emitter.clone()),
        ..comp.database.config()
    };
    let executor = SqlxPgExecutor::new(comp.datastores.postgres.clone(), None);
    let service = PgService::new(Arc::new(executor), config);
    let stops = matches!(trouble, Trouble::StopBefore | Trouble::StopAfter);
    tokio::select! {
        done = work(service) => {
            done?;
            assert!(!stops, "{trouble:?}: the work came to its end");
        }
        () = emitter.stopped.notified() => assert!(stops, "{trouble:?}"),
    }
    Ok(())
}

async fn create(service: &PgService, table: &str, record: Value) -> TestResult {
    let table = find_table(table).ok_or("the record's table")?;
    let record = record.as_object().cloned().unwrap_or_default();
    let root = InteractionProps::root();
    service.create(table, record, &root, Vec::new()).await?;
    Ok(())
}

/// Waits until the server has done what the follow-up jobs of records ask for, which are due at
/// once, and every run has ended.
async fn follow_up(pool: &PgPool) -> TestResult {
    let done = tokio::time::timeout(LIMIT, async {
        loop {
            let left: i64 = sqlx::query_scalar(
                r#"SELECT (SELECT COUNT(*) FROM "ou_jobs"
                           WHERE "queue" = 'RecordCreatedFollowUp'
                             AND "status" IN ('queued', 'running'))
                        + (SELECT COUNT(*) FROM "WorkflowLog"
                           WHERE "workflowStatus" IN ('Scheduled', 'Running'))"#,
            )
            .fetch_one(pool)
            .await?;
            if left == 0 {
                return Ok::<(), sqlx::Error>(());
            }
            sqlx::query(
                r#"UPDATE "ou_jobs" SET "available_at" = NOW()
                   WHERE "queue" = 'RecordCreatedFollowUp' AND "status" = 'queued'
                     AND "available_at" > NOW()"#,
            )
            .execute(pool)
            .await?;
            sqlx::query("SELECT pg_notify('ou_jobs_available', 'RecordCreatedFollowUp')")
                .execute(pool)
                .await?;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });
    (done.await).map_err(|_| "a record's follow-up job or a run did not end")??;
    Ok(())
}

/// The states a new record of each kind needs, and a severity of incidents and one of alerts,
/// which have one id.
async fn seed_states_and_severity(pool: &PgPool, project: Uuid) -> TestResult<Uuid> {
    let severity = Uuid::new_v4();
    execute(
        pool,
        format!(
            r##"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES (gen_random_uuid(), 1, '{project}', 'Identified', 'identified', '#dc2626', 1, true, false, false),
                      (gen_random_uuid(), 1, '{project}', 'Acknowledged', 'acknowledged', '#eab308', 2, false, true, false),
                      (gen_random_uuid(), 1, '{project}', 'Resolved', 'resolved', '#22c55e', 3, false, false, true);
               INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES (gen_random_uuid(), 1, '{project}', 'Identified', '#dc2626', 1, true, false, false),
                      (gen_random_uuid(), 1, '{project}', 'Acknowledged', '#eab308', 2, false, true, false),
                      (gen_random_uuid(), 1, '{project}', 'Resolved', '#22c55e', 3, false, false, true);
               INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order",
                   "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState")
               VALUES (gen_random_uuid(), 1, '{project}', 'Scheduled', 'scheduled', '#3b82f6', 1, true, false, false, false),
                      (gen_random_uuid(), 1, '{project}', 'Ongoing', 'ongoing', '#eab308', 2, false, true, false, false),
                      (gen_random_uuid(), 1, '{project}', 'Ended', 'ended', '#22c55e', 3, false, false, true, false),
                      (gen_random_uuid(), 1, '{project}', 'Completed', 'completed', '#22c55e', 4, false, false, false, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{project}', 'Critical', 'critical', '#dc2626', 1);
               INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{project}', 'Critical', 'critical', '#dc2626', 1)"##
        ),
    )
    .await?;
    Ok(severity)
}

/// A new incident, alert, episode and maintenance event starts the workflow that listens for it
/// once: when its create ends as usual, when its server stops before or right after the workflow
/// started, and when it could not be started for a moment. The server that is left makes up for it.
#[test]
fn a_new_record_starts_its_workflow_once_whatever_its_create_meets() -> TestResult {
    on_a_stack_of_its_own(|| async {
        logged();
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let comp = composition(&services, &[]).await?;
        let pool = comp.datastores.postgres.clone();
        workers::ensure_queue(&pool).await?;
        let project = seed_project(&pool).await?;
        let severity = seed_states_and_severity(&pool, project).await?;
        let jobs = workers::start(&comp).await?;
        for (table, trigger, more) in [
            (
                "Incident",
                "incident-on-create",
                json!({ "incidentSeverityId": severity }),
            ),
            (
                "Alert",
                "alert-on-create",
                json!({ "alertSeverityId": severity }),
            ),
            (
                "IncidentEpisode",
                "incident-episode-on-create",
                json!({ "incidentSeverityId": severity }),
            ),
            (
                "AlertEpisode",
                "alert-episode-on-create",
                json!({ "alertSeverityId": severity }),
            ),
            (
                "ScheduledMaintenance",
                "scheduled-maintenance-on-create",
                json!({
                    "startsAt": "2090-01-05T10:00:00.000Z",
                    "endsAt": "2090-01-05T12:00:00.000Z",
                }),
            ),
        ] {
            let workflow = listen(&pool, project, trigger, &[]).await?;
            for (created_before, trouble) in TROUBLES.into_iter().enumerate() {
                let mut record = more.clone();
                record["projectId"] = json!(project);
                record["title"] = json!(format!("Checkout {trouble:?}"));
                in_trouble(&comp, (table, trouble), async |service| {
                    create(&service, table, record).await
                })
                .await?;
                follow_up(&pool).await?;
                assert_eq!(
                    runs_of(&pool, workflow).await?,
                    i64::try_from(created_before)? + 1,
                    "{table}, {trouble:?}"
                );
            }
        }
        comp.gate.begin_shutdown();
        let _report = tokio::time::timeout(LIMIT, jobs.driver).await???;
        Ok(())
    })
}

/// A resolved incident of `project`, whose postmortem gets action items.
async fn seed_resolved_incident(
    pool: &PgPool,
    (project, severity): (Uuid, Uuid),
    is_private: bool,
) -> TestResult<Uuid> {
    let incident = Uuid::new_v4();
    execute(
        pool,
        format!(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "isPrivate",
                   "currentIncidentStateId", "incidentSeverityId")
               SELECT '{incident}', 1, '{project}', 'Checkout is down', 'incident-{incident}', {is_private},
                      "_id", '{severity}'
                 FROM "IncidentState" WHERE "projectId" = '{project}' AND "isResolvedState""#
        ),
    )
    .await?;
    Ok(incident)
}

/// A new action item starts the workflow that waits for one, which can file a ticket for it: the
/// way to keep another tracker in step. An item of a private incident starts none, so its text
/// stays in OneUptime.
#[test]
fn a_new_action_item_starts_the_workflow_that_waits_for_it() -> TestResult {
    on_a_stack_of_its_own(|| async {
        logged();
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let comp = composition(&services, &[]).await?;
        let pool = comp.datastores.postgres.clone();
        workers::ensure_queue(&pool).await?;
        let project = seed_project(&pool).await?;
        let severity = seed_states_and_severity(&pool, project).await?;
        let trigger = "incident-postmortem-action-item-on-create";
        let workflow = listen(&pool, project, trigger, &[]).await?;
        let service = comp.database.service();
        for (is_private, title, runs) in [
            (false, "Raise the pool", 1),
            (false, "Tell the shops", 2),
            (true, "Rotate the key", 2),
        ] {
            let incident = seed_resolved_incident(&pool, (project, severity), is_private).await?;
            let item = json!({
                "projectId": project, "incidentId": incident, "title": title, "priority": "High",
            });
            create(&service, "IncidentPostmortemActionItem", item).await?;
            assert_eq!(runs_of(&pool, workflow).await?, runs, "{title}");
        }
        comp.gate.begin_shutdown();
        Ok(())
    })
}

/// A postmortem action item is closed by the pull request that did it or by a person, and each
/// workflow that waits for it starts once: one that waits for any change, and one that waits for
/// when it was closed. An item of a private incident starts none.
#[test]
fn a_closed_action_item_starts_the_workflows_that_wait_for_it_once() -> TestResult {
    on_a_stack_of_its_own(|| async {
        logged();
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let comp = composition(&services, &[]).await?;
        let pool = comp.datastores.postgres.clone();
        workers::ensure_queue(&pool).await?;
        let project = seed_project(&pool).await?;
        let severity = seed_states_and_severity(&pool, project).await?;
        let trigger = "incident-postmortem-action-item-on-update";
        let waiting = [
            listen(&pool, project, trigger, &[]).await?,
            listen(&pool, project, trigger, &["closedAt"]).await?,
        ];
        let items = find_table("IncidentPostmortemActionItem").ok_or("the action items")?;
        let service = comp.database.service();
        let reads = FixPullRequestReads::new(pool.clone(), Arc::clone(&service));
        for (is_private, once_merged, once_closed) in [(false, 1, 2), (true, 2, 2)] {
            let incident = seed_resolved_incident(&pool, (project, severity), is_private).await?;
            let [run, pull_request, merged, closed] = [(); 4].map(|()| Uuid::new_v4());
            execute(
                &pool,
                format!(
                    r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType")
                       VALUES ('{run}', 1, '{project}', 'CodeFix', 'Completed', 'CodeRequest');
                       INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "aiRunId", "title",
                           "pullRequestState", "pullRequestNumber")
                       VALUES ('{pull_request}', 1, '{project}', '{run}', 'Retry the queue', 'open', 7);
                       INSERT INTO "IncidentPostmortemActionItem" ("_id", "version", "projectId", "incidentId", "title",
                           "status", "codeTaskId")
                       VALUES ('{merged}', 1, '{project}', '{incident}', 'Retry the queue', 'Open', '{run}'),
                              ('{closed}', 1, '{project}', '{incident}', 'Tell the shops', 'Open', NULL)"#
                ),
            )
            .await?;
            let row = FixPullRequestRow {
                id: pull_request,
                project_id: project,
                ai_run_id: Some(run),
                number: Some(7),
                ci_status: None,
            };
            let read = FixPullRequestRead {
                state: PullRequestState::Merged,
                merge_commit_sha: None,
                merged_at: Some(Utc::now()),
                ci: None,
                label: "acme/shop#7".to_string(),
            };
            reads
                .record(&row, read, None, &mut RunTaskTypes::new())
                .await?;
            for workflow in waiting {
                let runs = runs_of(&pool, workflow).await?;
                assert_eq!(runs, once_merged, "merged, private: {is_private}");
            }
            let done = Map::from_iter([("status".to_string(), json!("Done"))]);
            service
                .update_one_by_id(items, closed, done, None, &InteractionProps::root())
                .await?;
            for workflow in waiting {
                let runs = runs_of(&pool, workflow).await?;
                assert_eq!(runs, once_closed, "closed, private: {is_private}");
            }
            let done: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "IncidentPostmortemActionItem"
                   WHERE "incidentId" = $1 AND "status" = 'Done' AND "closedAt" IS NOT NULL"#,
            )
            .bind(incident)
            .fetch_one(&pool)
            .await?;
            assert_eq!(done, 2, "private: {is_private}");
        }
        comp.gate.begin_shutdown();
        Ok(())
    })
}
