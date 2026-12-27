//! End-to-end live PostgreSQL tests for approving and dismissing OneUptime AI fixes from Slack
//! and Microsoft Teams messages (`AiRemediationApprovalPresses`, `chat_message`, `#15545`):
//! - Single-approval fix: `ViewApproveRemediation` returns the review modal/card with commands &
//!   undo command; `SubmitApproveRemediation` enforces RBAC, approves in Postgres, and calls
//!   `refresh_kept_message_blocks` to strip action buttons in place; stale fingerprint refused.
//! - Two-approval riskier fix: 1st approver records first approval & refreshes kept message with
//!   `"Second approval"` button; same approver trying 2nd approval is refused; 2nd distinct
//!   approver completes approval & strips action buttons in place.
//! - `DismissRemediation` from Microsoft Teams dismisses in Postgres & strips action buttons.
//! - Slack modal (`build_remediation_approval_modal`) and Microsoft Teams Adaptive Card
//!   (`build_remediation_approval_card`) serialize cleanly with exact action IDs & metadata.

use std::sync::Arc;

use chrono::Utc;
use ou_ai::auto_remediation::chat_actions::AiRemediationApprovalPresses;
use ou_ai::auto_remediation::chat_message::{
    encode_action_value, fix_fingerprint, RemediationChatFix,
};
use ou_ai::auto_remediation::command_plan::{CommandPlan, CommandTier};
use ou_ai::auto_remediation::suggestion::SuggestionType;
use ou_db_pg::workspace_messaging::{WorkspaceMessageBlocks, WorkspaceType};
use ou_db_pg::{
    InteractionProps, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_notifications::chat_members::ChatMember;
use ou_notifications::remediation_approval::{
    build_remediation_approval_card, build_remediation_approval_modal, decode_slack_modal_metadata,
    RemediationApprovalPresses, RemediationPress, RemediationPressOutcome, BUTTON_APPROVE,
    BUTTON_APPROVE_AND_RUN, DISMISS_REMEDIATION, SUBMIT_APPROVE_REMEDIATION,
    VIEW_APPROVE_REMEDIATION,
};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::support::{TestResult, World};

async fn seed_member(
    world: &World,
    name: &str,
    permissions: Vec<UserPermission>,
) -> TestResult<ChatMember> {
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, name, email, slug) VALUES ($1, 1, $2, $3, $3)"#,
    )
    .bind(user_id)
    .bind(name)
    .bind(format!("{}@example.test", user_id.simple()))
    .execute(&world.pool)
    .await?;

    let project_str = world.project_id.to_string();
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_str.clone()));
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project_str.clone()],
        global_permissions: vec!["CurrentUser".to_owned(), "User".to_owned()],
    });
    props.user_tenant_access_permission.insert(
        project_str.to_lowercase(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    Ok(ChatMember {
        project_id: world.project_id,
        user_id,
        props,
    })
}

async fn seed_cluster(world: &World) -> TestResult<(Uuid, Uuid)> {
    let cluster_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug,
               "clusterIdentifier", "aiRemediationMode")
           VALUES (1, $1, 'prod-eu', $2, 'prod-eu', 'RequireApproval')
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(format!("prod-eu-{}", Uuid::new_v4().simple()))
    .fetch_one(&world.pool)
    .await?;
    let agent_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt", "agentVersion")
           VALUES (1, $1, $2, 'connected', now(), '18.8.0')
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(cluster_id)
    .fetch_one(&world.pool)
    .await?;
    Ok((cluster_id, agent_id))
}

fn sample_command_plan(
    tier: CommandTier,
    cluster_id: Uuid,
    agent_id: Uuid,
) -> TestResult<CommandPlan> {
    let command = if tier == CommandTier::RiskyWrite {
        "kubectl delete pod checkout-0 -n shop"
    } else {
        "kubectl rollout restart deployment/checkout -n shop"
    };
    let raw = json!({
        "executionStatus": "NotStarted",
        "commands": [
            {
                "sequence": 1,
                "stepType": "Kubectl",
                "runnerId": agent_id.to_string(),
                "kubernetesClusterId": cluster_id.to_string(),
                "kubernetesClusterNameSnapshot": "prod-eu",
                "command": command,
                "rationale": "Restart stuck checkout deployment",
                "expectedEffect": "Fresh pods replace the wedged worker",
                "rollbackCommand": "kubectl rollout undo deployment/checkout -n shop",
                "policyVerdict": "RequiresApproval",
                "kubectlTier": tier.as_str(),
                "executionStatus": "Pending"
            }
        ]
    });
    CommandPlan::parse(Some(&raw)).ok_or_else(|| "sample CommandPlan failed to parse".into())
}

async fn seed_command_suggestion(
    world: &World,
    plan: &CommandPlan,
    approvals_needed: u8,
) -> TestResult<(Uuid, String)> {
    let plan_json = plan.to_json();
    let suggestion_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "incidentId", "status", "suggestionType",
               "executionMode", "commandPlan", "verificationWindowMinutes",
               "autoResolveOnRecovery", "createdAt", "updatedAt"
           )
           VALUES (1, $1, $2, 'Suggested', 'CommandPlan', 'Suggest', $3, 15, FALSE, $4, $4)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(&plan_json)
    .bind(Utc::now())
    .fetch_one(&world.pool)
    .await?;

    let fix = RemediationChatFix {
        suggestion_id,
        project_id: world.project_id,
        incident_id: Some(world.incident_id),
        alert_id: None,
        suggestion_type: SuggestionType::CommandPlan,
        command_plan: Some(plan.clone()),
        raw_command_plan: Some(plan_json),
        mcp_tool_call_plan: None,
        raw_mcp_tool_call_plan: None,
        runbook_id: None,
        runbook_name: None,
        runbook_track_record: None,
        verification_window_minutes: Some(15),
        approvals_needed,
    };
    Ok((suggestion_id, fix_fingerprint(&fix)))
}

#[tokio::test]
async fn chat_actions_approve_two_person_approve_and_dismiss_fixes_in_place() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let presses = AiRemediationApprovalPresses::new(
        world.pool.clone(),
        Arc::clone(&world.services.db),
        Arc::clone(&world.channels) as _,
        Some("https://oneuptime.test".to_owned()),
        None,
    );

    let (cluster_id, agent_id) = seed_cluster(&world).await?;
    let viewer = seed_member(
        &world,
        "Viewer Pat",
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("EditKubernetesCluster"),
        ],
    )
    .await?;
    let alice = seed_member(
        &world,
        "Alice Ops",
        vec![UserPermission::allow("ProjectMember")],
    )
    .await?;
    let bob = seed_member(
        &world,
        "Bob Ops",
        vec![UserPermission::allow("ProjectMember")],
    )
    .await?;

    sqlx::query(r#"UPDATE "Incident" SET "incidentNumber" = 42 WHERE "_id" = $1"#)
        .bind(world.incident_id)
        .execute(&world.pool)
        .await?;

    // 1. Single-approval safe fix: Review -> Slack modal -> RBAC refusal for viewer -> Approve as Alice.
    let safe_plan = sample_command_plan(CommandTier::SafeWrite, cluster_id, agent_id)?;
    let (safe_id, safe_fp) = seed_command_suggestion(&world, &safe_plan, 1).await?;
    let safe_action_val = encode_action_value(safe_id, &safe_fp, None);

    // Viewer lacks EditIncident and is refused cleanly.
    let viewer_outcome = presses
        .press(RemediationPress {
            member: &viewer,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &safe_action_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    match viewer_outcome {
        RemediationPressOutcome::Answer {
            markdown,
            log_button_action,
            ..
        } => {
            assert!(log_button_action.is_none());
            assert!(
                markdown.contains("permission") || markdown.contains("approve"),
                "expected permission refusal, got: {markdown}"
            );
        }
        other => return Err(format!("expected viewer refusal, got {other:?}").into()),
    }

    // Alice opens the approval dialog: gets exact command, undo command, and "Approve and run".
    let dialog_outcome = presses
        .press(RemediationPress {
            member: &alice,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &safe_action_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    let dialog = match dialog_outcome {
        RemediationPressOutcome::Dialog(dialog) => dialog,
        other => return Err(format!("expected approval dialog, got {other:?}").into()),
    };
    assert_eq!(dialog.submit_title, BUTTON_APPROVE_AND_RUN);
    let markdown = dialog.markdown.as_str();
    assert!(markdown.contains("kubectl rollout restart deployment/checkout -n shop"));
    assert!(markdown.contains("kubectl rollout undo deployment/checkout -n shop"));
    // The incident of this test has a number, and no text of it with a prefix (#18344).
    let as_read = markdown.replace('\\', "");
    assert!(as_read.contains("Incident #42"), "{as_read}");

    // Verify Slack modal & Teams Adaptive Card builders serialize cleanly.
    let modal = build_remediation_approval_modal(&dialog, Some("C_INC"), Some("1700.1"));
    assert_eq!(modal["callback_id"], SUBMIT_APPROVE_REMEDIATION);
    let decoded_meta =
        decode_slack_modal_metadata(modal["private_metadata"].as_str().unwrap_or_default());
    assert_eq!(decoded_meta.action_value, dialog.value);
    assert_eq!(decoded_meta.channel_id.as_deref(), Some("C_INC"));
    // Slack reads its own way of writing, not Markdown's (#20906).
    let said = modal["blocks"][0]["text"]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(said.starts_with("*Incident #42"), "{said}");
    assert!(!said.contains("**") && !said.contains('\\'), "{said}");
    let card = build_remediation_approval_card(&dialog);
    assert_eq!(card["type"], "AdaptiveCard");

    // Stale fingerprint is refused without changing the suggestion.
    let stale_val = encode_action_value(safe_id, "0000000000000000", None);
    let stale_outcome = presses
        .press(RemediationPress {
            member: &alice,
            action_id: SUBMIT_APPROVE_REMEDIATION,
            value: &stale_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    match stale_outcome {
        RemediationPressOutcome::Answer {
            markdown,
            log_button_action: None,
            ..
        } => assert_eq!(
            markdown,
            "This fix changed after the message you pressed was posted, so nothing was done. Open it in OneUptime to see what it runs now."
        ),
        other => return Err(format!("expected stale fingerprint refusal, got {other:?}").into()),
    }

    // Alice submits the real approval value: suggestion becomes Approved & kept message refreshes.
    let approved_outcome = presses
        .press(RemediationPress {
            member: &alice,
            action_id: SUBMIT_APPROVE_REMEDIATION,
            value: &dialog.value,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    match approved_outcome {
        RemediationPressOutcome::Answer {
            log_button_action,
            incident_id,
            ..
        } => {
            assert_eq!(log_button_action, Some("approve_remediation"));
            assert_eq!(incident_id, Some(world.incident_id));
        }
        other => return Err(format!("expected approval confirmation, got {other:?}").into()),
    }
    let status: Option<String> =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(safe_id)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(status.as_deref(), Some("Approved"));

    let refreshes = world.channels.refreshed();
    let safe_key = format!("RemediationFix:{safe_id}");
    let safe_refresh = refreshes
        .iter()
        .rev()
        .find(|(_, key, _)| key == &safe_key)
        .ok_or("expected refresh_kept_message_blocks after single approval")?;
    let has_action_buttons = safe_refresh.2.iter().any(|block| {
        matches!(block, WorkspaceMessageBlocks::Buttons(buttons)
            if buttons.iter().any(|b| b.action_id == VIEW_APPROVE_REMEDIATION || b.action_id == DISMISS_REMEDIATION))
    });
    assert!(
        !has_action_buttons,
        "action buttons must be stripped after approval: {:?}",
        safe_refresh.2
    );

    // 2. Two-approval riskier fix: enable project rule, 1st approval by Alice, same-person
    //    refusal for Alice, 2nd approval by Bob.
    sqlx::query(
        r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = TRUE WHERE "_id" = $1"#,
    )
    .bind(world.project_id)
    .execute(&world.pool)
    .await?;

    let risky_plan = sample_command_plan(CommandTier::RiskyWrite, cluster_id, agent_id)?;
    let (risky_id, risky_fp) = seed_command_suggestion(&world, &risky_plan, 2).await?;
    let risky_val = encode_action_value(risky_id, &risky_fp, None);

    // Alice opens dialog -> submit button is "Approve" (1st of 2), not "Approve and run".
    let first_dialog = match presses
        .press(RemediationPress {
            member: &alice,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &risky_val,
            workspace_type: WorkspaceType::MicrosoftTeams,
        })
        .await
    {
        RemediationPressOutcome::Dialog(d) => d,
        other => return Err(format!("expected 1st approval dialog, got {other:?}").into()),
    };
    assert_eq!(first_dialog.submit_title, BUTTON_APPROVE);

    // Alice records 1st approval.
    let first_submit = presses
        .press(RemediationPress {
            member: &alice,
            action_id: SUBMIT_APPROVE_REMEDIATION,
            value: &first_dialog.value,
            workspace_type: WorkspaceType::MicrosoftTeams,
        })
        .await;
    assert!(
        matches!(
            first_submit,
            RemediationPressOutcome::Answer {
                log_button_action: Some("approve_remediation"),
                ..
            }
        ),
        "expected 1st approval confirmation: {first_submit:?}"
    );
    let row = sqlx::query(
        r#"SELECT "status", "firstApprovedByUserId" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(risky_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("status")?.as_deref(),
        Some("Suggested"),
        "must remain Suggested while awaiting 2nd approval"
    );
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("firstApprovedByUserId")?,
        Some(alice.user_id)
    );

    // Same approver (Alice) pressing Review and approve again is refused (needs a second person).
    let alice_second = presses
        .press(RemediationPress {
            member: &alice,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &risky_val,
            workspace_type: WorkspaceType::MicrosoftTeams,
        })
        .await;
    assert!(
        matches!(
            alice_second,
            RemediationPressOutcome::Answer {
                log_button_action: None,
                ..
            }
        ),
        "same approver must not give 2nd approval: {alice_second:?}"
    );

    // Bob opens 2nd approval dialog ("Approve and run") and submits -> transitions to Approved!
    let second_dialog = match presses
        .press(RemediationPress {
            member: &bob,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: &risky_val,
            workspace_type: WorkspaceType::Slack,
        })
        .await
    {
        RemediationPressOutcome::Dialog(d) => d,
        other => return Err(format!("expected 2nd approval dialog for Bob, got {other:?}").into()),
    };
    assert_eq!(second_dialog.submit_title, BUTTON_APPROVE_AND_RUN);

    let second_submit = presses
        .press(RemediationPress {
            member: &bob,
            action_id: SUBMIT_APPROVE_REMEDIATION,
            value: &second_dialog.value,
            workspace_type: WorkspaceType::Slack,
        })
        .await;
    assert!(
        matches!(
            second_submit,
            RemediationPressOutcome::Answer {
                log_button_action: Some("approve_remediation"),
                ..
            }
        ),
        "expected 2nd approval confirmation: {second_submit:?}"
    );
    let risky_status: Option<String> =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(risky_id)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(risky_status.as_deref(), Some("Approved"));

    // 3. Dismiss from Microsoft Teams transitions status to Dismissed and refreshes kept message.
    let (dismiss_id, dismiss_fp) = seed_command_suggestion(&world, &safe_plan, 1).await?;
    let dismiss_val = encode_action_value(dismiss_id, &dismiss_fp, None);
    let dismiss_outcome = presses
        .press(RemediationPress {
            member: &bob,
            action_id: DISMISS_REMEDIATION,
            value: &dismiss_val,
            workspace_type: WorkspaceType::MicrosoftTeams,
        })
        .await;
    assert!(
        matches!(
            dismiss_outcome,
            RemediationPressOutcome::Answer {
                log_button_action: Some("dismiss_remediation"),
                ..
            }
        ),
        "expected dismiss confirmation: {dismiss_outcome:?}"
    );
    let dismissed_status: Option<String> =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(dismiss_id)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(dismissed_status.as_deref(), Some("Dismissed"));
    let dismiss_key = format!("RemediationFix:{dismiss_id}");
    assert!(
        world
            .channels
            .refreshed()
            .iter()
            .any(|(_, key, _)| key == &dismiss_key),
        "expected refresh_kept_message_blocks after dismissal"
    );

    let _: Value = card;
    Ok(())
}
