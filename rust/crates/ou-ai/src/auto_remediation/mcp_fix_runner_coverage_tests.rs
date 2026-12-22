use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use super::*;
use crate::external_mcp::check::ExternalMcpSettings;
use crate::external_mcp::store::PgExternalMcpServerStore;
use crate::external_mcp::toolkit::{
    ExternalMcpAccess, McpChangeDecision, McpChangeHandler, McpChangeOutcome, McpChangeRequest,
    McpServerAllowance,
};
use crate::run_limits::PgAiRunLimitsReader;
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubLlm;

#[async_trait]
impl ProjectLlm for StubLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }
    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("stub".to_string()))
    }
}

fn make_services(pool: &PgPool) -> (QueuedRunServices, RemediationServices) {
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let remediation =
        RemediationServices::new(pool.clone(), db, Arc::new(RecordedChannels::default()));
    let services = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: Arc::new(StubLlm),
        run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: Some(remediation.clone()),
        recording_sample_percent: 0,
    };
    (services, remediation)
}

async fn insert_ai_run(
    pool: &PgPool,
    project_id: Uuid,
    suggestion_id: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "title",
               "triggeredByAutoRemediationSuggestionId"
           ) VALUES ($1, 1, $2, 'RemediationExecution', 'Running', 'MCP Fix Run', $3)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(suggestion_id)
    .execute(pool)
    .await?;
    Ok(run_id)
}

fn stub_suggestion(
    id: Uuid,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    rule_id: Option<Uuid>,
) -> Suggestion {
    Suggestion {
        id,
        project_id,
        incident_id,
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: rule_id,
        rule_name_snapshot: rule_id.map(|_| "Ops Rule".to_string()),
        suggestion_type: SuggestionType::McpToolCalls,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        kubernetes_cluster_id: None,
        resource_type: None,
        resource_id: None,
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: Some(15),
        created_at: Some(Utc::now()),
        updated_at: Some(Utc::now()),
        approved_at: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    }
}

#[tokio::test]
async fn mcp_fix_runner_covers_dispatch_gates_change_handler_settling_and_server_checks(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (services, remediation) = make_services(&pool);

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();

    for (pid, slug) in [(project_id, "mcp-a"), (other_project_id, "mcp-b")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "requireTwoApprovalsForRiskierFixes")
               VALUES ($1, 1, 'McpProj', $2, TRUE, FALSE)"#,
        )
        .bind(pid)
        .bind(format!("{slug}-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Checkout outage', 'checkout-outage', $3, $4, 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    // 1. execute_remediation: run without suggestionId -> error
    let run_no_sug = insert_ai_run(&pool, project_id, None).await?;
    assert!(
        execute_remediation(&services, &remediation, run_no_sug, project_id, None)
            .await
            .is_err()
    );

    // 2. execute_remediation: run pointing to non-existent suggestion -> error
    let run_missing_sug = insert_ai_run(&pool, project_id, Some(Uuid::new_v4())).await?;
    assert!(
        execute_remediation(&services, &remediation, run_missing_sug, project_id, None)
            .await
            .is_err()
    );

    // 3. execute_remediation: cross-project mismatch -> error; Runbook type -> error
    let rb_sug = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'Runbook')"#,
    )
    .bind(rb_sug)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let run_cross = insert_ai_run(&pool, other_project_id, Some(rb_sug)).await?;
    assert!(
        execute_remediation(&services, &remediation, run_cross, other_project_id, None)
            .await
            .is_err()
    );
    let run_rb = insert_ai_run(&pool, project_id, Some(rb_sug)).await?;
    assert!(
        execute_remediation(&services, &remediation, run_rb, project_id, None)
            .await
            .is_err()
    );

    // 4. execute_remediation: another run's round completes quietly
    let other_round_sug = Uuid::new_v4();
    let owning_run = insert_ai_run(&pool, project_id, None).await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "aiRunId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, $4, 'Planning', 'Suggest', 'McpToolCalls')"#,
    )
    .bind(other_round_sug)
    .bind(project_id)
    .bind(incident_id)
    .bind(owning_run)
    .execute(&pool)
    .await?;
    let stale_run = insert_ai_run(&pool, project_id, Some(other_round_sug)).await?;
    let quiet = execute_remediation(&services, &remediation, stale_run, project_id, None)
        .await
        .map_err(|e| format!("{e}"))?;
    assert_eq!(quiet.run_id, stale_run);

    // 5. execute_mcp_fix: non-Planning status -> completes quietly
    let settled_sug = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Dismissed', 'Suggest', 'McpToolCalls')"#,
    )
    .bind(settled_sug)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let run_settled = insert_ai_run(&pool, project_id, Some(settled_sug)).await?;
    assert!(
        execute_remediation(&services, &remediation, run_settled, project_id, None)
            .await
            .is_ok()
    );

    // 6. execute_mcp_fix: no incident/alert subject -> error
    let nosub_sug = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, 'Planning', 'Suggest', 'McpToolCalls')"#,
    )
    .bind(nosub_sug)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let run_nosub = insert_ai_run(&pool, project_id, Some(nosub_sug)).await?;
    assert!(
        execute_remediation(&services, &remediation, run_nosub, project_id, None)
            .await
            .is_err()
    );

    // 7. execute_mcp_fix: stranded sent_calls > 0 -> settles stranded quietly
    let stranded_sug = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType", "mcpToolCallPlan")
           VALUES ($1, 1, $2, $3, 'Planning', 'FullAuto', 'McpToolCalls', $4)"#,
    )
    .bind(stranded_sug)
    .bind(project_id)
    .bind(incident_id)
    .bind(json!({"calls": [{"sequence": 1, "serverId": Uuid::new_v4().to_string(), "serverNameSnapshot": "ops", "toolName": "restart", "status": "Running"}]}))
    .execute(&pool)
    .await?;
    let run_stranded = insert_ai_run(&pool, project_id, Some(stranded_sug)).await?;
    assert!(
        execute_remediation(&services, &remediation, run_stranded, project_id, None)
            .await
            .is_ok()
    );

    // 8. execute_mcp_fix: missing services.external_mcp -> ends as error; AI disabled -> NoneApplicable
    let no_ext_sug = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'McpToolCalls')"#,
    )
    .bind(no_ext_sug)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let run_no_ext = insert_ai_run(&pool, project_id, Some(no_ext_sug)).await?;
    assert!(
        execute_remediation(&services, &remediation, run_no_ext, project_id, None)
            .await
            .is_err()
    );

    // Turn AI off -> settles NoneApplicable cleanly!
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let run_ai_off = insert_ai_run(&pool, project_id, Some(no_ext_sug)).await?;
    assert!(
        execute_remediation(&services, &remediation, run_ai_off, project_id, None)
            .await
            .is_ok()
    );
    let st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(no_ext_sug)
            .fetch_one(&pool)
            .await?;
    assert_eq!(st, "NoneApplicable");
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // 8b. execute_mcp_fix: services.external_mcp configured, but no enabled MCP servers -> NoneApplicable
    let no_srv_sug = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'McpToolCalls')"#,
    )
    .bind(no_srv_sug)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let run_no_srv = insert_ai_run(&pool, project_id, Some(no_srv_sug)).await?;
    let mut services_with_mcp = services.clone();
    services_with_mcp.external_mcp = Some(ExternalMcpAccess {
        store: Arc::new(PgExternalMcpServerStore::new(
            pool.clone(),
            Arc::clone(&remediation.db),
            "test-secret",
            None,
        )),
        settings: ExternalMcpSettings::default(),
    });
    assert!(execute_remediation(
        &services_with_mcp,
        &remediation,
        run_no_srv,
        project_id,
        None
    )
    .await
    .is_ok());
    let no_srv_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(no_srv_sug)
            .fetch_one(&pool)
            .await?;
    assert_eq!(no_srv_st, "NoneApplicable");

    // 9. fix_target across rule states (missing, disabled, fixes=false, FullAuto + named server)
    let rule_id = Uuid::new_v4();
    let mcp_server = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", "version", "projectId", "name", "url", "authType", "isEnabled", "tools")
           VALUES ($1, 1, $2, 'k8s', 'https://mcp.example.com', 'None', TRUE, NULL)"#,
    )
    .bind(mcp_server)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let fix_missing_rule =
        stub_suggestion(Uuid::new_v4(), project_id, Some(incident_id), Some(rule_id));
    assert!(fix_target(&pool, &fix_missing_rule, true, "OneUptime AI")
        .await?
        .is_err());

    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType", "isEnabled", "fixes", "executionMode")
           VALUES ($1, 1, $2, 'Auto MCP Rule', 'Incident', FALSE, TRUE, 'FullAuto')"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(fix_target(&pool, &fix_missing_rule, true, "OneUptime AI")
        .await?
        .is_err());

    sqlx::query(
        r#"UPDATE "AutoRemediationRule" SET "isEnabled" = TRUE, "fixes" = FALSE WHERE "_id" = $1"#,
    )
    .bind(rule_id)
    .execute(&pool)
    .await?;
    assert!(fix_target(&pool, &fix_missing_rule, true, "OneUptime AI")
        .await?
        .is_err());

    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "fixes" = TRUE WHERE "_id" = $1"#)
        .bind(rule_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRuleExternalMcpServer" ("autoRemediationRuleId", "externalMcpServerId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_id)
    .bind(mcp_server)
    .execute(&pool)
    .await?;
    let target = fix_target(&pool, &fix_missing_rule, true, "OneUptime AI")
        .await?
        .map_err(|e| format!("{e}"))?;
    assert_eq!(target.mode, McpFixMode::MakeChanges);
    assert_eq!(
        target.allowance,
        McpServerAllowance::Only(HashSet::from([mcp_server]))
    );

    // fix_brief in both modes
    let brief_auto = fix_brief(
        &pool,
        &fix_missing_rule,
        Subject::Incident(incident_id),
        McpFixMode::MakeChanges,
    )
    .await?;
    assert!(brief_auto.contains("runs right away"));
    let fix_no_rule = stub_suggestion(Uuid::new_v4(), project_id, Some(incident_id), None);
    let brief_prop = fix_brief(
        &pool,
        &fix_no_rule,
        Subject::Incident(incident_id),
        McpFixMode::Propose,
    )
    .await?;
    assert!(brief_prop.contains("No AI rule is set up"));

    // 10. FixChanges::decide & finished (Propose, MakeChanges -> Run -> Succeeded & Failed, cap >= 5, dismissed)
    let change_sug = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Planning', 'FullAuto', 'McpToolCalls')"#,
    )
    .bind(change_sug)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;

    let propose_handler = FixChanges {
        pool: pool.clone(),
        project_id,
        suggestion_id: change_sug,
        mode: McpFixMode::Propose,
        calls: Mutex::new(Vec::new()),
    };
    let dec = propose_handler
        .decide(McpChangeRequest {
            server_id: mcp_server,
            server_name: "k8s".to_string(),
            tool_name: "scale_deploy".to_string(),
            arguments: Map::new(),
        })
        .await;
    assert!(matches!(dec, McpChangeDecision::NotRun(msg) if msg.contains("Recorded for approval")));

    let auto_handler = FixChanges {
        pool: pool.clone(),
        project_id,
        suggestion_id: change_sug,
        mode: McpFixMode::MakeChanges,
        calls: Mutex::new(Vec::new()),
    };
    let dec_run = auto_handler
        .decide(McpChangeRequest {
            server_id: mcp_server,
            server_name: "k8s".to_string(),
            tool_name: "restart_pod".to_string(),
            arguments: Map::new(),
        })
        .await;
    if let McpChangeDecision::Run(ticket) = dec_run {
        auto_handler
            .finished(
                ticket,
                McpChangeOutcome {
                    is_error: false,
                    text: "Pod restarted".to_string(),
                },
            )
            .await;
    }
    let dec_run2 = auto_handler
        .decide(McpChangeRequest {
            server_id: mcp_server,
            server_name: "k8s".to_string(),
            tool_name: "flush_cache".to_string(),
            arguments: Map::new(),
        })
        .await;
    if let McpChangeDecision::Run(ticket2) = dec_run2 {
        auto_handler
            .finished(
                ticket2,
                McpChangeOutcome {
                    is_error: true,
                    text: "Connection refused".to_string(),
                },
            )
            .await;
    }

    // Fill to MAX_MCP_TOOL_CALLS_PER_FIX and verify cap refusal
    {
        let mut guard = auto_handler.calls.lock().await;
        while guard.len() < MAX_MCP_TOOL_CALLS_PER_FIX {
            let next_seq = guard.len() + 1;
            guard.push(json!({"sequence": next_seq}));
        }
    }
    let capped_dec = auto_handler
        .decide(McpChangeRequest {
            server_id: mcp_server,
            server_name: "k8s".to_string(),
            tool_name: "extra".to_string(),
            arguments: Map::new(),
        })
        .await;
    assert!(matches!(capped_dec, McpChangeDecision::NotRun(msg) if msg.contains("at most 5")));

    // 11. settle_after_run across: sent+failed, sent+succeeded, proposed, empty -> NoneApplicable
    for (label, calls, expected_status) in [
        (
            "failed",
            vec![
                json!({"sequence": 1, "serverId": mcp_server.to_string(), "serverNameSnapshot": "k8s", "toolName": "a", "status": "Failed"}),
            ],
            "AutoExecuted",
        ),
        (
            "succeeded",
            vec![
                json!({"sequence": 1, "serverId": mcp_server.to_string(), "serverNameSnapshot": "k8s", "toolName": "a", "status": "Succeeded"}),
            ],
            "AutoExecuted",
        ),
        (
            "proposed",
            vec![
                json!({"sequence": 1, "serverId": mcp_server.to_string(), "serverNameSnapshot": "k8s", "toolName": "a", "status": "Proposed"}),
            ],
            "Suggested",
        ),
        ("none", vec![], "NoneApplicable"),
    ] {
        let sid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
               VALUES ($1, 1, $2, $3, 'Planning', 'FullAuto', 'McpToolCalls')"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(incident_id)
        .execute(&pool)
        .await?;
        let sug = stub_suggestion(sid, project_id, Some(incident_id), None);
        settle_after_run(&remediation, &sug, calls, &format!("Analysis {label}")).await?;
        let got: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(sid)
        .fetch_one(&pool)
        .await?;
        assert_eq!(got, expected_status, "case {label}");
    }

    // 12. has_servers_that_may_fix across empty Only, unread tools (true), readOnly tools (false), write tool (true)
    assert!(
        !has_servers_that_may_fix(&pool, project_id, &McpServerAllowance::Only(HashSet::new()))
            .await?
    );
    assert!(has_servers_that_may_fix(&pool, project_id, &McpServerAllowance::Every).await?);

    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "tools" = $1 WHERE "_id" = $2"#)
        .bind(json!([{"name": "get_pods", "readsOnly": true, "isEnabled": true}]))
        .bind(mcp_server)
        .execute(&pool)
        .await?;
    assert!(!has_servers_that_may_fix(&pool, project_id, &McpServerAllowance::Every).await?);

    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "tools" = $1 WHERE "_id" = $2"#)
        .bind(json!([{"name": "restart_pod", "readsOnly": false, "isEnabled": true, "fingerprint": "fp-1"}]))
        .bind(mcp_server)
        .execute(&pool)
        .await?;
    assert!(has_servers_that_may_fix(&pool, project_id, &McpServerAllowance::Every).await?);

    // 13. Valid 64-hex fingerprint tool -> checks ExternalMcpToolReadOnlyMark table:
    //     unmarked -> true; marked with matching fingerprint -> false; lapsed fingerprint -> true;
    //     Only(other_id) -> skips server -> false.
    let fp = "a".repeat(64);
    let stale_fp = "b".repeat(64);
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "tools" = $1 WHERE "_id" = $2"#)
        .bind(json!([{"name": "inspect_pod", "readsOnly": false, "serverMarksAsChange": false, "fingerprint": fp}]))
        .bind(mcp_server)
        .execute(&pool)
        .await?;
    assert!(
        !has_servers_that_may_fix(
            &pool,
            project_id,
            &McpServerAllowance::Only(HashSet::from([Uuid::new_v4()])),
        )
        .await?
    );
    assert!(has_servers_that_may_fix(&pool, project_id, &McpServerAllowance::Every).await?);

    let mark_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpToolReadOnlyMark" (
               "_id", "version", "projectId", "externalMcpServerId", "toolName", "toolFingerprint"
           ) VALUES ($1, 1, $2, $3, 'inspect_pod', $4)"#,
    )
    .bind(mark_id)
    .bind(project_id)
    .bind(mcp_server)
    .bind(&fp)
    .execute(&pool)
    .await?;
    assert!(!has_servers_that_may_fix(&pool, project_id, &McpServerAllowance::Every).await?);

    sqlx::query(
        r#"UPDATE "ExternalMcpToolReadOnlyMark" SET "toolFingerprint" = $1 WHERE "_id" = $2"#,
    )
    .bind(&stale_fp)
    .bind(mark_id)
    .execute(&pool)
    .await?;
    assert!(has_servers_that_may_fix(&pool, project_id, &McpServerAllowance::Every).await?);

    Ok(())
}
