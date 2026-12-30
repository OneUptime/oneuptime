use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::pg::PgAiStore;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "exception-fix-test-secret";

#[derive(Debug)]
struct StubExcLlm {
    enabled: bool,
}

#[async_trait]
impl ProjectLlm for StubExcLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.enabled {
            Ok(())
        } else {
            Err(DbError::BadData("AI is off".to_string()))
        }
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("unused".to_string()))
    }
}

fn props_with_perms(project_id: Uuid, user_id: Uuid, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms
                .iter()
                .map(|p| UserPermission {
                    permission: (*p).to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                })
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn pure_exception_fix_helpers_cover_task_types_messages_and_status_text() {
    assert_eq!(
        read_task_type(None).ok(),
        Some(CodeFixTaskType::FixException)
    );
    assert_eq!(
        read_task_type(Some(&Value::Null)).ok(),
        Some(CodeFixTaskType::FixException)
    );
    assert_eq!(
        read_task_type(Some(&json!("WriteRegressionTest"))).ok(),
        Some(CodeFixTaskType::WriteRegressionTest)
    );
    assert!(read_task_type(Some(&json!("NotARecipe"))).is_err());
    assert!(read_task_type(Some(&json!("FixInfrastructureCode"))).is_err());

    assert!(on_its_way_message(CodeFixTaskType::WriteRegressionTest).contains("regression test"));
    assert!(on_its_way_message(CodeFixTaskType::ImproveExceptionHandling).contains("improving"));
    assert!(on_its_way_message(CodeFixTaskType::FixException).contains("already fixing"));

    for st in [
        "Queued",
        "Running",
        "WaitingForApproval",
        "Completed",
        "NoFixFound",
        "Error",
        "Cancelled",
        "Stale",
    ] {
        assert!(status_text(st).is_some(), "expected status_text for {st}");
    }
    assert!(status_text("UnknownStatus").is_none());

    let ex = ExceptionToFix {
        stack_trace: Some("at app.ts:10".to_string()),
        service_id: Some(Uuid::new_v4()),
        first_seen_in_release: Some("v1".to_string()),
        last_seen_in_release: Some("v2".to_string()),
        ..ExceptionToFix::default()
    };
    let trace = ex.trace();
    assert_eq!(trace.stack_trace, Some("at app.ts:10"));
    assert_eq!(trace.last_seen_in_release, Some("v2"));
}

#[tokio::test]
async fn exception_fixes_start_guards_dedup_and_latest_tasks_work_with_live_pg() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&db)));
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let readiness = Arc::new(CodeFixReadiness::new(
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        billing,
        false,
    ));
    let fixes = ExceptionFixes::new(
        Arc::clone(&db),
        pool.clone(),
        Arc::new(StubExcLlm { enabled: true }),
        Arc::clone(&readiness),
    );
    assert!(format!("{fixes:?}").contains("ExceptionFixes"));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let llm_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let exc1_id = Uuid::new_v4();
    let exc2_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "enableAi", "gitHubAppInstallationId")
           VALUES ($1, 1, 'ExcFixProj', $2, 'enterprise', TRUE, 'inst-1')"#,
    )
    .bind(project_id)
    .bind(format!("efp-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Dev', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("dev-{}@example.com", user_id.simple()))
    .bind(format!("dev-{}", user_id.simple()))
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
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ($1, 1, $2, 'Runner', $3, $4, FALSE, TRUE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{}", runner_id.simple()))
    .bind(ou_crypto::encrypt("runner-key", SECRET))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'api', $3, 'GitHub', 'acme', 'api', 'main', 'inst-1')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{}", repo_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'api', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("svc-{}", svc_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "fingerprint", "aiFixDeclinedAt")
           VALUES ($1, 1, $2, $3, 'TypeError', 'Cannot read user 550e8400-e29b-41d4-a716-446655440000', 'fp-1', NOW()),
                  ($4, 1, $2, $3, 'TypeError', 'Cannot read user 660e8400-e29b-41d4-a716-446655440000', 'fp-2', NULL)"#,
    )
    .bind(exc1_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(exc2_id)
    .execute(&pool)
    .await?;

    let owner = props_with_perms(project_id, user_id, &["ProjectOwner"]);
    let reader_only = props_with_perms(project_id, user_id, &["ReadTelemetryException"]);

    let mut exc1 = ExceptionToFix {
        id: exc1_id,
        project_id,
        message: "Cannot read user 550e8400-e29b-41d4-a716-446655440000".to_string(),
        exception_type: "TypeError".to_string(),
        stack_trace: None,
        service_id: Some(svc_id),
        first_seen_in_release: None,
        last_seen_in_release: None,
        is_resolved: true,
        is_archived: false,
        is_fix_declined: true,
    };

    // 1. Empty latest_tasks before any task exists
    let empty = fixes.latest_tasks(&owner, project_id, exc1_id).await?;
    assert_eq!(empty["hasActiveTask"], false);
    assert!(empty["aiAgentTask"].is_null());

    // 2. AI disabled refusal
    let disabled_fixes = ExceptionFixes::new(
        Arc::clone(&db),
        pool.clone(),
        Arc::new(StubExcLlm { enabled: false }),
        Arc::clone(&readiness),
    );
    assert!(disabled_fixes
        .start(&owner, &exc1, CodeFixTaskType::FixException)
        .await
        .is_err());

    // 3. Resolved / archived refusals
    assert!(fixes
        .start(&owner, &exc1, CodeFixTaskType::FixException)
        .await
        .is_err());
    exc1.is_resolved = false;
    exc1.is_archived = true;
    assert!(fixes
        .start(&owner, &exc1, CodeFixTaskType::FixException)
        .await
        .is_err());
    exc1.is_archived = false;

    // 4. Unauthorized caller cannot ask in repository
    assert!(matches!(
        fixes
            .start_asked(
                &reader_only,
                &exc1,
                CodeFixTaskType::FixException,
                ExceptionFixAsked {
                    repository_id: Some(repo_id),
                    ..ExceptionFixAsked::default()
                },
            )
            .await,
        Err(DbError::NotAuthorized(_))
    ));

    // 5. Missing repository prerequisite refusal
    assert!(fixes
        .start_asked(
            &owner,
            &exc1,
            CodeFixTaskType::FixException,
            ExceptionFixAsked {
                repository_id: Some(Uuid::new_v4()),
                ..ExceptionFixAsked::default()
            },
        )
        .await
        .is_err());

    // 6. Successful start queues AIRun, which names the AI rules that asked for it, and clears
    // aiFixDeclinedAt
    let rule_id = Uuid::new_v4();
    let run_id = fixes
        .start_asked(
            &owner,
            &exc1,
            CodeFixTaskType::FixException,
            ExceptionFixAsked {
                repository_id: Some(repo_id),
                llm_provider_id: Some(llm_id),
                ai_insight_id: None,
                ai_rule_ids: &[rule_id],
            },
        )
        .await?;
    let context: Option<Value> =
        sqlx::query_scalar(r#"SELECT "taskContext" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(context, Some(json!({ "aiRuleIds": [rule_id] })));
    let declined_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query(r#"SELECT "aiFixDeclinedAt" FROM "TelemetryException" WHERE "_id" = $1"#)
            .bind(exc1_id)
            .fetch_one(&pool)
            .await?
            .try_get("aiFixDeclinedAt")?;
    assert!(declined_at.is_none());

    // 7. Second start for same exception refused as already on its way
    assert!(fixes
        .start(&owner, &exc1, CodeFixTaskType::FixException)
        .await
        .is_err());

    // 8. Similar exception (same type + normalized message) refused
    let exc2 = ExceptionToFix {
        id: exc2_id,
        message: "Cannot read user 660e8400-e29b-41d4-a716-446655440000".to_string(),
        is_fix_declined: false,
        ..exc1.clone()
    };
    assert!(fixes
        .start(&owner, &exc2, CodeFixTaskType::FixException)
        .await
        .is_err());

    // 9. latest_tasks reflects active task & newest turn override
    let active = fixes.latest_tasks(&owner, project_id, exc1_id).await?;
    assert_eq!(active["hasActiveTask"], true);
    assert_eq!(active["aiAgentTask"]["_id"], run_id.to_string());
    assert_eq!(active["aiAgentTask"]["status"], "Queued");

    // Add a completed reply turn + an open PR -> same exception refused with open PR message
    let reply_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeTaskId", "codeRepositoryId", "codeFixTaskType")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4, 'FixException')"#,
    )
    .bind(reply_id)
    .bind(project_id)
    .bind(run_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = $1"#)
        .bind(run_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "aiRunId", "title", "pullRequestNumber", "pullRequestState")
           VALUES ($1, 1, $2, $3, $4, 'Fix TypeError', 10, 'open')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(repo_id)
    .bind(reply_id)
    .execute(&pool)
    .await?;

    let err = fixes
        .start(&owner, &exc1, CodeFixTaskType::FixException)
        .await
        .err()
        .ok_or("expected open PR refusal")?;
    assert!(err
        .to_string()
        .contains("already has an open AI pull request"));

    let completed = fixes.latest_tasks(&owner, project_id, exc1_id).await?;
    assert_eq!(completed["hasActiveTask"], false);
    assert_eq!(completed["aiAgentTask"]["status"], "Completed");

    Ok(())
}
