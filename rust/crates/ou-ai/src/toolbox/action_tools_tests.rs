use std::sync::Arc;

use ou_db_pg::{
    InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn pure_helpers_cover_same_state_refusal_pick_initial_state_and_opt_arg_uuid() {
    assert!(is_same_state_refusal(
        "Incident state cannot be same as previous state."
    ));
    assert!(is_same_state_refusal(
        "Alert state cannot be same as previous state."
    ));
    assert!(!is_same_state_refusal("other error"));

    // pick_initial_state missing errors
    let empty: Vec<PgRow> = Vec::new();
    assert!(pick_initial_state(&empty, Some("acknowledged"), "incident")
        .err()
        .is_some_and(|e| e.contains("acknowledged")));
    assert!(pick_initial_state(&empty, Some("resolved"), "alert")
        .err()
        .is_some_and(|e| e.contains("resolved")));
    assert!(pick_initial_state(&empty, None, "incident")
        .err()
        .is_some_and(|e| e.contains("no incident state")));

    let mut row = Map::new();
    let sid = Uuid::new_v4();
    row.insert("_id".to_string(), json!(sid.to_string()));
    row.insert("isCreatedState".to_string(), json!(true));
    assert_eq!(pick_initial_state(&[row], None, "incident"), Ok(sid));

    assert_eq!(opt_arg_uuid(&json!({}), "x"), Ok(None));
    assert!(opt_arg_uuid(&json!({"x": "not-a-uuid"}), "x").is_err());
    assert_eq!(
        opt_arg_uuid(&json!({"x": sid.to_string()}), "x"),
        Ok(Some(sid))
    );
}

#[tokio::test]
async fn action_tools_cover_validation_not_found_and_empty_project_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'ActToolsProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("at-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Owner', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("o-{}@example.com", user_id.simple()))
    .bind(format!("o-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let props = owner_props(project_id, user_id);
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(Arc::clone(&service), props);

    let ghost = Uuid::new_v4().to_string();

    // list_command_targets on empty project
    let targets = exec.tool_list_command_targets().await?;
    assert!(targets.success);

    // run_kubectl / run_infrastructure_command / cloud_live_read missing args
    assert!(exec.tool_run_kubectl(&json!({})).await.is_err());
    assert!(exec
        .tool_run_infrastructure_command(&json!({}))
        .await
        .is_err());
    assert!(exec
        .tool_cloud_live_read(
            ou_resource_policy::AiResourceType::AwsAccount,
            Uuid::new_v4(),
            "aws ec2 describe-instances",
        )
        .await
        .is_err());

    // create_incident / create_alert with no states/severities configured
    assert!(exec.tool_create_incident(&json!({})).await.is_err());
    assert!(exec
        .tool_create_incident(&json!({"title": "Outage"}))
        .await
        .is_err());
    assert!(exec.tool_create_alert(&json!({})).await.is_err());
    assert!(exec
        .tool_create_alert(&json!({"title": "CPU high"}))
        .await
        .is_err());

    // transition_incident / transition_alert not-found & missing args
    assert!(exec
        .tool_transition_incident(&json!({}), true)
        .await
        .is_err());
    assert!(exec
        .tool_transition_incident(&json!({"incidentId": ghost}), true)
        .await
        .is_err());
    assert!(exec.tool_transition_alert(&json!({}), true).await.is_err());
    assert!(exec
        .tool_transition_alert(&json!({"alertId": ghost}), true)
        .await
        .is_err());

    // notes & severity & start_investigation & runbook & page & security case note
    assert!(exec
        .tool_create_incident_note(&json!({}), false)
        .await
        .is_err());
    assert!(exec
        .tool_create_incident_note(&json!({"incidentId": ghost, "note": "hi"}), true)
        .await
        .is_err());
    assert!(exec.tool_create_alert_note(&json!({})).await.is_err());
    assert!(exec
        .tool_create_alert_note(&json!({"alertId": ghost, "note": "hi"}))
        .await
        .is_err());
    assert!(exec
        .tool_change_incident_severity(&json!({}))
        .await
        .is_err());
    assert!(exec
        .tool_change_incident_severity(&json!({"incidentId": ghost, "severity": "Sev1"}))
        .await
        .is_err());
    assert!(exec.tool_start_investigation(&json!({})).await.is_err());
    assert!(exec
        .tool_start_investigation(&json!({"incidentId": ghost}))
        .await
        .is_err());
    assert!(exec
        .tool_start_investigation(&json!({"alertId": ghost}))
        .await
        .is_err());
    assert!(exec.tool_run_runbook(&json!({})).await.is_err());
    assert!(exec
        .tool_run_runbook(&json!({"runbookId": ghost}))
        .await
        .is_err());
    assert!(exec.tool_page_on_call_policy(&json!({})).await.is_err());
    assert!(exec
        .tool_page_on_call_policy(&json!({"onCallDutyPolicyId": ghost}))
        .await
        .is_err());
    assert!(exec.tool_add_security_case_note(&json!({})).await.is_err());
    assert!(exec
        .tool_add_security_case_note(&json!({"securityCaseId": ghost, "note": "hi"}))
        .await
        .is_err());

    Ok(())
}
