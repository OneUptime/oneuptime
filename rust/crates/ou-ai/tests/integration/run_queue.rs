//! A queued OneUptime AI run waits in these cases (Node's
//! `InvestigationQueue.passesClaimGates`, #14466):
//! - it works on a product switched off on the server;
//! - its lane already runs as many investigations as the project allows, and background work
//!   leaves one slot free;
//! - the lane's daily budget or the project's own daily AI limit is used up.
//!
//! And automatic work is not queued at all while that budget or limit is used up (Node's
//! `InvestigationQueue.enqueue`): the record says why.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_ai::run_queue::{
    max_concurrent_investigations, queued_run_must_wait, QueuedAiRun, BOTH_SUBJECTS_WAIT_REASON,
    DAILY_BUDGET_EXHAUSTED, PROJECT_DAILY_LIMIT_REACHED,
};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::*;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::DbError;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A project whose AI has no budget to count: only the run gates decide.
#[derive(Debug)]
struct NoBudget;

#[async_trait]
impl ProjectLlm for NoBudget {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("no model is called here".to_string()))
    }
}

/// `AiService` on the test database, as the server builds it.
fn ai_service_on(pool: &PgPool) -> AiService {
    let crud = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig {
            encryption_secret: ["ai", "queue", "tests"].join("-"),
            hooks: ou_db_pg::PgHookRegistry::new(),
            ..ou_db_pg::PgServiceConfig::default()
        },
    ));
    let store = Arc::new(ou_ai::store::pg::PgAiStore::new(pool.clone(), crud));
    let usage = ou_ai::usage::AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        ou_ai::daily_usage::AiDailyUsageCounter::without_valkey(),
        true,
    );
    let billing = ou_ai::billing::AiBilling::new(
        store.clone(),
        ou_ai::billing::RechargeGuard::without_valkey(),
        true,
        None,
    );
    AiService::new(
        store.clone(),
        store.clone(),
        store,
        usage,
        billing,
        Arc::new(LLMClient::new()),
    )
}

/// A project with AI on and these limits.
#[derive(Debug, Default)]
struct Limits {
    incident_cap: Option<i32>,
    incident_daily_tokens: Option<i32>,
    daily_tokens: Option<i32>,
}

async fn project(pool: &PgPool, limits: Limits) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "enableAi",
                                  "incidentAiMaxConcurrentInvestigations",
                                  "incidentAiDailyAutonomousTokenLimit", "aiDailyTokenLimit")
           VALUES (1, 'Queue', $1, TRUE, $2, $3, $4)
           RETURNING "_id""#,
    )
    .bind(format!("queue-{}", Uuid::new_v4().simple()))
    .bind(limits.incident_cap)
    .bind(limits.incident_daily_tokens)
    .bind(limits.daily_tokens)
    .fetch_one(pool)
    .await
}

/// Inserts a run of `run_type` in `status` about `incident` or `alert`, and gives it as the
/// queue reads it.
async fn run(
    pool: &PgPool,
    project_id: Uuid,
    run_type: &str,
    status: &str,
    incident: Option<Uuid>,
    alert: Option<Uuid>,
) -> Result<QueuedAiRun, Box<dyn std::error::Error>> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status,
                                "triggeredByIncidentId", "triggeredByAlertId")
           VALUES (1, $1, $2, $3, $4, $5) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(run_type)
    .bind(status)
    .bind(incident)
    .bind(alert)
    .fetch_one(pool)
    .await?;
    Ok(QueuedAiRun::load(pool, id)
        .await?
        .ok_or("the run just inserted is there")?)
}

#[test]
fn a_set_cap_is_at_least_one_and_has_no_ceiling() -> TestResult {
    assert_eq!(max_concurrent_investigations(None), None);
    assert_eq!(max_concurrent_investigations(Some(f64::NAN)), None);
    assert_eq!(max_concurrent_investigations(Some(0.0)), Some(1));
    assert_eq!(max_concurrent_investigations(Some(-4.0)), Some(1));
    assert_eq!(max_concurrent_investigations(Some(2.9)), Some(2));
    assert_eq!(max_concurrent_investigations(Some(40.0)), Some(40));
    Ok(())
}

#[test]
fn a_run_works_on_the_products_of_its_kind_and_its_records() -> TestResult {
    let some = Some(Uuid::new_v4());
    let investigation = QueuedAiRun {
        run_type: "Investigation".to_string(),
        incident_id: some,
        ..QueuedAiRun::default()
    };
    assert_eq!(investigation.products(), vec![ProductKey::Incidents]);
    let plan = QueuedAiRun {
        run_type: "RemediationPlan".to_string(),
        follow_up_for_alert_id: some,
        ..QueuedAiRun::default()
    };
    assert_eq!(
        plan.products(),
        vec![ProductKey::Runbooks, ProductKey::Alerts]
    );
    let fix = QueuedAiRun {
        run_type: "CodeFix".to_string(),
        code_repository_id: some,
        telemetry_exception_id: some,
        ..QueuedAiRun::default()
    };
    assert_eq!(
        fix.products(),
        vec![ProductKey::Code, ProductKey::Exceptions]
    );
    let triage = QueuedAiRun {
        run_type: "Investigation".to_string(),
        insight_id: some,
        ..QueuedAiRun::default()
    };
    assert_eq!(triage.products(), vec![ProductKey::AIInsights]);
    assert!(triage.is_background());
    assert!(!investigation.is_background());
    assert!(plan.is_background());
    Ok(())
}

#[tokio::test]
async fn a_lane_at_its_cap_holds_its_own_runs_and_not_the_other_lanes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(
        &pool,
        Limits {
            incident_cap: Some(1),
            ..Limits::default()
        },
    )
    .await?;
    let running = run(
        &pool,
        project_id,
        "Investigation",
        "Running",
        Some(Uuid::new_v4()),
        None,
    )
    .await?;
    let queued_incident = run(
        &pool,
        project_id,
        "Investigation",
        "Queued",
        Some(Uuid::new_v4()),
        None,
    )
    .await?;
    let queued_alert = run(
        &pool,
        project_id,
        "Investigation",
        "Queued",
        None,
        Some(Uuid::new_v4()),
    )
    .await?;

    let reason = queued_run_must_wait(&pool, None, &NoBudget, &queued_incident).await?;
    assert!(
        reason
            .as_deref()
            .is_some_and(|reason| reason.contains("(cap: 1)")),
        "{reason:?}"
    );
    // The alert lane has its own pool, and no cap.
    assert_eq!(
        queued_run_must_wait(&pool, None, &NoBudget, &queued_alert).await?,
        None
    );

    // Once the running investigation ends, the slot is free.
    sqlx::query(r#"UPDATE "AIRun" SET status = 'Completed' WHERE "_id" = $1"#)
        .bind(running.id)
        .execute(&pool)
        .await?;
    assert_eq!(
        queued_run_must_wait(&pool, None, &NoBudget, &queued_incident).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn without_a_cap_any_number_of_investigations_run_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(&pool, Limits::default()).await?;
    for _ in 0..3 {
        run(
            &pool,
            project_id,
            "Investigation",
            "Running",
            Some(Uuid::new_v4()),
            None,
        )
        .await?;
    }
    let queued = run(
        &pool,
        project_id,
        "Investigation",
        "Queued",
        Some(Uuid::new_v4()),
        None,
    )
    .await?;
    assert_eq!(
        queued_run_must_wait(&pool, None, &NoBudget, &queued).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn background_work_leaves_a_slot_to_investigations() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(
        &pool,
        Limits {
            incident_cap: Some(2),
            ..Limits::default()
        },
    )
    .await?;
    run(
        &pool,
        project_id,
        "RemediationPlan",
        "Running",
        Some(Uuid::new_v4()),
        None,
    )
    .await?;
    // A second remediation plan would take the slot an investigation waits for.
    let plan = run(
        &pool,
        project_id,
        "RemediationPlan",
        "Queued",
        Some(Uuid::new_v4()),
        None,
    )
    .await?;
    let reason = queued_run_must_wait(&pool, None, &NoBudget, &plan).await?;
    assert!(
        reason
            .as_deref()
            .is_some_and(|reason| reason.contains("background cap: 1 of 2")),
        "{reason:?}"
    );
    // An investigation takes it.
    let investigation = run(
        &pool,
        project_id,
        "Investigation",
        "Queued",
        Some(Uuid::new_v4()),
        None,
    )
    .await?;
    assert_eq!(
        queued_run_must_wait(&pool, None, &NoBudget, &investigation).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_run_of_an_incident_and_an_alert_at_once_is_never_claimed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(&pool, Limits::default()).await?;
    let both = run(
        &pool,
        project_id,
        "Investigation",
        "Queued",
        Some(Uuid::new_v4()),
        Some(Uuid::new_v4()),
    )
    .await?;
    assert_eq!(
        queued_run_must_wait(&pool, None, &NoBudget, &both)
            .await?
            .as_deref(),
        Some(BOTH_SUBJECTS_WAIT_REASON)
    );
    Ok(())
}

#[tokio::test]
async fn a_product_switched_off_on_the_server_holds_the_runs_that_work_on_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "serverProducts" = '{"off": ["incidents"]}'
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let products = ServerProducts::new(service, "", false);
    let project_id = project(&pool, Limits::default()).await?;
    let incident = run(
        &pool,
        project_id,
        "Investigation",
        "Queued",
        Some(Uuid::new_v4()),
        None,
    )
    .await?;
    let alert = run(
        &pool,
        project_id,
        "Investigation",
        "Queued",
        None,
        Some(Uuid::new_v4()),
    )
    .await?;
    assert_eq!(
        queued_run_must_wait(&pool, Some(&products), &NoBudget, &incident)
            .await?
            .as_deref(),
        Some("Incidents is switched off on this server.")
    );
    assert_eq!(
        queued_run_must_wait(&pool, Some(&products), &NoBudget, &alert).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn the_lanes_daily_budget_and_the_projects_daily_limit_hold_queued_work() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = ai_service_on(&pool);

    // The incident lane's budget of 0 pauses its runs; the alert lane has none.
    let paused = project(
        &pool,
        Limits {
            incident_daily_tokens: Some(0),
            ..Limits::default()
        },
    )
    .await?;
    let incident = run(
        &pool,
        paused,
        "Investigation",
        "Queued",
        Some(Uuid::new_v4()),
        None,
    )
    .await?;
    let alert = run(
        &pool,
        paused,
        "Investigation",
        "Queued",
        None,
        Some(Uuid::new_v4()),
    )
    .await?;
    let reason = queued_run_must_wait(&pool, None, &service, &incident).await?;
    assert!(
        reason
            .as_deref()
            .is_some_and(|reason| reason.contains("Daily Incident AI Token Limit")),
        "{reason:?}"
    );
    assert_eq!(
        queued_run_must_wait(&pool, None, &service, &alert).await?,
        None
    );

    // The project's own daily limit holds every lane, and its owners are told once.
    let limited = project(
        &pool,
        Limits {
            daily_tokens: Some(0),
            ..Limits::default()
        },
    )
    .await?;
    let insight_work = run(&pool, limited, "Investigation", "Queued", None, None).await?;
    let reason = queued_run_must_wait(&pool, None, &service, &insight_work).await?;
    assert!(reason.is_some(), "the daily limit holds the run");
    let told_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        r#"SELECT "aiDailyTokenLimitReachedAt" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(limited)
    .fetch_one(&pool)
    .await?;
    assert!(told_at.is_some(), "the owners' notice is claimed");
    Ok(())
}

/// An open incident of `project_id`, with automatic incident investigation on.
async fn open_incident(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query(
        r#"UPDATE "Project" SET "enableAutomaticIncidentInvestigation" = TRUE WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;
    let tag = Uuid::new_v4().simple().to_string();
    let open: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order",
                                        "isCreatedState", "isResolvedState")
           VALUES (1, $1, 'Open', $2, '#ef4444', 1, TRUE, FALSE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("open-{tag}"))
    .fetch_one(pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', $2, '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("sev-{tag}"))
    .fetch_one(pool)
    .await?;
    sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId",
                                   "incidentSeverityId")
           VALUES (1, $1, 'Checkout is down', $2, $3, $4) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("inc-{tag}"))
    .bind(open)
    .bind(severity)
    .fetch_one(pool)
    .await
}

/// The incident's investigation runs and the code its record keeps.
async fn incident_runs_and_decision(
    pool: &PgPool,
    incident: Uuid,
) -> Result<(i64, Option<String>), sqlx::Error> {
    let runs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredByIncidentId" = $1"#)
            .bind(incident)
            .fetch_one(pool)
            .await?;
    let code: Option<String> = sqlx::query_scalar(
        r#"SELECT "aiInvestigationDecision"->>'code' FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident)
    .fetch_one(pool)
    .await?;
    Ok((runs, code))
}

/// Before automatic work is queued, the AI service says whether the lane's budget or the
/// project's daily limit is used up, in the words the record keeps.
#[tokio::test]
async fn a_used_up_budget_or_daily_limit_queues_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = ai_service_on(&pool);

    // The incident lane's budget of 0 pauses its work; the alert lane has none.
    let paused = project(
        &pool,
        Limits {
            incident_daily_tokens: Some(0),
            ..Limits::default()
        },
    )
    .await?;
    let skip = service
        .queueing_must_skip(paused, Some(Uuid::new_v4()), None)
        .await
        .ok_or("a paused lane queues nothing")?;
    assert_eq!(skip.code, DAILY_BUDGET_EXHAUSTED);
    assert_eq!(
        skip.reason,
        "The Daily Incident AI Token Limit is set to 0, which pauses automatic AI work for incidents. Raise it above 0 under Incidents → AI → Settings → More settings, or clear it, then try again."
    );
    assert_eq!(
        service
            .queueing_must_skip(paused, None, Some(Uuid::new_v4()))
            .await,
        None
    );

    // The project's own daily limit stops every lane.
    let limited = project(
        &pool,
        Limits {
            daily_tokens: Some(0),
            ..Limits::default()
        },
    )
    .await?;
    let skip = service
        .queueing_must_skip(limited, None, Some(Uuid::new_v4()))
        .await
        .ok_or("a reached daily limit queues nothing")?;
    assert_eq!(skip.code, PROJECT_DAILY_LIMIT_REACHED);
    assert!(
        skip.reason
            .contains("OneUptime AI starts again at midnight UTC."),
        "{}",
        skip.reason
    );

    // Without a limit, work is queued.
    let free = project(&pool, Limits::default()).await?;
    assert_eq!(
        service
            .queueing_must_skip(free, Some(Uuid::new_v4()), None)
            .await,
        None
    );
    Ok(())
}

/// A new incident whose project has reached its daily AI limit is not queued. Its record says
/// why, so the limit catch-up finds it after midnight UTC. Without the AI service handed over,
/// the incident is queued as before.
#[tokio::test]
async fn a_new_incident_past_the_daily_limit_says_why_and_is_not_queued() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let queue = ou_jobs::PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    let service = ai_service_on(&pool);
    let limited = project(
        &pool,
        Limits {
            daily_tokens: Some(0),
            ..Limits::default()
        },
    )
    .await?;

    // The project has a provider: without one, that is what stops its work first
    // (`AIInvestigationEngine.getDisabledReason`).
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (version, name, slug, "llmType", "modelName", "projectId", "isGlobalLlm", "isDefault")
           VALUES (1, 'Provider', $1, 'OpenAI', 'gpt-5.1', $2, FALSE, TRUE)"#,
    )
    .bind(format!("llm-{}", Uuid::new_v4().simple()))
    .bind(limited)
    .execute(&pool)
    .await?;

    let incident = open_incident(&pool, limited).await?;
    let outcome = trigger_investigation_on_create(
        &pool,
        Some(&service as &dyn ProjectLlm),
        limited,
        "incident",
        incident,
    )
    .await?;
    assert!(
        matches!(&outcome, InvestigationTriggerOutcome::Skipped { code, .. } if code == PROJECT_DAILY_LIMIT_REACHED),
        "{outcome:?}"
    );
    assert_eq!(
        incident_runs_and_decision(&pool, incident).await?,
        (0, Some(PROJECT_DAILY_LIMIT_REACHED.to_string()))
    );

    let another = open_incident(&pool, limited).await?;
    let outcome =
        trigger_investigation_on_create(&pool, None, limited, "incident", another).await?;
    let InvestigationTriggerOutcome::Queued { run_id } = outcome else {
        return Err(format!("it is queued: {outcome:?}").into());
    };
    assert_eq!(incident_runs_and_decision(&pool, another).await?, (1, None));
    // Its run, and only its, waits for a worker.
    let lease = Duration::from_secs(60);
    let job = queue
        .claim_next("AIInvestigation", "a-worker", lease)
        .await?
        .ok_or("a job")?;
    assert_eq!(job.payload["runId"], json!(run_id.to_string()));
    let next = queue
        .claim_next("AIInvestigation", "a-worker", lease)
        .await?;
    assert!(next.is_none(), "{next:?}");
    Ok(())
}
