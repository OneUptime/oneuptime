use std::sync::Arc;

use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::CodeTaskApiState;
use crate::daily_usage::AiDailyUsageCounter;
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "ds-ai-fix-test-secret";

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
fn build_fix_task_spec_covers_telemetry_group_infra_and_code_request_paths() {
    let issue_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();

    // Telemetry owner (Service / secrets)
    let spec_tel = build_fix_task_spec(
        &DataSecurityIssueSummary {
            issue_id,
            issue_title: "API key in logs",
            check_id: SECRETS_IN_TELEMETRY,
            severity: "Critical",
            evidence: "Found bearer token",
            data_store_id: Some(store_id),
            is_group_infra_fix: false,
        },
        &StoreTelemetryContext {
            store_name: "Billing Logs".to_string(),
            store_kind: "Logs".to_string(),
            telemetry_owner: Some(("Service", owner_id, "billing".to_string())),
        },
    );
    assert_eq!(
        spec_tel.task_type,
        CodeFixTaskType::FixSensitiveDataInTelemetry
    );
    assert_eq!(
        spec_tel.task_context["telemetryLeakFix"]["hasSecrets"],
        true
    );
    assert!(spec_tel.request_message.contains("Billing Logs (Logs)"));

    // Group infrastructure fix
    let spec_infra = build_fix_task_spec(
        &DataSecurityIssueSummary {
            issue_id,
            issue_title: "Bucket public",
            check_id: "public-access",
            severity: "High",
            evidence: "ACL public-read",
            data_store_id: Some(store_id),
            is_group_infra_fix: true,
        },
        &StoreTelemetryContext {
            store_name: "Uploads S3".to_string(),
            store_kind: "AWS S3 Bucket".to_string(),
            telemetry_owner: None,
        },
    );
    assert_eq!(spec_infra.task_type, CodeFixTaskType::FixInfrastructureCode);
    assert!(spec_infra.task_context.contains_key("infrastructureFix"));

    // Default CodeRequest
    let spec_req = build_fix_task_spec(
        &DataSecurityIssueSummary {
            issue_id,
            issue_title: "Unencrypted store",
            check_id: "encryption",
            severity: "Medium",
            evidence: "",
            data_store_id: None,
            is_group_infra_fix: false,
        },
        &StoreTelemetryContext {
            store_name: String::new(),
            store_kind: String::new(),
            telemetry_owner: None,
        },
    );
    assert_eq!(spec_req.task_type, CodeFixTaskType::CodeRequest);
    assert!(spec_req.task_context.contains_key("request"));
}

#[tokio::test]
async fn tool_fix_data_security_issue_with_ai_delegates_to_code_tasks_and_handles_rum_and_dedupe(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let code_tasks = Arc::new(CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("jwt-ds-fix")),
        Arc::clone(&service),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    ));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let llm_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let rum_app_id = Uuid::new_v4();
    let rum_store_id = Uuid::new_v4();
    let pg_store_id = Uuid::new_v4();
    let rum_issue_id = Uuid::new_v4();
    let rum_issue_2_id = Uuid::new_v4();
    let infra_issue_id = Uuid::new_v4();
    let code_req_issue_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "enableAi", "gitHubAppInstallationId")
           VALUES ($1, 1, 'DsFixProj', $2, 'enterprise', TRUE, 'inst-1')"#,
    )
    .bind(project_id)
    .bind(format!("dsf-{}", project_id.simple()))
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
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug",
               "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', $3, 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(llm_id)
    .bind(project_id)
    .bind(format!("llm-{}", llm_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'web', $3, 'GitHub', 'acme', 'web', 'main', 'inst-1')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{}", repo_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier")
           VALUES ($1, 1, $2, 'Checkout Web', $3, $3)"#,
    )
    .bind(rum_app_id)
    .bind(project_id)
    .bind(format!("rum-{}", rum_app_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "kind", "storeKey")
           VALUES ($1, 1, $2, 'Session Replays', 'Session Replays', $3),
                  ($4, 1, $2, 'Orders DB', 'PostgreSQL', 'pg:orders')"#,
    )
    .bind(rum_store_id)
    .bind(project_id)
    .bind(format!("rum:{rum_app_id}:replays"))
    .bind(pg_store_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'ik-rum-1', 'sensitive-data-in-telemetry', 'SSN in replay 1', 'High', 'Open'),
                  ($4, 1, $2, $3, 'ik-rum-2', 'sensitive-data-in-telemetry', 'SSN in replay 2', 'High', 'Open'),
                  ($5, 1, $2, $6, 'ik-infra', 'public-access', 'Public DB', 'High', 'Open'),
                  ($7, 1, $2, $6, 'ik-req', 'encryption', 'Encrypt DB', 'Medium', 'Open')"#,
    )
    .bind(rum_issue_id)
    .bind(project_id)
    .bind(rum_store_id)
    .bind(rum_issue_2_id)
    .bind(infra_issue_id)
    .bind(pg_store_id)
    .bind(code_req_issue_id)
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
    .with_record_writer(Arc::clone(&service), props)
    .with_code_tasks(Arc::clone(&code_tasks));

    // 1. No online runner yet -> CodeTaskGate blocker refuses cleanly
    let blocked = exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": rum_issue_id.to_string(),
            "codeRepositoryId": repo_id.to_string()
        }))
        .await;
    assert!(blocked.is_err());

    // Bring runner online -> all 3 CodeTaskApiState delegation paths succeed!
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ($1, 1, $2, 'Runner', $3, $4, FALSE, TRUE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("r-{}", runner_id.simple()))
    .bind(ou_crypto::encrypt("key", SECRET))
    .execute(&pool)
    .await?;

    // 2. Session Replays telemetry leak -> resolves RumApplication owner & delegates to enqueue_telemetry_leak_fix
    let rum_out = exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": rum_issue_id.to_string(),
            "codeRepositoryId": repo_id.to_string()
        }))
        .await?;
    assert!(rum_out.text.contains("FixSensitiveDataInTelemetry"));

    // 3. Second issue on SAME RumApplication dedupes via telemetry owner check -> AlreadyQueued!
    let dedup_out = exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": rum_issue_2_id.to_string(),
            "codeRepositoryId": repo_id.to_string()
        }))
        .await?;
    assert!(dedup_out.text.contains("AlreadyQueued"));

    // 4. groupFix = true -> delegates to enqueue_infrastructure_fix
    let infra_out = exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": infra_issue_id.to_string(),
            "codeRepositoryId": repo_id.to_string(),
            "groupFix": true
        }))
        .await?;
    assert!(infra_out.text.contains("FixInfrastructureCode"));

    // 5. Default CodeRequest -> delegates to start_data_security_issue_fix
    let req_out = exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": code_req_issue_id.to_string(),
            "codeRepositoryId": repo_id.to_string()
        }))
        .await?;
    assert!(req_out.text.contains("CodeRequest"));

    // 6. Service-kind telemetry store (Logs -> resolves Service name) + fallback enqueue path
    //    WITHOUT code_tasks (both enableAi = FALSE refusal and enableAi = TRUE direct AIRun create)
    let svc_id = Uuid::new_v4();
    let log_store_id = Uuid::new_v4();
    let log_issue_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Billing API', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("svc-{}", svc_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "kind", "serviceId", "storeKey")
           VALUES ($1, 1, $2, 'Billing Logs', 'Logs', $3, 'logs:billing')"#,
    )
    .bind(log_store_id)
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'ik-svc-log', 'secrets-in-telemetry', 'Token in billing logs', 'Critical', 'Open')"#,
    )
    .bind(log_issue_id)
    .bind(project_id)
    .bind(log_store_id)
    .execute(&pool)
    .await?;

    // 6. Without code_tasks wired, executor fails closed instead of inserting a bare AIRun!
    let unwired_exec = PgClickHouseToolExecutor::new(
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
    .with_record_writer(Arc::clone(&service), owner_props(project_id, user_id));

    // Missing/bad dataSecurityIssueId validation
    assert!(unwired_exec
        .tool_fix_data_security_issue_with_ai(&json!({}))
        .await
        .is_err());
    assert!(unwired_exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": Uuid::new_v4().to_string()
        }))
        .await
        .is_err());
    let unwired_err = unwired_exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": log_issue_id.to_string(),
            "codeRepositoryId": repo_id.to_string()
        }))
        .await;
    assert!(unwired_err
        .err()
        .is_some_and(|e| e.contains("not configured")));

    // 7. With code_tasks wired: enableAi = FALSE refuses via CodeTaskGate, enableAi = TRUE
    //    resolves Service telemetry owner & dedupes repeat call!
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let disabled_err = exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": log_issue_id.to_string(),
            "codeRepositoryId": repo_id.to_string()
        }))
        .await;
    assert!(disabled_err.is_err());

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let svc_out = exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": log_issue_id.to_string(),
            "codeRepositoryId": repo_id.to_string()
        }))
        .await?;
    assert!(svc_out.text.contains("FixSensitiveDataInTelemetry"));
    assert!(svc_out.text.contains("Queued"));

    // Repeat call on same issue hits direct triggeredByDataSecurityIssueId dedupe
    let dup_direct = exec
        .tool_fix_data_security_issue_with_ai(&json!({
            "dataSecurityIssueId": log_issue_id.to_string(),
            "codeRepositoryId": repo_id.to_string()
        }))
        .await?;
    assert!(dup_direct.text.contains("AlreadyQueued"));

    Ok(())
}
