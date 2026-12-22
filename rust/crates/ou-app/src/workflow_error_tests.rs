//! Error-path and edge-case tests for `workflow.rs` backends (`PgWorkflowOnCallPageBackend`,
//! `PgWorkflowRunbookBackend`, `PgClickHouseHealthReader`, `McpWorkflowRunsOnTheQueue`).

use super::{
    McpWorkflowRunsOnTheQueue, PgClickHouseHealthReader, PgWorkflowOnCallPageBackend,
    PgWorkflowRunbookBackend, ProjectTable,
};
use axum::routing::any;
use axum::Router;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::escalation::EscalationEngine;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::state::{OnCallStore, RecordingNotificationDispatcher, SystemClock};
use ou_jobs::PgJobQueue;
use ou_mcp::McpWorkflowRuns;
use ou_workflow::production_verify::{ProductionHealthQuery, ProductionHealthReader};
use ou_workflow::workflow_store::PgWorkflowStore;
use ou_workflow::{
    OnCallPageAbout, OnCallPageAs, OnCallPageBackend, OnCallPageRequest, PageTargetKind,
    PgWorkflowQueue, RunbookStartBackend, RunbookStartRequest, WorkflowError,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn workflow_backends_surface_errors_on_dead_pool_and_nonzero_health_metrics() -> TestResult {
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

    // 2. PgWorkflowOnCallPageBackend: empty/dead-pool helper & trait error paths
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

    assert!(pager
        .resolve_users_by_ids_and_emails(proj, &[], &["bad@test".to_string()])
        .await
        .is_err());
    assert!(pager
        .resolve_users_by_ids_and_emails(proj, &[], &[])
        .await?
        .is_empty());
    assert!(pager
        .resolve_users_by_ids_and_emails(proj, std::slice::from_ref(&uid), &[])
        .await
        .is_err());

    assert!(pager
        .ids_in_project(ProjectTable::Team, proj, &[])
        .await?
        .is_empty());
    assert!(pager
        .ids_in_project(ProjectTable::Team, proj, std::slice::from_ref(&uid))
        .await
        .is_err());
    assert!(pager
        .ids_in_project(
            ProjectTable::OnCallSchedule,
            proj,
            std::slice::from_ref(&uid)
        )
        .await
        .is_err());

    let wf_info = pager.workflow_of(&uid).await;
    assert!(wf_info.is_some());
    assert!(pager.name_people(std::slice::from_ref(&uid)).await.is_err());

    // resolve_page_subject & page_on_call_policies error paths
    for about in [
        OnCallPageAbout::NewAlert {
            title: "T".into(),
            message: Some("M".into()),
            alert_severity: Some("High".into()),
        },
        OnCallPageAbout::Incident {
            incident_id: Uuid::new_v4().to_string(),
        },
        OnCallPageAbout::Alert {
            alert_id: Uuid::new_v4().to_string(),
        },
    ] {
        let res = pager
            .page(OnCallPageRequest {
                project_id: proj.to_string(),
                workflow_id: uid.clone(),
                about,
                target_kind: PageTargetKind::OnCallPolicies,
                target_ids: vec![Uuid::new_v4().to_string()],
                target_emails: Vec::new(),
                unreadable_targets: Vec::new(),
                page_as: OnCallPageAs::Responders,
            })
            .await;
        assert!(res.is_err());
    }

    // 3. PgWorkflowRunbookBackend dead-pool lookup error
    let rb = PgWorkflowRunbookBackend::new(dead_pool.clone(), Arc::clone(&dead_service));
    assert!(matches!(
        rb.start_runbook(RunbookStartRequest {
            project_id: proj.to_string(),
            runbook_id: Uuid::new_v4().to_string(),
            workflow_id: uid.clone(),
            inputs: None,
            incident_id: None,
            alert_id: None,
        })
        .await,
        Err(WorkflowError::Internal(_))
    ));

    // 4. PgClickHouseHealthReader: dead-pool lookup error + mock ClickHouse returning non-zero spans/errors/p99/exceptions!
    let mock_ch_router = Router::new().fallback(any(|body: String| async move {
        if body.contains("ExceptionItemV3") {
            "{\"exception_count\":4}\n".to_string()
        } else {
            "{\"total_spans\":100,\"error_spans\":5,\"p99_ns\":250000000.0}\n".to_string()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_ch_router).await;
    });
    let ch = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;

    let dead_reader = PgClickHouseHealthReader::new(dead_pool, ch.clone());
    let hq = ProductionHealthQuery {
        project_id: proj.to_string(),
        service_id: Uuid::new_v4().to_string(),
        window_minutes: 15,
        baseline_version: None,
        canary_version: None,
        max_error_rate_percent: 5.0,
        max_p99_latency_ms: None,
        max_exception_rate_percent: None,
        check_slos: true,
        max_slo_burn_rate: 2.0,
        check_monitors: true,
        allow_insufficient_data: false,
    };
    assert!(dead_reader.read_health(&hq).await.is_err());

    // Exercise non-zero cohort math directly against mock ClickHouse!
    let cohort = dead_reader
        .query_cohort(
            &proj.to_string(),
            &Uuid::new_v4().to_string(),
            "2026-01-01 00:00:00",
            Some("1.0.0"),
        )
        .await?;
    assert_eq!(cohort.span_count, 100);
    assert!((cohort.error_rate_percent - 5.0).abs() < 0.01);
    assert!((cohort.exception_rate_percent - 4.0).abs() < 0.01);
    assert!((cohort.p99_latency_ms - 250.0).abs() < 0.01);

    // 5. Live PG: empty policy list + RunbookExecution INSERT error + Monitor/SLO query errors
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
        let live_user = Uuid::new_v4();
        let live_team = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'WfErr', 'wf-err')"#,
        )
        .bind(live_proj)
        .execute(&live_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name") VALUES ($1, 1, 'noname@wf.test', 'nn-wf', NULL)"#,
        )
        .bind(live_user)
        .execute(&live_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'T', 't-wf')"#,
        )
        .bind(live_team)
        .bind(live_proj)
        .execute(&live_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(live_proj)
        .bind(live_team)
        .bind(live_user)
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

        let live_store: Arc<dyn OnCallStore> =
            Arc::new(PgOnCallStore::new(live_pool.clone(), "sec", None));
        let live_engine = Arc::new(EscalationEngine::new(
            live_store,
            Arc::new(RecordingNotificationDispatcher::default()),
            Arc::new(SystemClock),
        ));
        let live_pager =
            PgWorkflowOnCallPageBackend::new(live_pool.clone(), Arc::clone(&live_svc), live_engine);
        // User without name falls back to email; missing user id falls back to uuid.
        let members = live_pager
            .resolve_users_by_ids_and_emails(live_proj, &[live_user.to_string()], &[])
            .await?;
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].name, "noname@wf.test");
        let named = live_pager
            .name_people(&[live_user.to_string(), Uuid::new_v4().to_string()])
            .await?;
        assert_eq!(named.len(), 2);

        // Empty policy list -> page_on_call_policies takes `Vec::new()` branch cleanly.
        let empty_pol = live_pager
            .page(OnCallPageRequest {
                project_id: live_proj.to_string(),
                workflow_id: Uuid::new_v4().to_string(),
                about: OnCallPageAbout::Incident {
                    incident_id: live_inc.to_string(),
                },
                target_kind: PageTargetKind::OnCallPolicies,
                target_ids: Vec::new(),
                target_emails: Vec::new(),
                unreadable_targets: Vec::new(),
                page_as: OnCallPageAs::Responders,
            })
            .await?;
        assert!(!empty_pol.succeeded);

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
        let q_err = live_rb
            .start_runbook(RunbookStartRequest {
                project_id: live_proj.to_string(),
                runbook_id: rb_id.to_string(),
                workflow_id: Uuid::new_v4().to_string(),
                inputs: None,
                incident_id: Some(live_inc.to_string()),
                alert_id: None,
            })
            .await;
        assert!(matches!(q_err, Err(WorkflowError::ServiceUnavailable(_))));
        let failed_status: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "RunbookExecution" WHERE "runbookId" = $1 LIMIT 1"#,
        )
        .bind(rb_id)
        .fetch_one(&live_pool)
        .await?;
        assert_eq!(failed_status, "Failed");

        // Refusing RunbookExecution insert exercises create error mapping!
        sqlx::query(r#"ALTER TABLE "RunbookExecution" RENAME TO "RunbookExecution_tmp_wf""#)
            .execute(&live_pool)
            .await?;
        let ins_err = live_rb
            .start_runbook(RunbookStartRequest {
                project_id: live_proj.to_string(),
                runbook_id: rb_id.to_string(),
                workflow_id: Uuid::new_v4().to_string(),
                inputs: None,
                incident_id: None,
                alert_id: None,
            })
            .await;
        sqlx::query(r#"ALTER TABLE "RunbookExecution_tmp_wf" RENAME TO "RunbookExecution""#)
            .execute(&live_pool)
            .await?;
        assert!(matches!(ins_err, Err(WorkflowError::Internal(_))));

        // Exercise Service monitors & SLO query error paths in PgClickHouseHealthReader!
        let live_reader = PgClickHouseHealthReader::new(live_pool.clone(), ch.clone());
        sqlx::query(r#"ALTER TABLE "Monitor" RENAME TO "Monitor_tmp_wf""#)
            .execute(&live_pool)
            .await?;
        let mon_err = live_reader
            .read_health(&ProductionHealthQuery {
                project_id: live_proj.to_string(),
                service_id: live_svc_id.to_string(),
                window_minutes: 15,
                baseline_version: None,
                canary_version: None,
                max_error_rate_percent: 5.0,
                max_p99_latency_ms: None,
                max_exception_rate_percent: None,
                check_slos: false,
                max_slo_burn_rate: 2.0,
                check_monitors: true,
                allow_insufficient_data: false,
            })
            .await;
        sqlx::query(r#"ALTER TABLE "Monitor_tmp_wf" RENAME TO "Monitor""#)
            .execute(&live_pool)
            .await?;
        assert!(mon_err.is_err());

        sqlx::query(
            r#"ALTER TABLE "ServiceLevelObjective" RENAME TO "ServiceLevelObjective_tmp_wf""#,
        )
        .execute(&live_pool)
        .await?;
        let slo_err = live_reader
            .read_health(&ProductionHealthQuery {
                project_id: live_proj.to_string(),
                service_id: live_svc_id.to_string(),
                window_minutes: 15,
                baseline_version: None,
                canary_version: None,
                max_error_rate_percent: 5.0,
                max_p99_latency_ms: None,
                max_exception_rate_percent: None,
                check_slos: true,
                max_slo_burn_rate: 2.0,
                check_monitors: false,
                allow_insufficient_data: false,
            })
            .await;
        sqlx::query(
            r#"ALTER TABLE "ServiceLevelObjective_tmp_wf" RENAME TO "ServiceLevelObjective""#,
        )
        .execute(&live_pool)
        .await?;
        assert!(slo_err.is_err());
    }

    srv.abort();
    Ok(())
}
