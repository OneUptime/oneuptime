//! Error-path and edge-case tests for `workflow.rs` backends (`PgWorkflowOnCallPageBackend`,
//! `PgWorkflowRunbookBackend`, `McpWorkflowRunsOnTheQueue`).

use super::test_support::{run_by_default, run_in, TestResult, PROJECT, WORKFLOW};
use super::{McpWorkflowRunsOnTheQueue, PgWorkflowOnCallPageBackend, PgWorkflowRunbookBackend};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::escalation::EscalationEngine;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::state::{OnCallStore, RecordingNotificationDispatcher, SystemClock};
use ou_jobs::PgJobQueue;
use ou_mcp::McpWorkflowRuns;
use ou_workflow::workflow_store::PgWorkflowStore;
use ou_workflow::{
    OnCallPageAbout, OnCallPageAs, OnCallPageBackend, OnCallPageRequest, PageTargetKind,
    PgWorkflowQueue, RunbookStartBackend, RunbookStartRequest, WorkflowError,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn workflow_backends_surface_errors_on_dead_pool() -> TestResult {
    crate::test_logged();

    let dead_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(25))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let dead_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    // 1. McpWorkflowRunsOnTheQueue error mapping
    let mcp_runs = McpWorkflowRunsOnTheQueue {
        store: Arc::new(PgWorkflowStore::new(
            dead_pool.clone(),
            Arc::clone(&dead_service),
            "sec".to_string(),
            None,
        )),
        queue: Arc::new(PgWorkflowQueue::new(PgJobQueue::new(dead_pool.clone()))),
    };
    let refusal = mcp_runs
        .start_run(
            &InteractionProps::root(),
            ou_mcp::WorkflowRunAsk {
                workflow_id: Uuid::new_v4(),
                data: json!({}),
                is_dry_run: false,
                fail_on_unresolved_references: false,
            },
        )
        .await;
    assert!(refusal.is_err());

    // 2. A page whose people, targets or record cannot be read is told so, and why is in the log.
    let dead_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(dead_pool.clone(), "sec", None));
    let dead_engine = Arc::new(EscalationEngine::new(
        dead_store,
        Arc::new(RecordingNotificationDispatcher::default()),
        Arc::new(SystemClock),
    ));
    let pager =
        PgWorkflowOnCallPageBackend::new(dead_pool.clone(), Arc::clone(&dead_service), dead_engine);
    let proj = Uuid::new_v4();
    let uid = Uuid::new_v4().to_string();
    for target_kind in [
        PageTargetKind::Users,
        PageTargetKind::Teams,
        PageTargetKind::OnCallSchedules,
        PageTargetKind::OnCallPolicies,
    ] {
        let page = pager
            .page(
                OnCallPageRequest {
                    project_id: PROJECT.to_string(),
                    workflow_id: WORKFLOW.to_string(),
                    about: OnCallPageAbout::NewAlert {
                        title: "T".into(),
                        message: Some("M".into()),
                        alert_severity: None,
                    },
                    target_kind,
                    target_ids: vec![uid.clone()],
                    target_emails: Vec::new(),
                    unreadable_targets: Vec::new(),
                    page_as: OnCallPageAs::Responders,
                },
                &run_by_default(),
            )
            .await;
        assert!(
            matches!(
                &page,
                Err(WorkflowError::Internal(said))
                    if said == "Nobody was paged: the page could not be sent."
            ),
            "{target_kind:?}: {page:?}"
        );
    }

    // 3. PgWorkflowRunbookBackend dead-pool lookup error
    let rb = PgWorkflowRunbookBackend::new(dead_pool.clone(), Arc::clone(&dead_service));
    assert!(matches!(
        rb.start_runbook(
            RunbookStartRequest {
                project_id: proj.to_string(),
                runbook_id: Uuid::new_v4().to_string(),
                workflow_id: uid.clone(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            },
            &run_in(proj)
        )
        .await,
        Err(WorkflowError::Internal(_))
    ));

    // 4. Live PG: RunbookExecution INSERT error
    if let Some((_db, live_pool)) = ou_db_pg::testing::fresh_pool().await? {
        let live_svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(live_pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let live_proj = Uuid::new_v4();
        let live_svc_id = Uuid::new_v4();
        let live_inc = Uuid::new_v4();
        let live_inc_st = Uuid::new_v4();
        let live_inc_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'WfErr', 'wf-err')"#,
        )
        .bind(live_proj)
        .execute(&live_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Svc', 'svc-wf')"#,
        )
        .bind(live_svc_id)
        .bind(live_proj)
        .execute(&live_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Open', 'wf-open', '#ef4444', 1)"#,
        )
        .bind(live_inc_st)
        .bind(live_proj)
        .execute(&live_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Sev', 'wf-sev', '#ef4444', 1)"#,
        )
        .bind(live_inc_sev)
        .bind(live_proj)
        .execute(&live_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2, 'IncWf', 'inc-wf', $3, $4)"#,
        )
        .bind(live_inc)
        .bind(live_proj)
        .bind(live_inc_st)
        .bind(live_inc_sev)
        .execute(&live_pool)
        .await?;

        sqlx::query("DROP TABLE ou_jobs")
            .execute(&live_pool)
            .await?;
        // Enabled runbook with steps but without ou_jobs schema -> RunbookExecution created,
        // queue enqueue fails cleanly and marks the execution Failed (#16599)!
        let rb_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
               VALUES ($1, 1, $2, 'NoQ', 'no-q', true,
                       '[{"id":"s1","type":"Manual","title":"Check"}]'::jsonb)"#,
        )
        .bind(rb_id)
        .bind(live_proj)
        .execute(&live_pool)
        .await?;
        let live_rb = PgWorkflowRunbookBackend::new(live_pool.clone(), Arc::clone(&live_svc));
        let not_queued = live_rb
            .start_runbook(
                RunbookStartRequest {
                    project_id: live_proj.to_string(),
                    runbook_id: rb_id.to_string(),
                    workflow_id: Uuid::new_v4().to_string(),
                    inputs: None,
                    incident_id: Some(live_inc.to_string()),
                    alert_id: None,
                },
                &run_in(live_proj),
            )
            .await?;
        let why =
            "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";
        assert!(!not_queued.started);
        assert_eq!(not_queued.status, "Failed");
        assert_eq!(not_queued.error.as_deref(), Some(why));
        let ended: (String, String, Option<String>) = sqlx::query_as(
            r#"SELECT "_id"::text, "status", "failureReason"
               FROM "RunbookExecution" WHERE "runbookId" = $1"#,
        )
        .bind(rb_id)
        .fetch_one(&live_pool)
        .await?;
        assert_eq!(
            ended,
            (
                not_queued.execution_id,
                "Failed".to_string(),
                Some(why.to_string())
            )
        );

        // Refusing RunbookExecution insert exercises create error mapping!
        sqlx::query(r#"ALTER TABLE "RunbookExecution" RENAME TO "RunbookExecution_tmp_wf""#)
            .execute(&live_pool)
            .await?;
        let ins_err = live_rb
            .start_runbook(
                RunbookStartRequest {
                    project_id: live_proj.to_string(),
                    runbook_id: rb_id.to_string(),
                    workflow_id: Uuid::new_v4().to_string(),
                    inputs: None,
                    incident_id: None,
                    alert_id: None,
                },
                &run_in(live_proj),
            )
            .await;
        sqlx::query(r#"ALTER TABLE "RunbookExecution_tmp_wf" RENAME TO "RunbookExecution""#)
            .execute(&live_pool)
            .await?;
        assert!(matches!(ins_err, Err(WorkflowError::Internal(_))));
    }

    Ok(())
}
