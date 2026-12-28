//! The jobs over OneUptime AI's fixes as the server runs them, through the records' own hooks:
//! a fix that brought the service back resolves its incident as any other state change does.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_ai::approve_and_execute_suggestion_pg;
use ou_ai::auto_remediation::approval::Approver;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_app::{remediation_jobs, workers};
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::server_products::ServerProducts;
use ou_jobs::PgJobQueue;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_workers::catalog::{find_job_spec, is_run_by_a_domain_crate, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{composition, logged, unreachable_pool, Services, TestResult};

/// Code as the jobs ask in it, over the composition's database.
fn code_tasks(composition: &ou_app::features::Composition) -> Arc<CodeTaskApiState> {
    let pool = composition.datastores.postgres.clone();
    let db = composition.database.service();
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&db)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    Arc::new(CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::default()),
        db,
        pool,
        store.clone(),
        store,
        usage,
        billing,
    ))
}

#[tokio::test]
async fn a_fix_that_helped_resolves_its_incident_as_any_state_change_does() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let pool = composition.datastores.postgres.clone();
    let deps = workers::executor_deps(&composition, false);
    let products = ServerProducts::from_env(
        composition.database.service(),
        &composition.env,
        &mut Vec::new(),
    );
    let mut executors = DomainExecutorRegistry::ported_only();
    let dashboard = format!("{}/dashboard", composition.config.base_url());
    let external_mcp = ou_app::features::external_mcp_access(
        &composition.env,
        &composition.datastores,
        &composition.database,
    );
    remediation_jobs::register_executors(
        &mut executors,
        &deps,
        products,
        dashboard,
        external_mcp,
        code_tasks(&composition),
    );

    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Shop', $1) RETURNING "_id""#,
    )
    .bind(Uuid::new_v4().simple().to_string())
    .fetch_one(&pool)
    .await?;
    // A service that went down and came back, the incident of it, and the fix that brought it
    // back: a runbook, two minutes ago.
    let (incident, fix): (Uuid, Uuid) = sqlx::query_as(
        r##"WITH state AS (
               INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order",
                   "isCreatedState", "isResolvedState")
               VALUES (1, $1, 'Identified', 'identified', '#ef4444', 1, TRUE, FALSE),
                      (1, $1, 'Resolved', 'resolved', '#22c55e', 3, FALSE, TRUE)
               RETURNING "_id", "isResolvedState"
           ), severity AS (
               INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Critical', 'critical', '#ef4444', 1) RETURNING "_id"
           ), status AS (
               INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority,
                   "isOperationalState")
               VALUES (1, $1, 'Operational', 'operational', '#22c55e', 1, TRUE) RETURNING "_id"
           ), monitor AS (
               INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType",
                   "currentMonitorStatusId")
               SELECT 1, $1, 'Checkout', 'checkout', 'Website', "_id" FROM status
               RETURNING "_id"
           ), incident AS (
               INSERT INTO "Incident" (version, "projectId", title, slug,
                   "currentIncidentStateId", "incidentSeverityId")
               SELECT 1, $1, 'Checkout is down', 'checkout-is-down', state."_id", severity."_id"
               FROM state, severity WHERE NOT state."isResolvedState"
               RETURNING "_id"
           ), began AS (
               INSERT INTO "IncidentStateTimeline" (version, "projectId", "incidentId",
                   "incidentStateId", "startsAt")
               SELECT 1, $1, incident."_id", state."_id", $2 - interval '10 minutes'
               FROM incident, state WHERE NOT state."isResolvedState"
           ), about AS (
               INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
               SELECT incident."_id", monitor."_id" FROM incident, monitor
           ), runbook AS (
               INSERT INTO "Runbook" (version, "projectId", name, slug)
               VALUES (1, $1, 'Restart checkout', 'restart-checkout') RETURNING "_id"
           ), run AS (
               INSERT INTO "RunbookExecution" (version, "projectId", "runbookId",
                   "runbookNameSnapshot", status, "startedAt", "completedAt")
               SELECT 1, $1, "_id", 'Restart checkout', 'Completed', $2 - interval '3 minutes',
                      $2 - interval '2 minutes'
               FROM runbook RETURNING "_id"
           ), fix AS (
               INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
                   "suggestionType", status, "executionMode", "runbookNameSnapshot",
                   "ruleNameSnapshot", "runbookExecutionId", "verificationStatus",
                   "verificationDeadlineAt", "autoResolveOnRecovery")
               SELECT 1, $1, incident."_id", 'Runbook', 'AutoExecuted', 'FullAuto',
                      'Restart checkout', 'Checkout is down', run."_id", 'Pending',
                      $2 + interval '15 minutes', TRUE
               FROM incident, run RETURNING "_id"
           )
           SELECT incident."_id", fix."_id" FROM incident, fix"##,
    )
    .bind(project)
    .bind(Utc::now())
    .fetch_one(&pool)
    .await?;

    // Its on-call policy still pages for it.
    let run: Uuid = sqlx::query_scalar(
        r#"WITH policy AS (
               INSERT INTO "OnCallDutyPolicy" (version, "projectId", name, slug)
               VALUES (1, $1, 'Checkout', 'checkout') RETURNING "_id"
           )
           INSERT INTO "OnCallDutyPolicyExecutionLog" (version, "projectId", "onCallDutyPolicyId",
               "triggeredByIncidentId", status, "statusMessage", "userNotificationEventType",
               "createdByActorType")
           SELECT 1, $1, "_id", $2, 'Executing', 'Paging the first level.', 'Incident Created',
                  'System'
           FROM policy RETURNING "_id""#,
    )
    .bind(project)
    .bind(incident)
    .fetch_one(&pool)
    .await?;

    let job = "AutoRemediation:VerifyRemediations";
    assert!(is_run_by_a_domain_crate(job));
    let spec = find_job_spec(job, false).ok_or("the job is in the catalog")?;
    let context = WorkerJobContext::new(
        job,
        spec.queue,
        json!({}),
        JobDeadline::new(Some(Utc::now() + Duration::minutes(5))),
    );
    let result = executors.resolve(spec).execute(spec, &context).await?;
    assert_eq!(result.records_processed, 1, "{}", result.summary);

    let verification: Option<String> = sqlx::query_scalar(
        r#"SELECT "verificationStatus" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(fix)
    .fetch_one(&pool)
    .await?;
    assert_eq!(verification.as_deref(), Some("Verified"));
    let state: String = sqlx::query_scalar(
        r#"SELECT s.name FROM "Incident" i
           INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
           WHERE i."_id" = $1"#,
    )
    .bind(incident)
    .fetch_one(&pool)
    .await?;
    assert_eq!(state, "Resolved");
    let paging: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(paging, "Execution Completed", "nobody is paged any more");
    let feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_all(&pool)
    .await?;
    assert!(
        feed.iter()
            .any(|entry| entry.starts_with("✅ **Auto-remediation verification:**")),
        "{feed:?}"
    );
    assert!(
        feed.iter().any(|entry| entry.contains("Resolved")),
        "the state change is on the feed: {feed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_job_an_approval_queues_runs_the_commands_of_its_fix() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let pool = composition.datastores.postgres.clone();
    workers::ensure_queue(&pool).await?;
    let deps = workers::executor_deps(&composition, false);
    let products = ServerProducts::from_env(
        composition.database.service(),
        &composition.env,
        &mut Vec::new(),
    );
    let mut executors = DomainExecutorRegistry::ported_only();
    let dashboard = format!("{}/dashboard", composition.config.base_url());
    let external_mcp = ou_app::features::external_mcp_access(
        &composition.env,
        &composition.datastores,
        &composition.database,
    );
    remediation_jobs::register_executors(
        &mut executors,
        &deps,
        products,
        dashboard,
        external_mcp,
        code_tasks(&composition),
    );

    // A fix of one command, on a cluster whose fixes are turned off once it was approved: its
    // run says so at once, and hands the cluster's agent nothing.
    let (project, fix): (Uuid, Uuid) = sqlx::query_as(
        r#"WITH project AS (
               INSERT INTO "Project" (version, name, slug) VALUES (1, 'Shop', $1)
               RETURNING "_id"
           ), cluster AS (
               INSERT INTO "KubernetesCluster" (version, "projectId", name, slug,
                   "clusterIdentifier", "aiRemediationMode")
               SELECT 1, "_id", 'production', 'production', 'production', 'RequireApproval'
               FROM project
               RETURNING "_id", "projectId"
           ), agent AS (
               INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
                   "connectionStatus", "lastAliveAt", "agentVersion")
               SELECT 1, "projectId", "_id", 'connected', now(), '18.7.0' FROM cluster
               RETURNING "_id"
           ), fix AS (
               INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "suggestionType",
                   status, "executionMode", "commandPlan")
               SELECT 1, cluster."projectId", 'CommandPlan', 'Suggested', 'Suggest',
                      jsonb_build_object('commands', jsonb_build_array(jsonb_build_object(
                          'sequence', 1, 'stepType', 'Kubectl', 'runnerId', agent."_id",
                          'runnerNameSnapshot', 'Kubernetes AI agent',
                          'kubernetesClusterId', cluster."_id",
                          'command', 'kubectl rollout restart deployment/checkout -n shop',
                          'policyVerdict', 'RequiresApproval')))
               FROM cluster, agent RETURNING "_id"
           )
           SELECT project."_id", fix."_id" FROM project, fix"#,
    )
    .bind(Uuid::new_v4().simple().to_string())
    .fetch_one(&pool)
    .await?;
    approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project,
        fix,
        Approver::NotSignedIn(None),
        None,
        None,
        "Dashboard",
    )
    .await
    .map_err(|(status, why)| format!("{status}: {why}"))?;
    sqlx::query(r#"UPDATE "KubernetesCluster" SET "aiRemediationMode" = 'Disabled'"#)
        .execute(&pool)
        .await?;

    let job = PgJobQueue::new(pool.clone())
        .claim_next("Worker", "a-worker", std::time::Duration::from_secs(60))
        .await?
        .ok_or("the approval queued a job")?;
    let name = job.payload["jobName"].as_str().ok_or("it has a name")?;
    let spec = executors
        .extra_jobs()
        .iter()
        .copied()
        .find(|spec| spec.name == name)
        .ok_or("the server registered a job of that name")?;
    assert!(executors.runs(spec));
    let deadline = JobDeadline::new(Some(Utc::now() + Duration::minutes(5)));
    let context = WorkerJobContext::new(name, spec.queue, job.payload.clone(), deadline);
    executors.resolve(spec).execute(spec, &context).await?;

    let plan: Value = sqlx::query_scalar(
        r#"SELECT "commandPlan" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(fix)
    .fetch_one(&pool)
    .await?;
    assert_eq!(plan["executionStatus"], json!("Failed"));
    assert_eq!(
        plan["commands"][0]["execution"]["errorMessage"],
        json!("Refused at execution time: cluster \"production\" no longer allows AI remediation (AI fixes are turned off for it).")
    );
    let handed_out: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunnerJob""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(handed_out, 0);
    Ok(())
}

#[tokio::test]
async fn remediation_jobs_surface_handler_errors_on_unreachable_database() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let dead_pool = unreachable_pool()?;
    let dead_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(dead_pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let mut deps = workers::executor_deps(&composition, false);
    deps.pool = dead_pool.clone();
    deps.service = Arc::clone(&dead_service);
    let products = ServerProducts::new(dead_service, "", false);
    let mut executors = DomainExecutorRegistry::ported_only();
    let external_mcp = ou_app::features::external_mcp_access(
        &composition.env,
        &composition.datastores,
        &composition.database,
    );
    remediation_jobs::register_executors(
        &mut executors,
        &deps,
        products,
        "http://localhost/dashboard".to_string(),
        external_mcp,
        code_tasks(&composition),
    );

    let deadline = JobDeadline::new(Some(Utc::now() + Duration::minutes(10)));
    for job_name in [
        ou_ai::auto_remediation::stranded::JOB_NAME,
        ou_ai::auto_remediation::verifier::JOB_NAME,
        ou_ai::adaptive_autonomy::JOB_NAME,
    ] {
        let spec = find_job_spec(job_name, false).ok_or("remediation job spec missing")?;
        let exec = executors.resolve(spec);
        assert!(!format!("{exec:?}").is_empty());
        let ctx = WorkerJobContext::new(job_name, spec.queue, json!({}), deadline.clone());
        let err = exec.execute(spec, &ctx).await;
        assert!(err.is_err(), "{job_name} should error on unreachable DB");
    }
    Ok(())
}
