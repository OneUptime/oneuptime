use std::sync::Arc;

use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::json;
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

#[tokio::test]
async fn data_security_writes_cover_validation_not_found_and_permission_refusals() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'DsWritesProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("dsw-{}", project_id.simple()))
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
    .with_record_writer(Arc::clone(&service), props.clone());

    let ghost = Uuid::new_v4().to_string();

    // 1. tool_add_affected_resources (Incident & Alert): missing id, empty list, missing parent
    assert!(exec
        .tool_add_affected_resources(&json!({}), true)
        .await
        .is_err());
    assert!(exec
        .tool_add_affected_resources(&json!({}), false)
        .await
        .is_err());
    assert!(exec
        .tool_add_affected_resources(&json!({"incidentId": ghost, "affectedResources": []}), true)
        .await
        .is_err());
    assert!(exec
        .tool_add_affected_resources(
            &json!({
                "incidentId": ghost,
                "affectedResources": [{"resourceType": "Service", "resourceId": ghost}]
            }),
            true,
        )
        .await
        .is_err());
    assert!(exec
        .tool_add_affected_resources(
            &json!({
                "alertId": ghost,
                "affectedResources": [{"resourceType": "Service", "resourceId": ghost}]
            }),
            false,
        )
        .await
        .is_err());

    // 2. tool_run_security_playbook: missing args & non-existent records
    assert!(exec.tool_run_security_playbook(&json!({})).await.is_err());
    assert!(exec
        .tool_run_security_playbook(&json!({"securityCaseId": ghost, "playbookId": ghost}))
        .await
        .is_err());

    // 3. tool_scrub_data_security_finding: missing id, missing ClickHouse, missing finding
    assert!(exec
        .tool_scrub_data_security_finding(&json!({}))
        .await
        .is_err());
    assert!(exec
        .tool_scrub_data_security_finding(&json!({"findingId": ghost}))
        .await
        .is_err());

    // 4. tool_judge_data_security_finding: missing id, invalid verdict, missing finding
    assert!(exec
        .tool_judge_data_security_finding(&json!({}))
        .await
        .is_err());
    assert!(exec
        .tool_judge_data_security_finding(&json!({"findingId": ghost, "verdict": "Bogus"}))
        .await
        .is_err());
    assert!(exec
        .tool_judge_data_security_finding(&json!({
            "findingId": ghost,
            "verdict": "FalsePositive",
            "reason": "test fixture"
        }))
        .await
        .is_err());

    // 5. tool_change_data_security_issue: missing id, invalid status, missing issue
    assert!(exec
        .tool_change_data_security_issue(&json!({}))
        .await
        .is_err());
    assert!(exec
        .tool_change_data_security_issue(
            &json!({"dataSecurityIssueId": ghost, "status": "Invalid"})
        )
        .await
        .is_err());
    assert!(exec
        .tool_change_data_security_issue(&json!({
            "dataSecurityIssueId": ghost,
            "status": "Dismissed",
            "reason": "duplicate"
        }))
        .await
        .is_err());

    // 6. tool_set_data_store_owners: missing storeId, missing owners, missing store
    assert!(exec.tool_set_data_store_owners(&json!({})).await.is_err());
    assert!(exec
        .tool_set_data_store_owners(&json!({"dataStoreId": ghost}))
        .await
        .is_err());
    assert!(exec
        .tool_set_data_store_owners(&json!({
            "dataStoreId": ghost,
            "ownerUserIds": [user_id.to_string()],
            "ownerTeamIds": []
        }))
        .await
        .is_err());

    // 7. tool_save_data_security_rule: missing name / invalid type / invalid regex / missing update id
    assert!(exec.tool_save_data_security_rule(&json!({})).await.is_err());
    assert!(exec
        .tool_save_data_security_rule(&json!({"name": "Rule", "ruleType": "Invalid"}))
        .await
        .is_err());
    assert!(exec
        .tool_save_data_security_rule(&json!({
            "ruleId": ghost,
            "name": "Rule",
            "ruleType": "SensitiveDataPattern",
            "pattern": "[unclosed"
        }))
        .await
        .is_err());
    assert!(exec
        .tool_save_data_security_rule(&json!({
            "ruleId": ghost,
            "name": "Rule",
            "ruleType": "SensitiveDataPattern",
            "pattern": "secret_[0-9]+"
        }))
        .await
        .is_err());

    // 8. A store is changed in its cloud as the person who asked: by an action there is, of a
    //    store there is, for an issue of that store.
    assert!(exec.tool_respond_on_data_store(&json!({})).await.is_err());
    for unsupported in [
        "enable-encryption",
        "enable-access-logging",
        "restrict-network-access",
        "enable-audit-logging",
    ] {
        let err = exec
            .tool_respond_on_data_store(&json!({
                "dataStoreId": ghost,
                "action": unsupported
            }))
            .await
            .err()
            .ok_or("expected unsupported action error")?;
        assert!(
            err.contains("Unsupported Data Security response action"),
            "{unsupported}: {err}"
        );
    }
    assert!(exec
        .tool_respond_on_data_store(&json!({
            "dataStoreId": ghost,
            "action": "BlockPublicAccess"
        }))
        .await
        .is_err());

    let cloud_account_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let other_store_id = Uuid::new_v4();
    let (issue_id, other_issue_id) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId")
           VALUES ($1, 1, $2, 'Prod AWS', 'AWS', '123456789012')"#,
    )
    .bind(cloud_account_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "cloudAccountId")
           VALUES ($1, 1, $2, 'orders-bucket', 's3://orders-bucket', 'S3Bucket', $3),
                  ($4, 1, $2, 'logs-bucket', 's3://logs-bucket', 'S3Bucket', $3)"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(cloud_account_id)
    .bind(other_store_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", version, "projectId", "dataStoreId", "issueKey", "checkId", title, severity, status)
           VALUES ($1, 1, $3, $4, 'orders', 'public-bucket', 'S3 bucket is public', 'High', 'Open'),
                  ($2, 1, $3, $5, 'logs', 'public-bucket', 'S3 bucket is public', 'High', 'Open')"#,
    )
    .bind(issue_id)
    .bind(other_issue_id)
    .bind(project_id)
    .bind(store_id)
    .bind(other_store_id)
    .execute(&pool)
    .await?;

    #[derive(Debug, Default)]
    struct CapturingResponder {
        seen: parking_lot::Mutex<Vec<DataStoreResponseRequest>>,
    }
    #[async_trait::async_trait]
    impl DataStoreResponseBackend for CapturingResponder {
        async fn execute_response(
            &self,
            request: DataStoreResponseRequest,
        ) -> Result<DataStoreResponseResult, String> {
            self.seen.lock().push(request.clone());
            Ok(DataStoreResponseResult {
                action: request.action,
                summary: "Public access blocked.".to_string(),
                undo_instructions: None,
            })
        }
    }
    let responder = Arc::new(CapturingResponder::default());
    let exec_with_responder = PgClickHouseToolExecutor::new(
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
    .with_record_writer(Arc::clone(&service), props.clone())
    .with_data_store_responder(Arc::clone(&responder) as Arc<dyn DataStoreResponseBackend>);
    let refused = exec_with_responder
        .tool_respond_on_data_store(&json!({
            "dataStoreId": store_id,
            "action": "Block public access",
            "dataSecurityIssueId": other_issue_id
        }))
        .await
        .err()
        .ok_or("a response for another store's issue was run")?;
    assert!(refused.contains("not one of this store's"), "{refused}");
    // Every action the model is told of is taken as it is named.
    let schema = build_all_tool_metadata()
        .into_iter()
        .find(|tool| tool.name == "respond_on_data_store")
        .ok_or("the tool is not listed")?
        .input_schema;
    assert_eq!(
        schema["properties"]["action"]["enum"],
        json!(RESPONSE_ACTION_NAMES)
    );
    for action in RESPONSE_ACTION_NAMES {
        let outcome = exec_with_responder
            .tool_respond_on_data_store(&json!({
                "dataStoreId": store_id,
                "action": action,
                "dataSecurityIssueId": issue_id
            }))
            .await?;
        assert!(outcome.success, "{action}");
    }
    {
        let captured = responder.seen.lock();
        assert_eq!(captured.len(), RESPONSE_ACTION_NAMES.len());
        assert_eq!(captured[0].action, "block-public-access");
        let person = user_id.to_string();
        assert!(captured.iter().all(|request| {
            VALID_RESPONSE_ACTIONS.contains(&request.action.as_str())
                && request.user_id.as_deref() == Some(person.as_str())
                && request.data_security_issue_id == Some(issue_id)
        }));
    }

    assert!(exec
        .tool_decide_data_security_proposal(&json!({}))
        .await
        .is_err());
    assert!(exec
        .tool_decide_data_security_proposal(&json!({
            "proposalId": ghost,
            "decision": "invalid"
        }))
        .await
        .is_err());
    assert!(exec
        .tool_decide_data_security_proposal(&json!({
            "proposalId": ghost,
            "decision": "approve"
        }))
        .await
        .is_err());

    Ok(())
}
