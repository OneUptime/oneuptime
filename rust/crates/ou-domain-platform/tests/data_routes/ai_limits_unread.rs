//! What OneUptime AI opens in a repository without asking: one pull request where its open ones
//! cannot be counted (#18860), and none of a kind that people hold at Level 0 (#19537).

use crate::common::TestResult;
use crate::support::Platform;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_platform::data_security::ai::telemetry_fixes::propose_telemetry_fixes_for_project;
use ou_domain_platform::data_security::checks::SENSITIVE_DATA_IN_TELEMETRY;
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A repository OneUptime AI may open one pull request in, a runner and a model that can write
/// it, and a rule that lets it do so without asking.
async fn one_pull_request_at_a_time(platform: &Platform) -> TestResult {
    let service = platform.state.hooked_service.clone().ok_or("service")?;
    let connection_id = Uuid::new_v4();
    let connection: Map<String, Value> = json!({
        "_id": connection_id.to_string(),
        "projectId": platform.project,
        "provider": "GitLab",
        "hostUrl": "http://127.0.0.1:1",
        "accountLogin": "oneuptime-bot",
        "credentials": json!({"token": "glpat-test", "username": "oneuptime-bot"}).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let table = find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection")?;
    service
        .create(table, connection, &InteractionProps::root(), Vec::new())
        .await?;
    let llm_provider_id = Uuid::new_v4();
    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
               WHERE "_id" = '{project}'"#,
            r#"INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive",
                   "isProjectDefault", "version")
               VALUES (gen_random_uuid(), '{project}', 'box', 'box', 'runner-key', NOW(), true, 1)"#,
            &format!(
                r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug",
                       "llmType", "modelName", "isDefault")
                   VALUES ('{llm_provider_id}', 1, '{{project}}', 'OpenAI', 'openai', 'OpenAI',
                       'gpt-4o', true)"#
            ),
            &format!(
                r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                       "repositoryHostedAt", "organizationName", "repositoryName",
                       "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId",
                       "mainBranchName", "maxOpenFixPullRequests")
                   VALUES (gen_random_uuid(), 1, '{{project}}', 'shop', 'shop', 'GitLab', 'acme',
                       'shop', '{connection_id}', 'http://127.0.0.1:1/acme/shop', '501', 'main', 1)"#
            ),
            &format!(
                r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name",
                       "triggerEntityType", "isEnabled", "dataSecurityFix", "llmProviderId")
                   VALUES (gen_random_uuid(), 1, '{{project}}', 'Fix telemetry',
                       'DataSecurityIssue', true, 'WithoutAsking', '{llm_provider_id}')"#
            ),
        ])
        .await
}

/// A service whose logs hold email addresses.
pub async fn leaking_service(platform: &Platform, name: &str, risk_score: i32) -> TestResult {
    let (service_id, store_id) = (Uuid::new_v4(), Uuid::new_v4());
    let store_key = telemetry_store_key(&service_id.to_string(), kind::TELEMETRY_LOGS);
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{service_id}', 1, '{{project}}', '{name}', '{name}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey",
                       "kind", "provider", "serviceId", "environment", "sensitivity", "isArchived")
                   VALUES ('{store_id}', 1, '{{project}}', '{name} logs', '{store_key}', '{}',
                       'OneUptime', '{service_id}', 'Production', 'Confidential', false)"#,
                kind::TELEMETRY_LOGS
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                       "findingKey", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                       "location", "locationKind", "confidence", "matchCount", "valueCount",
                       "isSuppressed", "isAiSuggested", "lastSeenAt")
                   VALUES (gen_random_uuid(), 1, '{{project}}', '{store_id}', 'fk:{name}',
                       'email-address', 'Email Address', 'Contact and identity', 'Confidential',
                       'body', 'Body', 'High', 15, 20, false, false, NOW())"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                       "issueKey", "checkId", "checkGroup", "title", "status", "severity",
                       "riskScore")
                   VALUES (gen_random_uuid(), 1, '{{project}}', '{store_id}', 'ik:{name}',
                       '{SENSITIVE_DATA_IN_TELEMETRY}', 'Telemetry', 'Emails in logs', 'Open',
                       'High', {risk_score})"#
            ),
        ])
        .await
}

/// How many fixes of the services' telemetry OneUptime AI proposes now, and what became of all.
async fn propose_fixes(platform: &Platform) -> TestResult<(usize, Vec<Value>)> {
    let service = platform.state.hooked_service.clone().ok_or("service")?;
    let deps = ExecutorDeps::new(
        platform.pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(500)),
    )
    .with_env(Arc::new(EnvSource::from_pairs([(
        "HOST",
        "app.example.com",
    )])));
    let code_tasks = platform.state.code_tasks.as_deref().ok_or("code_tasks")?;
    let project_id = Uuid::parse_str(platform.project)?;
    let done = propose_telemetry_fixes_for_project(
        &deps,
        None,
        Some(code_tasks),
        project_id,
        Utc::now(),
        &JobDeadline::none(),
    )
    .await;
    let fixes = platform
        .read(
            r#"SELECT "status" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'FixTelemetryLeaksInCode'
               ORDER BY "status""#,
        )
        .await?;
    Ok((done.proposed, fixes))
}

#[tokio::test]
async fn after_one_pull_request_no_other_is_opened_when_the_open_ones_cannot_be_counted(
) -> TestResult {
    let Some(platform) = Platform::start_with_code_tasks().await? else {
        return Ok(());
    };
    one_pull_request_at_a_time(&platform).await?;
    leaking_service(&platform, "payments", 90).await?;
    leaking_service(&platform, "orders", 80).await?;
    // From the moment the first fix was asked for, the pull requests cannot be read.
    platform
        .run(&[
            r#"CREATE FUNCTION pull_requests_away() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                   ALTER TABLE "AIAgentTaskPullRequest" RENAME TO "AwayForAMoment";
                   RETURN NULL;
               END $$"#,
            r#"CREATE TRIGGER pull_requests_away AFTER UPDATE ON "DataSecurityAiProposal"
               FOR EACH ROW WHEN (NEW."status" = 'AppliedWithoutAsking')
               EXECUTE FUNCTION pull_requests_away()"#,
        ])
        .await?;

    let (proposed, fixes) = propose_fixes(&platform).await?;
    assert_eq!(fixes, [json!({"status": "AppliedWithoutAsking"})]);
    assert_eq!(proposed, 1);
    Ok(())
}

/// A rule lets the fixes open without asking, but people hold them at Level 0 under AI Insights >
/// Autonomy: the fix waits for one of them. Once they raise it, the next one opens on its own.
#[tokio::test]
async fn a_telemetry_fix_held_at_level_0_waits_for_a_person() -> TestResult {
    let platform = ou_testkit::or_skip!(Platform::start_with_code_tasks().await?);
    one_pull_request_at_a_time(&platform).await?;
    platform
        .run(&[r#"INSERT INTO "ou_kept_values" ("key", "value", "expires_at")
               VALUES ('ai-autonomy-lane-cap-{project}:project:FixSensitiveDataInTelemetry',
                   '{"projectId":"{project}","taskType":"FixSensitiveDataInTelemetry","maxLevel":0}',
                   now() + interval '1 hour')"#])
        .await?;
    leaking_service(&platform, "payments", 90).await?;
    let waiting = json!({"status": "Proposed"});
    assert_eq!(propose_fixes(&platform).await?, (1, vec![waiting.clone()]));

    platform.run(&[r#"DELETE FROM "ou_kept_values""#]).await?;
    leaking_service(&platform, "orders", 80).await?;
    assert_eq!(
        propose_fixes(&platform).await?,
        (1, vec![json!({"status": "AppliedWithoutAsking"}), waiting])
    );
    Ok(())
}
