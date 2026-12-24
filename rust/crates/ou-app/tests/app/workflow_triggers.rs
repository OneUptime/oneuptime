//! The workflows that wait for what the server does itself (#17122), on the server as it is
//! composed: its own workers move a page on, fire a burn rate rule and find a missed deadline,
//! and each of them starts the workflow that listens for it.

use chrono::{Duration, Utc};
use ou_app::workers;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_testkit::or_skip;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{composition, logged, Services, TestResult, LIMIT};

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
