use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;
use crate::code_webhooks::ProductNameSource;
use crate::unified_approval::UnifiedApprovalDecisionRequest;

#[derive(Debug)]
struct CustomBrandName;

#[async_trait]
impl ProductNameSource for CustomBrandName {
    async fn product_name(&self) -> Option<String> {
        Some("Acme Enterprise".to_string())
    }
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn viewer_props(project_id: Uuid, user_id: Uuid, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn decision_request(
    action: UnifiedApprovalDecisionAction,
    fp: Option<String>,
    step: Option<String>,
    from: Option<&str>,
) -> UnifiedApprovalDecisionRequest {
    UnifiedApprovalDecisionRequest {
        action,
        plan_fingerprint: fp,
        reason: None,
        expected_approval_step: step,
        targets: None,
        tool_decisions: None,
        from: from.map(ToString::to_string),
    }
}

#[test]
fn pure_auto_remediation_approval_helpers_and_normalization_cover_all_variants() {
    assert_eq!(approval_source(Some("Slack")), "Slack");
    assert_eq!(approval_source(Some("MicrosoftTeams")), "MicrosoftTeams");
    assert_eq!(approval_source(Some("Mattermost")), "Mattermost");
    assert_eq!(approval_source(Some("Dashboard")), "Dashboard");
    assert_eq!(approval_source(None), "Dashboard");

    assert_eq!(
        describe_where(Some("MicrosoftTeams")),
        " from Microsoft Teams"
    );
    assert_eq!(describe_where(Some("Slack")), " from Slack");
    assert_eq!(describe_where(Some("Mattermost")), " from Mattermost");
    assert_eq!(describe_where(Some("Matrix")), " from Matrix");
    assert_eq!(describe_where(Some("Dashboard")), "");
    assert_eq!(describe_where(None), "");

    assert_eq!(count_of(1, "command", "commands"), "1 command");
    assert_eq!(count_of(3, "command", "commands"), "3 commands");

    // dismissal_markdown_for_fields across all 5 branches
    let mcp_sent = json!({
        "calls": [
            {"toolName": "restart_pod", "status": "Succeeded"},
            {"toolName": "scale_up", "status": "Proposed"}
        ]
    });
    assert!(dismissal_markdown_for_fields(
        "McpToolCalls",
        None,
        Some(&mcp_sent),
        None,
        Some("Slack")
    )
    .contains("1 change through MCP servers had ALREADY been made"));

    let mcp_proposed = json!({"calls": [{"toolName": "restart_pod", "status": "Proposed"}]});
    assert!(
        dismissal_markdown_for_fields("McpToolCalls", None, Some(&mcp_proposed), None, None)
            .contains("fix through MCP servers will not be made")
    );

    let cmd_ran = json!({
        "commands": [
            {"command": "kubectl rollout restart deploy/api", "execution": {"status": "Succeeded"}},
            {"command": "kubectl get pods", "execution": null}
        ]
    });
    assert!(dismissal_markdown_for_fields(
        "CommandPlan",
        Some(&cmd_ran),
        None,
        None,
        Some("MicrosoftTeams")
    )
    .contains("1 command had ALREADY run"));

    let cmd_pending = json!({"commands": [{"command": "kubectl scale deploy/api --replicas=3"}]});
    assert!(
        dismissal_markdown_for_fields("CommandPlan", Some(&cmd_pending), None, None, None)
            .contains("AI-composed command plan will not be run")
    );

    assert!(
        dismissal_markdown_for_fields("Runbook", None, None, Some("Restart API"), None)
            .contains("runbook \"Restart API\" will not be run")
    );
    assert!(
        dismissal_markdown_for_fields("Runbook", None, None, Some("   "), None)
            .contains("(not yet picked)")
    );

    // normalize across McpToolCalls, CommandPlan (risky & safe), Runbook (with/without incident/alert)
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let ctx = ApprovalContext::new(
        &project_id.to_string(),
        &user_id.to_string(),
        &viewer_props(project_id, user_id, &["ProjectOwner"]),
        Utc::now(),
    );

    let mcp_row_val = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "suggestionType": "McpToolCalls",
        "alertId": Uuid::new_v4().to_string(),
        "ruleNameSnapshot": "Auto MCP",
        "rationaleMarkdown": "Restart degraded pods",
        "mcpToolCallPlan": {
            "calls": [
                {"sequence": 1, "serverId": Uuid::new_v4().to_string(), "serverNameSnapshot": "kagent", "toolName": "restart_pod", "status": "Proposed"},
                {"sequence": 2, "serverId": Uuid::new_v4().to_string(), "toolName": "drain_node", "status": "Proposed"}
            ]
        },
        "firstApprovedByUserId": user_id.to_string()
    });
    let mut mcp_row = mcp_row_val.as_object().cloned().unwrap_or_default();
    let fp = compute_remediation_plan_fingerprint(
        "McpToolCalls",
        None,
        None,
        mcp_row.get("mcpToolCallPlan"),
    );
    mcp_row.insert("firstApprovedPlanFingerprint".to_string(), json!(fp));
    let mcp_item = normalize(&mcp_row, true, &ctx);
    assert!(mcp_item.is_some());
    if let Some(item) = mcp_item {
        assert_eq!(item.risk_level, UnifiedApprovalRiskLevel::Critical);
        assert_eq!(item.status, UnifiedApprovalStatus::AwaitingSecondApproval);
        assert_eq!(item.required_approvals, 2);
        assert_eq!(item.received_approvals, 1);
        assert_eq!(item.subject_type.as_deref(), Some(subject_type::ALERT));
        assert!(item.action_preview.as_deref().is_some_and(
            |p| p.contains("kagent.restart_pod") && p.contains("MCP server.drain_node")
        ));
    }

    let risky_cmd_row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "suggestionType": "CommandPlan",
        "incidentId": Uuid::new_v4().to_string(),
        "commandPlan": {
            "commands": [{"command": "kubectl delete pod broken-1", "tier": "RiskyWrite"}]
        }
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let risky_item = normalize(&risky_cmd_row, true, &ctx);
    assert!(risky_item.is_some_and(|i| {
        i.risk_level == UnifiedApprovalRiskLevel::High
            && i.required_approvals == 2
            && i.subject_type.as_deref() == Some(subject_type::INCIDENT)
    }));

    let safe_cmd_row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "suggestionType": "CommandPlan",
        "commandPlan": {"commands": [{"command": "kubectl scale deploy/web --replicas=4"}]}
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let safe_item = normalize(&safe_cmd_row, false, &ctx);
    assert!(safe_item.is_some_and(|i| {
        i.risk_level == UnifiedApprovalRiskLevel::Medium
            && i.subject_type.as_deref() == Some(subject_type::OTHER)
            && i.deep_link_path.is_none()
    }));

    let rb_row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "suggestionType": "Runbook",
        "runbookId": Uuid::new_v4().to_string(),
        "runbookNameSnapshot": "Clear cache"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let rb_item = normalize(&rb_row, false, &ctx);
    assert!(rb_item.is_some_and(|i| {
        i.risk_level == UnifiedApprovalRiskLevel::Low
            && i.action_preview
                .as_deref()
                .is_some_and(|p| p.contains("Start runbook \"Clear cache\""))
    }));
}

#[tokio::test]
async fn auto_remediation_approvals_live_pg_list_find_dismiss_approve_and_product_gates(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let mcp_server_id = Uuid::new_v4();

    for uid in [user1, user2] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, 'Approver', $3)"#,
        )
        .bind(uid)
        .bind(format!("user-{}@example.com", uid.simple()))
        .bind(format!("user-{}", uid.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "requireTwoApprovalsForRiskierFixes")
           VALUES ($1, 1, 'ApprovalProj', $2, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("appr-{}", project_id.simple()))
    .execute(&pool)
    .await?;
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
           VALUES ($1, 1, $2, 'API Down', 'api-down', $3, $4, 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'CPU High', $3, $4, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", "version", "projectId", "name", "url", "authType", "isEnabled")
           VALUES ($1, 1, $2, 'kagent', 'https://mcp.example.com/mcp', 'None', TRUE)"#,
    )
    .bind(mcp_server_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let mcp_plan = json!({
        "calls": [{
            "sequence": 1,
            "serverId": mcp_server_id.to_string(),
            "serverNameSnapshot": "kagent",
            "toolName": "restart_deployment",
            "arguments": {"name": "api"},
            "status": "Proposed"
        }]
    });
    let sug_mcp = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "mcpToolCallPlan", "ruleNameSnapshot"
           ) VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'McpToolCalls', $4, 'Auto MCP')"#,
    )
    .bind(sug_mcp)
    .bind(project_id)
    .bind(incident_id)
    .bind(&mcp_plan)
    .execute(&pool)
    .await?;

    let sug_dismiss = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "alertId", "status", "executionMode",
               "suggestionType", "runbookNameSnapshot"
           ) VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'Runbook', 'Restart Alert Target')"#,
    )
    .bind(sug_dismiss)
    .bind(project_id)
    .bind(alert_id)
    .execute(&pool)
    .await?;

    let products = ServerProducts::new(Arc::clone(&service), "", false);
    let source = AutoRemediationApprovals::new(pool.clone(), Arc::clone(&service))
        .with_server_products(products)
        .with_workspace_messaging(
            Arc::new(RecordedChannels::default()),
            Some("https://oneuptime.test".to_string()),
        )
        .with_product_name(Arc::new(CustomBrandName));
    assert_eq!(source.engine(), UnifiedApprovalEngine::AutoRemediation);

    let now = Utc::now();
    let owner1_ctx = ApprovalContext::new(
        &project_id.to_string(),
        &user1.to_string(),
        &viewer_props(project_id, user1, &["ProjectOwner"]),
        now,
    );
    let owner2_ctx = ApprovalContext::new(
        &project_id.to_string(),
        &user2.to_string(),
        &viewer_props(project_id, user2, &["ProjectOwner"]),
        now,
    );
    let viewer_only_ctx = ApprovalContext::new(
        &project_id.to_string(),
        &user1.to_string(),
        &viewer_props(project_id, user1, &["ReadAutoRemediationSuggestion"]),
        now,
    );
    let no_perm_ctx = ApprovalContext::new(
        &project_id.to_string(),
        &user1.to_string(),
        &viewer_props(project_id, user1, &[]),
        now,
    );

    // Unreadable returns empty list and None on find; invalid uuid returns None
    assert!(source.list_pending(&no_perm_ctx, 20).await?.is_empty());
    assert!(source
        .find(&no_perm_ctx, &sug_mcp.to_string())
        .await?
        .is_none());
    assert!(source.find(&owner1_ctx, "not-a-uuid").await?.is_none());

    // Owner lists both pending suggestions
    let listed = source.list_pending(&owner1_ctx, 20).await?;
    assert_eq!(listed.len(), 2);

    let mcp_item = source
        .find(&owner1_ctx, &sug_mcp.to_string())
        .await?
        .ok_or("expected sug_mcp")?;
    let dismiss_item = source
        .find(&owner1_ctx, &sug_dismiss.to_string())
        .await?
        .ok_or("expected sug_dismiss")?;

    // Invalid UUID on decide -> BadData
    assert!(source
        .decide(
            &owner1_ctx,
            "bad-uuid",
            &decision_request(UnifiedApprovalDecisionAction::Dismiss, None, None, None),
            &dismiss_item,
        )
        .await
        .is_err());

    // Viewer without runbook execute permission refused on dismiss and approve
    assert!(source
        .decide(
            &viewer_only_ctx,
            &sug_dismiss.to_string(),
            &decision_request(UnifiedApprovalDecisionAction::Dismiss, None, None, None),
            &dismiss_item,
        )
        .await
        .is_err());
    assert!(source
        .decide(
            &viewer_only_ctx,
            &sug_mcp.to_string(),
            &decision_request(UnifiedApprovalDecisionAction::Approve, None, None, None),
            &mcp_item,
        )
        .await
        .is_err());

    // Missing suggestion returns NotFound on dismiss and approve
    let missing = Uuid::new_v4().to_string();
    assert!(source
        .decide(
            &owner1_ctx,
            &missing,
            &decision_request(UnifiedApprovalDecisionAction::Dismiss, None, None, None),
            &dismiss_item,
        )
        .await
        .is_err());
    assert!(source
        .decide(
            &owner1_ctx,
            &missing,
            &decision_request(UnifiedApprovalDecisionAction::Approve, None, None, None),
            &mcp_item,
        )
        .await
        .is_err());

    // Dismiss alert suggestion succeeds, then second dismiss fails CAS, and find returns None
    let dismissed = source
        .decide(
            &owner1_ctx,
            &sug_dismiss.to_string(),
            &decision_request(
                UnifiedApprovalDecisionAction::Dismiss,
                None,
                None,
                Some("Slack"),
            ),
            &dismiss_item,
        )
        .await?;
    assert_eq!(dismissed.status, UnifiedApprovalStatus::Dismissed);
    assert!(source
        .find(&owner1_ctx, &sug_dismiss.to_string())
        .await?
        .is_none());
    assert!(source
        .decide(
            &owner1_ctx,
            &sug_dismiss.to_string(),
            &decision_request(UnifiedApprovalDecisionAction::Dismiss, None, None, None),
            &dismiss_item,
        )
        .await
        .is_err());

    // Approve MCP suggestion with bad fingerprint -> Conflict error mapped cleanly
    assert!(source
        .decide(
            &owner1_ctx,
            &sug_mcp.to_string(),
            &decision_request(
                UnifiedApprovalDecisionAction::Approve,
                Some("0000000000000000".to_string()),
                None,
                Some("Slack"),
            ),
            &mcp_item,
        )
        .await
        .is_err());

    // 1st of 2 approvals -> AwaitingSecondApproval
    let first = source
        .decide(
            &owner1_ctx,
            &sug_mcp.to_string(),
            &decision_request(
                UnifiedApprovalDecisionAction::Approve,
                mcp_item.plan_fingerprint.clone(),
                Some("first".to_string()),
                Some("Slack"),
            ),
            &mcp_item,
        )
        .await?;
    assert_eq!(first.status, UnifiedApprovalStatus::AwaitingSecondApproval);
    assert!(first.is_awaiting_more_approvals);
    assert_eq!(first.received_approvals, 1);
    assert_eq!(first.required_approvals, 2);

    // 2nd of 2 approvals by owner2 -> Approved
    let mcp_after_first = source
        .find(&owner2_ctx, &sug_mcp.to_string())
        .await?
        .ok_or("expected mcp item after first approval")?;
    let second = source
        .decide(
            &owner2_ctx,
            &sug_mcp.to_string(),
            &decision_request(
                UnifiedApprovalDecisionAction::Approve,
                mcp_after_first.plan_fingerprint.clone(),
                None,
                Some("MicrosoftTeams"),
            ),
            &mcp_after_first,
        )
        .await?;
    assert_eq!(second.status, UnifiedApprovalStatus::Approved);
    assert!(!second.is_awaiting_more_approvals);
    assert_eq!(second.received_approvals, 2);

    assert!(
        dismissal_markdown_for_fields("Runbook", None, None, Some("Restart"), Some("Slack"))
            .contains("from Slack")
    );

    Ok(())
}
