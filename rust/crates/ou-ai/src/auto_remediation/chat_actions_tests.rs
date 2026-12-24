use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::workspace_messaging::{NotPortedWorkspaceMessaging, WorkspaceType};
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_notifications::chat_members::ChatMember;
use ou_notifications::remediation_approval::{
    RemediationApprovalPresses, RemediationPress, RemediationPressOutcome, DISMISS_REMEDIATION,
    SUBMIT_APPROVE_REMEDIATION, VIEW_APPROVE_REMEDIATION,
};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn member_with_perms(project_id: Uuid, user_id: Uuid, perms: &[&str]) -> ChatMember {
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
    ChatMember {
        project_id,
        user_id,
        props,
    }
}

#[test]
fn pure_chat_actions_helpers_cover_subject_words_capitalization_and_refusals() {
    assert_eq!(
        fix_subject_words(Some(Uuid::new_v4()), None),
        "the incident"
    );
    assert_eq!(fix_subject_words(None, Some(Uuid::new_v4())), "the alert");
    assert_eq!(fix_subject_words(None, None), "its incident or alert");
    assert_eq!(capitalize_first("the alert"), "The alert");
    assert_eq!(capitalize_first(""), "");
}

#[tokio::test]
async fn chat_actions_press_handles_dialog_dismiss_late_press_two_person_and_auth_with_live_pg(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let handler = AiRemediationApprovalPresses::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(NotPortedWorkspaceMessaging),
        Some("https://oneuptime.example/dashboard/".to_string()),
        Some("AcmeOps".to_string()),
    );
    assert!(format!("{handler:?}").contains("AcmeOps"));

    let project_id = Uuid::new_v4();
    let user1_id = Uuid::new_v4();
    let user2_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireTwoApprovalsForRiskierFixes")
           VALUES ($1, 1, 'ChatActProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("cap-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    for (uid, name) in [(user1_id, "Alice"), (user2_id, "Bob")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(format!(
            "{}-{}@example.com",
            name.to_lowercase(),
            uid.simple()
        ))
        .bind(format!("{}-{}", name.to_lowercase(), uid.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Investigating', 'inv', 1, '#ff0000')"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'SEV1', 'sev1', 1, '#ff0000')"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Checkout 500s', $3, $4, $5, 7, 'INC-7', $6)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "order", "color", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', 1, '#ff0000', TRUE)"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Critical', 'crit', 1, '#ff0000')"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "isOwnerNotifiedOfAlertCreation")
           VALUES ($1, 1, $2, 'CPU High', $3, $4, 3, 'AL-3', FALSE)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .execute(&pool)
    .await?;

    let owner1 = member_with_perms(project_id, user1_id, &["ProjectOwner"]);
    let no_perms = member_with_perms(project_id, user2_id, &[]);

    // 1. Bad action value
    let bad_val = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: "not-a-valid-value",
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    assert!(matches!(bad_val, RemediationPressOutcome::Answer { .. }));

    // 2. Missing suggestion -> not_found_outcome
    let missing_val = encode_action_value(Uuid::new_v4(), &"a".repeat(16), None);
    let not_found = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &missing_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    assert!(matches!(
        not_found,
        RemediationPressOutcome::Answer { text, .. } if text.contains("no longer in AcmeOps")
    ));

    // 3. Suggested McpToolCalls on incident (requires 2 approvals)
    let mcp_server_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", "version", "projectId", "name", "url", "authType", "isEnabled")
           VALUES ($1, 1, $2, 'k8s-ops', 'https://mcp.example.com/mcp', 'None', TRUE)"#,
    )
    .bind(mcp_server_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let sug_id = Uuid::new_v4();
    let mcp_plan = json!({
        "calls": [{
            "sequence": 1,
            "serverId": mcp_server_id.to_string(),
            "serverNameSnapshot": "k8s-ops",
            "toolName": "restart_deployment",
            "arguments": {"name": "checkout"},
            "status": "Proposed"
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "mcpToolCallPlan"
           ) VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'McpToolCalls', $4)"#,
    )
    .bind(sug_id)
    .bind(project_id)
    .bind(incident_id)
    .bind(&mcp_plan)
    .execute(&pool)
    .await?;

    let loaded = handler
        .read_fix_row(project_id, sug_id)
        .await
        .ok_or("expected loaded suggestion")?;
    let fp = fix_fingerprint(&loaded.fix);
    let action_val = encode_action_value(sug_id, &fp, Some("first"));

    // 4. Unauthorized user refused
    let denied = handler
        .press(RemediationPress {
            member: &no_perms,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &action_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    assert!(matches!(denied, RemediationPressOutcome::Answer { .. }));

    // 5. VIEW_APPROVE_REMEDIATION opens dialog
    let dialog_out = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &action_val,
            workspace_type: WorkspaceType::MicrosoftTeams,
        })
        .await;
    let RemediationPressOutcome::Dialog(dialog) = dialog_out else {
        return Err(format!("expected Dialog, got {dialog_out:?}").into());
    };
    let submit_val = dialog.value;

    // 6. Unsupported action_id
    let unknown_act = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: "unknown_action",
            value: &submit_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    assert!(matches!(
        unknown_act,
        RemediationPressOutcome::Answer { text, .. } if text.contains("Unsupported")
    ));

    // 7. First approval on 2-person suggestion + repeat press by SAME person blocked!
    let first_app = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: SUBMIT_APPROVE_REMEDIATION,
            value: &submit_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    assert!(
        matches!(
            &first_app,
            RemediationPressOutcome::Answer { text, .. } if text.contains("approved this fix first")
        ),
        "unexpected first_app: {first_app:?}"
    );
    let repeat_same = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &submit_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    assert!(
        matches!(
            &repeat_same,
            RemediationPressOutcome::Answer { text, .. } if text.contains("already approved")
        ),
        "unexpected repeat_same: {repeat_same:?}"
    );

    // 8. DISMISS_REMEDIATION with wrong fingerprint rejected, then valid fingerprint dismisses
    let bad_fp_val = encode_action_value(sug_id, "0000000000000000", None);
    let plan_changed = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: DISMISS_REMEDIATION,
            value: &bad_fp_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    let changed_since = format!(
        "This fix changed after the message you pressed was posted, so nothing was done. Open it in {} to see what it runs now.",
        handler.product_name
    );
    assert!(matches!(
        plan_changed,
        RemediationPressOutcome::Answer { text, .. } if text == changed_since
    ));

    // What they may not do is said as it is refused, and a check that failed by our own name.
    assert_eq!(
        handler.refusal_message(DbError::NotAuthorized("denied".to_string())),
        "denied"
    );
    assert_eq!(
        handler.refusal_message(DbError::BadData("bad".to_string())),
        "bad"
    );
    assert_eq!(
        handler.refusal_message(DbError::Database("pg down".to_string())),
        format!(
            "{} could not check what you may do in this project. Please try again in a minute.",
            handler.product_name
        )
    );

    let dismissed = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: DISMISS_REMEDIATION,
            value: &action_val,
            workspace_type: WorkspaceType::Mattermost,
        })
        .await;
    assert!(matches!(
        dismissed,
        RemediationPressOutcome::Answer { text, .. } if text.contains("dismissed this fix")
    ));

    // 9. Late press on already-dismissed suggestion
    let late_dismissed = handler
        .press(RemediationPress {
            member: &owner1,
            action_id: DISMISS_REMEDIATION,
            value: &action_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    assert!(matches!(
        late_dismissed,
        RemediationPressOutcome::Answer { text, .. } if text.contains("already dismissed by Alice")
    ));

    // 10. Late press coverage for Alert (Approved, AutoExecuted, NoneApplicable)
    for (status, expected_sub) in [
        ("Approved", "already approved"),
        ("AutoExecuted", "already made this fix"),
        ("NoneApplicable", "no longer waits"),
    ] {
        let sid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "alertId", "status", "executionMode",
                   "suggestionType", "approvedByUserId"
               ) VALUES ($1, 1, $2, $3, $4, 'Suggest', 'Runbook', $5)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(alert_id)
        .bind(status)
        .bind(if status == "Approved" {
            Some(user1_id)
        } else {
            None
        })
        .execute(&pool)
        .await?;
        let val = encode_action_value(sid, &"b".repeat(16), None);
        let out = handler
            .press(RemediationPress {
                member: &owner1,
                action_id: VIEW_APPROVE_REMEDIATION,
                value: &val,
                workspace_type: WorkspaceType::Matrix,
            })
            .await;
        assert!(matches!(
            out,
            RemediationPressOutcome::Answer { text, .. } if text.contains(expected_sub)
        ));
    }

    Ok(())
}
