//! Live PostgreSQL, ClickHouse, and mock GitLab transport tests covering `code_task/round_two.rs`.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::daily_usage::AiDailyUsageCounter;
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ENCRYPTION_SECRET: &str = "round-two-test-secret";
const MERGE_SHA: &str = "abcdef1234567890abcdef1234567890abcdef12";

#[derive(Debug)]
struct StubRoundTwoLlm {
    daily_limit_reached: bool,
}

#[async_trait]
impl ProjectLlm for StubRoundTwoLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn reached_project_daily_limit(&self, _project_id: Uuid) -> bool {
        self.daily_limit_reached
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("unused in test".to_string()))
    }
}

#[derive(Debug)]
struct MockGitLabDiffTransport {
    fail_mr: bool,
}

#[async_trait]
impl CodeHostTransport for MockGitLabDiffTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = &request.url;
        let ok = |v: Value| {
            Ok(CodeHostHttpResponse::new(
                200,
                v.to_string(),
                BTreeMap::new(),
            ))
        };
        if url.contains("/merge_requests/42/diffs") || url.contains("/merge_requests/42/changes") {
            if self.fail_mr {
                return Ok(CodeHostHttpResponse::new(
                    500,
                    "err".to_string(),
                    BTreeMap::new(),
                ));
            }
            return ok(json!([{
                "old_path": "src/checkout.ts",
                "new_path": "src/checkout.ts",
                "new_file": false,
                "deleted_file": false,
                "renamed_file": false,
                "diff": "@@ -10,1 +10,2 @@\n+if (!card) return;"
            }]));
        }
        if url.contains("/merge_requests/42") {
            if self.fail_mr {
                return Ok(CodeHostHttpResponse::new(
                    500,
                    "err".to_string(),
                    BTreeMap::new(),
                ));
            }
            return ok(json!({
                "iid": 42,
                "title": "Fix checkout",
                "state": "merged",
                "web_url": "https://gitlab.example/acme/api/-/merge_requests/42",
                "source_branch": "fix/checkout",
                "target_branch": "main",
                "sha": MERGE_SHA,
                "diff_refs": { "base_sha": MERGE_SHA, "head_sha": MERGE_SHA, "start_sha": MERGE_SHA }
            }));
        }
        if url.contains("/repository/commits/00000000") {
            return Ok(CodeHostHttpResponse::new(
                500,
                "commit error".to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/repository/commits/") && url.contains("/diff") {
            return ok(json!([{
                "old_path": "src/fallback.ts",
                "new_path": "src/fallback.ts",
                "new_file": false,
                "deleted_file": false,
                "renamed_file": false,
                "diff": "@@ -1,1 +1,1 @@\n-a\n+b"
            }]));
        }
        if url.contains("/repository/commits/") {
            return ok(json!({
                "id": MERGE_SHA,
                "title": "Fix checkout",
                "author_name": "Alice",
                "committed_date": "2026-10-22T10:00:00Z"
            }));
        }
        Ok(CodeHostHttpResponse::new(
            404,
            "{}".to_string(),
            BTreeMap::new(),
        ))
    }
}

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

fn build_state(
    pool: sqlx::PgPool,
    service: Arc<PgService>,
    clickhouse: ClickHouseClient,
    transport: Arc<dyn CodeHostTransport>,
    counters: Arc<dyn AtomicCacheBackend>,
) -> CodeTaskApiState {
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
    let auth = Arc::new(InMemoryAuthResolver::new("jwt-round-two"));
    CodeTaskApiState::new(
        auth,
        Arc::clone(&service),
        pool,
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    )
    .with_clickhouse(clickhouse)
    .with_try_again_counters(counters)
    .with_code_hosts(CodeHosts::new(service, transport))
}

#[tokio::test]
async fn covers_manual_and_automatic_round_two_flows_with_live_pg_ch_and_mock_gitlab() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["ExceptionItemV3"]).await?
    else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let llm_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let exc_id = Uuid::new_v4();
    let now = Utc::now();
    let deployed_at = now - Duration::hours(2);

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId",
               "enableAi", "enableAutomaticExceptionRemediation")
           VALUES ($1, 1, 'Acme', $2, 'enterprise', TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Alice', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("alice-{user_id}@example.com"))
    .bind(format!("alice-{user_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'api', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("api-{svc_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug",
               "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', $3, 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(llm_id)
    .bind(project_id)
    .bind(format!("llm-{llm_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ($1, 1, $2, 'Runner', $3, $4, FALSE, TRUE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(ou_crypto::encrypt("runner-key", ENCRYPTION_SECRET))
    .execute(&pool)
    .await?;

    let conn_row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example",
        "accountLogin": "bot",
        "credentials": json!({ "token": "glpat-r2-test", "username": "bot" }).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .ok_or("map")?;
    service
        .create(
            table("CodeRepositoryConnection")?,
            conn_row,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "maxOpenFixPullRequests")
           VALUES ($1, 1, $2, 'api', $3, 'GitLab', 'acme', 'api', 'main', $4, 5)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("api-{repo_id}"))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    // Exception row + post-deploy ClickHouse occurrence for read_occurrences!
    let fp = "fp-r2-exception-1";
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "fingerprint")
           VALUES ($1, 1, $2, $3, 'TypeError', 'card null', $4)"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(fp)
    .execute(&pool)
    .await?;

    let exc_time = (now - Duration::minutes(30))
        .format("%Y-%m-%d %H:%M:%S%.9f")
        .to_string();
    let exc_line = format!(
        "{}\n",
        json!({
            "projectId": project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "time": exc_time,
            "exceptionType": "TypeError",
            "message": "card null in checkout",
            "stackTrace": "TypeError: card null\n    at pay (src/checkout.ts:12:4)",
            "release": "v2.0.0",
            "fingerprint": fp,
            "duplicateOf": "",
        })
    );
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3Local", exc_line.as_bytes())
        .await?;

    // First turn (with exception) + reply turn that opened PR #42.
    // An AI rule started the task, on the LLM provider it picks, as its first turn says.
    let first_turn_id = Uuid::new_v4();
    let reply_turn_id = Uuid::new_v4();
    let (rule_ids, rules_provider) = (json!([Uuid::new_v4()]), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType",
               "modelName", "isDefault")
           VALUES ($1, 1, $2, 'In house', $3, 'Ollama', 'llama', FALSE)"#,
    )
    .bind(rules_provider)
    .bind(project_id)
    .bind(format!("in-house-{rules_provider}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "triggeredByTelemetryExceptionId", "taskContext", "llmProviderId")
           VALUES ($1, 1, $3, 'CodeFix', 'Completed', 'FixException', $4, $5, $6),
                  ($2, 1, $3, 'CodeFix', 'Completed', 'CodeRequest', NULL, NULL, NULL)"#,
    )
    .bind(first_turn_id)
    .bind(reply_turn_id)
    .bind(project_id)
    .bind(exc_id)
    .bind(json!({ "aiRuleIds": rule_ids }))
    .bind(rules_provider)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "AIRun" SET "codeTaskId" = $1 WHERE "_id" = $2"#)
        .bind(first_turn_id)
        .bind(reply_turn_id)
        .execute(&pool)
        .await?;

    let pr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "aiRunId", "title", "pullRequestNumber", "pullRequestUrl", "pullRequestState",
               "mergeCommitSha", "baseRefName", "productionStatus", "productionCheck",
               "productionSummary", "deployedAt", "deployedVersion", "deployedCommitSha")
           VALUES ($1, 1, $2, $3, $4, 'Fix checkout', 42,
               'https://gitlab.example/acme/api/-/merge_requests/42', 'merged', $5, 'main',
               'Regressed', 'Exception', 'Exception kept firing', $6, 'v2.0.0', $5)"#,
    )
    .bind(pr_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(reply_turn_id)
    .bind(MERGE_SHA)
    .bind(deployed_at)
    .execute(&pool)
    .await?;

    let cache = Arc::new(LocalCacheBackend::new(100));
    let state = build_state(
        pool.clone(),
        Arc::clone(&service),
        clickhouse.clone(),
        Arc::new(MockGitLabDiffTransport { fail_mr: false }),
        cache.clone(),
    );
    let props = owner_props(project_id, user_id);

    // 1. read_previous_pull_request_diff: PR files path AND commit fallback path!
    let fix = read_fix(&pool, project_id, pr_id).await?.ok_or("fix")?;
    let repo_row = read_repository(&state, project_id, repo_id)
        .await?
        .ok_or("repo")?;
    let pr_diff = read_previous_pull_request_diff(&state, project_id, &fix, &repo_row).await;
    assert!(pr_diff.contains("src/checkout.ts"), "{pr_diff}");

    let state_fallback = build_state(
        pool.clone(),
        Arc::clone(&service),
        clickhouse.clone(),
        Arc::new(MockGitLabDiffTransport { fail_mr: true }),
        cache.clone(),
    );
    let commit_diff =
        read_previous_pull_request_diff(&state_fallback, project_id, &fix, &repo_row).await;
    assert!(commit_diff.contains("src/fallback.ts"), "{commit_diff}");

    // 2. Manual Round-2 fix: enqueues new task, attaches ClickHouse exception & diff, persists evidence; second click returns already_existed = true!
    let r2 = trigger_manual_round_two_fix(&state, &props, project_id, user_id, pr_id).await?;
    assert!(!r2.already_existed);
    let r2_again = trigger_manual_round_two_fix(&state, &props, project_id, user_id, pr_id).await?;
    assert!(r2_again.already_existed);
    assert_eq!(r2_again.ai_run_id, r2.ai_run_id);

    // Manual refusals: missing PR, not merged, not regressed, lock contention!
    assert!(matches!(
        trigger_manual_round_two_fix(&state, &props, project_id, user_id, Uuid::new_v4()).await,
        Err(DbError::NotFound(_))
    ));
    let pr_lock = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "title", "pullRequestNumber", "pullRequestState", "productionStatus")
           VALUES ($1, 1, $2, $3, 'Locked PR', 50, 'merged', 'Regressed')"#,
    )
    .bind(pr_lock)
    .bind(project_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;
    let lock_key = format!("{ROUND_TWO_LOCK_NAMESPACE}-{project_id}:{pr_lock}");
    assert!(acquire_lock(&state, &lock_key).await);
    assert!(matches!(
        trigger_manual_round_two_fix(&state, &props, project_id, user_id, pr_lock).await,
        Err(DbError::BadData(m)) if m == ROUND_TWO_BEING_STARTED_MESSAGE
    ));
    release_lock(&state, &lock_key).await;

    // 3. Automatic Round-2 fix:
    // 3a. Missing fix -> Error outcome.
    let llm_ok = StubRoundTwoLlm {
        daily_limit_reached: false,
    };
    let auto_missing =
        trigger_automatic_round_two_fix(&state, &llm_ok, project_id, Uuid::new_v4(), now).await;
    assert_eq!(auto_missing.outcome, FollowUpOutcome::Error);

    // 3b. Externally registered watch -> NotOptedIn.
    let ext_pr = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "title", "pullRequestNumber", "pullRequestState", "productionStatus", "productionBaseline")
           VALUES ($1, 1, $2, $3, 'Ext PR', 51, 'merged', 'Regressed', $4)"#,
    )
    .bind(ext_pr)
    .bind(project_id)
    .bind(repo_id)
    .bind(json!({"externalWatch": {"registeredByExternalAgent": true}}))
    .execute(&pool)
    .await?;
    let auto_ext = trigger_automatic_round_two_fix(&state, &llm_ok, project_id, ext_pr, now).await;
    assert_eq!(auto_ext.outcome, FollowUpOutcome::NotOptedIn);

    // 3c. Daily limit reached -> blocked; then allowed -> enqueues automatically, and second call hits cache dedupe fence!
    let auto_pr = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "aiRunId", "title", "pullRequestNumber", "pullRequestState", "mergeCommitSha",
               "productionStatus", "productionCheck", "productionSummary", "deployedAt", "deployedVersion")
           VALUES ($1, 1, $2, $3, $4, 'Auto PR', 52, 'merged', $5, 'Regressed', 'Exception',
               'Still failing', $6, 'v2.0.0')"#,
    )
    .bind(auto_pr)
    .bind(project_id)
    .bind(repo_id)
    .bind(first_turn_id)
    .bind(MERGE_SHA)
    .bind(deployed_at)
    .execute(&pool)
    .await?;
    let llm_limited = StubRoundTwoLlm {
        daily_limit_reached: true,
    };
    let auto_lim =
        trigger_automatic_round_two_fix(&state, &llm_limited, project_id, auto_pr, now).await;
    assert!(!auto_lim.enqueued);

    // A rule for exceptions that asks before it fixes has the second round wait for a person too.
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name",
               "triggerEntityType", "fixes", "executionMode", "llmProviderId")
           VALUES ($1, 1, $2, 'Exceptions', 'Exception', TRUE, 'Suggest', $3)"#,
    )
    .bind(rule)
    .bind(project_id)
    .bind(llm_id)
    .execute(&pool)
    .await?;
    let auto_waits =
        trigger_automatic_round_two_fix(&state, &llm_ok, project_id, auto_pr, now).await;
    assert_eq!(auto_waits.outcome, FollowUpOutcome::NotOptedIn);
    assert_eq!(auto_waits.ai_run_id, None);
    sqlx::query(
        r#"UPDATE "AutoRemediationRule" SET "executionMode" = 'FullAuto' WHERE "_id" = $1"#,
    )
    .bind(rule)
    .execute(&pool)
    .await?;

    let auto_enq = trigger_automatic_round_two_fix(&state, &llm_ok, project_id, auto_pr, now).await;
    assert!(auto_enq.enqueued, "{auto_enq:?}");
    assert_eq!(auto_enq.outcome, FollowUpOutcome::Enqueued);
    // Both second rounds go on with the rule that had the fix made: they run on the LLM provider
    // it picks and read its notes.
    let rounds: Vec<(Option<Uuid>, Value)> = sqlx::query_as(
        r#"SELECT "llmProviderId", "taskContext"->'aiRuleIds' FROM "AIRun"
            WHERE "taskContext"->'regressionFollowUp' IS NOT NULL"#,
    )
    .fetch_all(&pool)
    .await?;
    let as_the_first = (Some(rules_provider), rule_ids);
    assert_eq!(rounds, [as_the_first.clone(), as_the_first]);

    // That of a fix which a person asked for goes on with the rule that lets it start.
    let (asked_run, asked_pr) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "triggeredByTelemetryExceptionId", "userId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'FixException', $3, $4)"#,
    )
    .bind(asked_run)
    .bind(project_id)
    .bind(exc_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "aiRunId", "title", "pullRequestNumber", "pullRequestState", "mergeCommitSha",
               "productionStatus", "productionCheck", "productionSummary", "deployedAt")
           VALUES ($1, 1, $2, $3, $4, 'Asked for', 53, 'merged', $5, 'Regressed', 'Exception',
               'Still failing', $6)"#,
    )
    .bind(asked_pr)
    .bind(project_id)
    .bind(repo_id)
    .bind(asked_run)
    .bind(MERGE_SHA)
    .bind(deployed_at)
    .execute(&pool)
    .await?;
    let auto_asked =
        trigger_automatic_round_two_fix(&state, &llm_ok, project_id, asked_pr, now).await;
    assert!(auto_asked.enqueued, "{auto_asked:?}");
    let started: (Option<Uuid>, Value) = sqlx::query_as(
        r#"SELECT "llmProviderId", "taskContext"->'aiRuleIds' FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(auto_asked.ai_run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(started, (Some(llm_id), json!([rule])));
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(rule)
        .execute(&pool)
        .await?;

    // Second automatic trigger hits prior_automatic_attempts / cache fence -> refused!
    let auto_dup = trigger_automatic_round_two_fix(&state, &llm_ok, project_id, auto_pr, now).await;
    assert!(!auto_dup.enqueued);

    // Project with AI disabled -> NotOptedIn/AiOff early return!
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let auto_off = trigger_automatic_round_two_fix(&state, &llm_ok, project_id, pr_lock, now).await;
    assert!(!auto_off.enqueued);

    // 4. Exercise read_original_run with reply turn (codeTaskId -> first_turn), find_existing_follow_up_runs
    //    (both recorded baseline followUp & scanned CodeRequest rows), and read_occurrences against ClickHouse!
    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "exceptionType", "message", "fingerprint")
           VALUES ($1, 1, $2, $3, 'TypeError', 'nil pointer', 'fp-r2-occ')"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let ft_exc = Uuid::new_v4();
    let reply_exc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "triggeredByTelemetryExceptionId", "taskContext")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'FixException', $3, $4)"#,
    )
    .bind(ft_exc)
    .bind(project_id)
    .bind(exc_id)
    .bind(json!({ "regressionFollowUp": { "originalPullRequestId": auto_pr.to_string(), "roundNumber": 2, "trigger": "automatic" } }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "codeTaskId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'CodeRequest', $3)"#,
    )
    .bind(reply_exc)
    .bind(project_id)
    .bind(ft_exc)
    .execute(&pool)
    .await?;
    let merged_orig = read_original_run(&state, project_id, reply_exc)
        .await?
        .ok_or("expected original run")?;
    assert_eq!(
        merged_orig.triggered_by_telemetry_exception_id,
        Some(exc_id)
    );

    // Completed & Queued scanned follow-up runs for pr_lock + recorded baseline followUp!
    let scan_pr = Uuid::new_v4();
    let fu_done = Uuid::new_v4();
    let fu_active = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType", "taskContext")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'CodeRequest', $3),
                  ($4, 1, $2, 'CodeFix', 'Queued', 'CodeRequest', $3)"#,
    )
    .bind(fu_done)
    .bind(project_id)
    .bind(json!({ "regressionFollowUp": { "originalPullRequestId": scan_pr.to_string(), "roundNumber": 2, "trigger": "automatic" } }))
    .bind(fu_active)
    .execute(&pool)
    .await?;
    let existing_fu = find_existing_follow_up_runs(
        &state,
        project_id,
        scan_pr,
        Some(&json!({ "aiRunId": fu_done.to_string(), "trigger": "automatic" })),
    )
    .await?;
    assert!(existing_fu.has_active_follow_up_run);
    assert_eq!(existing_fu.prior_automatic_attempts, 2);

    // ClickHouse ExceptionItemV3Local rows for read_occurrences!
    let (_ch_guard, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["ExceptionItemV3"]).await?
    );
    let ch_row = format!(
        "{}\n",
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": (deployed_at + Duration::minutes(10)).format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": (deployed_at + Duration::minutes(10)).timestamp_nanos_opt().unwrap_or_default(),
            "exceptionType": "TypeError",
            "message": "nil pointer",
            "stackTrace": "at pay (src/pay.ts:12:4)",
            "release": "v2.0.0",
            "fingerprint": "fp-r2-occ",
            "duplicateOf": "",
            "retentionDate": (now + Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
            "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
        })
    );
    ch.insert_json_each_row_bytes("ExceptionItemV3Local", ch_row.as_bytes())
        .await?;
    let state_ch = state.clone().with_clickhouse(ch);
    let occ = read_occurrences(
        &state_ch,
        project_id,
        exc_id,
        deployed_at,
        Some("v2.0.0"),
        now,
    )
    .await
    .map_err(|e| format!("read_occurrences failed: {e}"))?;
    assert_eq!(occ.len(), 1);

    // 5. Additional error/edge branches in round_two.rs:
    // Re-enable project AI for automatic Round-2 guardrail paths.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // 5.0 Direct helper edge cases: flag(Bool), missing PR / missing repo / missing aiRunId on manual round-2,
    //     read_repository(None), read_original_run(None, Object taskContext, non-Object taskContext),
    //     find_existing_follow_up_runs with Completed-only scanned run, open_review_host(GitHub without inst),
    //     read_commit_files(Git, GitHub unbound, GitLab no code_hosts, GitLab no connection),
    //     read_occurrences(missing exception, empty fingerprint, inverted window), read_post_deploy_exceptions(no exc)!
    assert!(flag(
        &sqlx::query(r#"SELECT TRUE AS "flag""#)
            .fetch_one(&pool)
            .await?,
        "flag"
    ));
    let props_owner = owner_props(project_id, user_id);
    assert!(trigger_manual_round_two_fix(
        &state,
        &props_owner,
        project_id,
        user_id,
        Uuid::new_v4()
    )
    .await
    .is_err());
    let no_repo_pr = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "pullRequestNumber", "title",
               "pullRequestState", "productionStatus", "productionCheck"
           )
           VALUES ($1, 1, $2, 91, 'Orphan PR', 'merged', 'Regressed', 'Exception')"#,
    )
    .bind(no_repo_pr)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(
        trigger_manual_round_two_fix(&state, &props_owner, project_id, user_id, no_repo_pr)
            .await
            .is_err()
    );
    let auto_no_repo =
        trigger_automatic_round_two_fix(&state, &llm_ok, project_id, no_repo_pr, now).await;
    assert_eq!(auto_no_repo.outcome, FollowUpOutcome::NoRepository);
    assert!(read_repository(&state, project_id, Uuid::new_v4())
        .await?
        .is_none());
    assert!(read_original_run(&state, project_id, Uuid::new_v4())
        .await?
        .is_none());

    // Reply turns with Object and non-Object taskContext merge regressionFollowUp from first turn!
    let reply_obj = Uuid::new_v4();
    let reply_scalar = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "codeTaskId", "taskContext")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'CodeRequest', $3, '{"extra": 1}'::jsonb),
                  ($4, 1, $2, 'CodeFix', 'Completed', 'CodeRequest', $3, '42'::jsonb)"#,
    )
    .bind(reply_obj)
    .bind(project_id)
    .bind(ft_exc)
    .bind(reply_scalar)
    .execute(&pool)
    .await?;
    let merged_obj = read_original_run(&state, project_id, reply_obj)
        .await?
        .ok_or("obj")?;
    assert!(merged_obj
        .task_context
        .as_ref()
        .and_then(|c| c.get("regressionFollowUp"))
        .is_some());
    let merged_scalar = read_original_run(&state, project_id, reply_scalar)
        .await?
        .ok_or("scalar")?;
    assert!(merged_scalar
        .task_context
        .as_ref()
        .and_then(|c| c.get("regressionFollowUp"))
        .is_some());

    // find_existing_follow_up_runs with ONLY a Completed scanned run (no recorded followUp)!
    let done_only_pr = Uuid::new_v4();
    let done_only_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType", "taskContext")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'CodeRequest', $3)"#,
    )
    .bind(done_only_run)
    .bind(project_id)
    .bind(json!({ "regressionFollowUp": { "originalPullRequestId": done_only_pr.to_string(), "roundNumber": 2, "trigger": "manual" } }))
    .execute(&pool)
    .await?;
    let done_only = find_existing_follow_up_runs(&state, project_id, done_only_pr, None).await?;
    assert_eq!(done_only.active_or_completed_run_id, Some(done_only_run));

    // open_review_host & read_commit_files edge cases (GitHub without installation, Git, GitLab without code_hosts/connection)!
    let gh_no_inst = FixRepository {
        id: Uuid::new_v4(),
        hosted_at: Some("GitHub".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("web".to_string()),
        github_app_installation_id: None,
        main_branch_name: Some("main".to_string()),
    };
    assert!(
        open_review_host(&state, project_id, &gh_no_inst, CodeRepositoryType::GitHub)
            .await?
            .is_none()
    );
    assert!(read_commit_files(
        &state,
        project_id,
        &gh_no_inst,
        CodeRepositoryType::Git,
        MERGE_SHA
    )
    .await
    .is_ok_and(|v| v.is_empty()));
    assert!(read_commit_files(
        &state,
        project_id,
        &gh_no_inst,
        CodeRepositoryType::GitHub,
        MERGE_SHA
    )
    .await
    .is_ok_and(|v| v.is_empty()));
    assert!(read_commit_files(
        &state,
        project_id,
        &gh_no_inst,
        CodeRepositoryType::GitLab,
        MERGE_SHA
    )
    .await
    .is_ok_and(|v| v.is_empty()));

    // read_occurrences edge cases: nonexistent exception, empty fingerprint, inverted window (to <= from)!
    assert!(read_occurrences(
        &state_ch,
        project_id,
        Uuid::new_v4(),
        deployed_at,
        None,
        now
    )
    .await
    .is_ok_and(|v| v.is_empty()));
    let empty_fp_exc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "exceptionType", "message", "fingerprint")
           VALUES ($1, 1, $2, $3, 'Error', 'blank fp', '')"#,
    )
    .bind(empty_fp_exc)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    assert!(
        read_occurrences(&state_ch, project_id, empty_fp_exc, deployed_at, None, now)
            .await
            .is_ok_and(|v| v.is_empty())
    );
    assert!(
        read_occurrences(&state_ch, project_id, exc_id, now, None, deployed_at)
            .await
            .is_ok_and(|v| v.is_empty())
    );

    // Manual round-2 on a PR with aiRunId = None (exercises L870 None => None and L1384 no exception)!
    let manual_no_run_pr = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "pullRequestNumber",
               "title", "pullRequestState", "baseRefName", "mergeCommitSha", "deployedAt",
               "productionStatus", "productionCheck", "productionSummary"
           )
           VALUES ($1, 1, $2, $3, 42, 'No run PR', 'merged', 'main', $4, $5, 'Regressed', 'Exception', 'Regressed')"#,
    )
    .bind(manual_no_run_pr)
    .bind(project_id)
    .bind(repo_id)
    .bind(MERGE_SHA)
    .bind(deployed_at)
    .execute(&pool)
    .await?;
    let manual_no_run =
        trigger_manual_round_two_fix(&state, &props_owner, project_id, user_id, manual_no_run_pr)
            .await?;
    assert!(!manual_no_run.already_existed);

    // 5a. Nonexistent project -> not enqueued.
    let no_proj =
        trigger_automatic_round_two_fix(&state, &llm_ok, Uuid::new_v4(), auto_pr, now).await;
    assert!(!no_proj.enqueued);

    // 5b. Unreachable ClickHouse -> read_post_deploy_exceptions swallows error cleanly.
    let bad_ch = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1"))
        .map_err(|e| format!("bad ch: {e}"))?;
    let state_bad_ch = state.clone().with_clickhouse(bad_ch);
    let bad_occ_fix = RevertedFix {
        id: auto_pr,
        ai_run_id: Some(reply_exc),
        code_repository_id: Some(repo_id),
        pull_request_number: Some(77),
        pull_request_url: None,
        pull_request_state: Some("merged".to_string()),
        title: Some("Fix nil".to_string()),
        base_ref_name: Some("main".to_string()),
        merge_commit_sha: Some("0000000000000000000000000000000000000000".to_string()),
        deployed_at: Some(deployed_at),
        deployed_version: Some("v2.0.0".to_string()),
        deployed_commit_sha: Some(MERGE_SHA.to_string()),
        production_status: Some("Regressed".to_string()),
        production_check: Some("Exception".to_string()),
        production_summary: Some("still failing".to_string()),
        production_baseline: None,
        carried_incident_ids: Vec::new(),
        carried_alert_ids: Vec::new(),
    };
    let empty_exc = read_post_deploy_exceptions(
        &state_bad_ch,
        project_id,
        &bad_occ_fix,
        Some(&merged_orig),
        now,
    )
    .await;
    assert!(empty_exc.is_empty());

    // 5c. GitHub repo with unbound installation -> open_review_host returns Ok(None).
    let gh_repo = FixRepository {
        id: Uuid::new_v4(),
        hosted_at: Some("GitHub".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("web".to_string()),
        github_app_installation_id: Some("99999999".to_string()),
        main_branch_name: Some("main".to_string()),
    };
    let gh_host =
        open_review_host(&state, project_id, &gh_repo, CodeRepositoryType::GitHub).await?;
    assert!(gh_host.is_none());

    // 5d. Mock GitLab returning errors for BOTH MR files and commit files -> fallback diff summary.
    let state_fail_gl = build_state(
        pool.clone(),
        Arc::clone(&service),
        clickhouse.clone(),
        Arc::new(MockGitLabDiffTransport { fail_mr: true }),
        Arc::new(LocalCacheBackend::new(100)),
    );
    let gl_repo = FixRepository {
        id: repo_id,
        hosted_at: Some("GitLab".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("checkout".to_string()),
        github_app_installation_id: None,
        main_branch_name: Some("main".to_string()),
    };
    let diff_fallback =
        read_previous_pull_request_diff(&state_fail_gl, project_id, &bad_occ_fix, &gl_repo).await;
    assert!(diff_fallback.contains("00000000") || diff_fallback.is_empty());

    // 5e. Automatic Round-2 with Valkey dedupe fence already held -> MaxAttemptsReached!
    let fresh_pr = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "pullRequestNumber",
               "title", "pullRequestState", "baseRefName", "mergeCommitSha", "deployedAt",
               "productionStatus", "productionCheck", "productionSummary", "productionBaseline"
           )
           VALUES ($1, 1, $2, $3, 88, 'Fix cache', 'merged', 'main', $4, $5, 'Regressed', 'Exception', 'Still crashing', '{}'::jsonb)"#,
    )
    .bind(fresh_pr)
    .bind(project_id)
    .bind(repo_id)
    .bind(MERGE_SHA)
    .bind(deployed_at)
    .execute(&pool)
    .await?;
    let pre_fenced_cache = Arc::new(LocalCacheBackend::new(100));
    let fence_key = format!("{ROUND_TWO_FOLLOW_UP_NAMESPACE}-{project_id}:{fresh_pr}");
    pre_fenced_cache
        .set_if_absent(
            &fence_key,
            "1".to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;
    let state_fenced = state.clone().with_try_again_counters(pre_fenced_cache);
    let fenced_res =
        trigger_automatic_round_two_fix(&state_fenced, &llm_ok, project_id, fresh_pr, now).await;
    assert_eq!(fenced_res.outcome, FollowUpOutcome::MaxAttemptsReached);

    // 5e-2. Automatic Round-2 when AIRun INSERT fails -> exercises fence delete rollback & FollowUpOutcome::Error (L1865-1875)!
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION fail_round_two_airun() RETURNS trigger AS $$
           BEGIN
               IF NEW."codeFixTaskType" = 'CodeRequest' THEN
                   RAISE EXCEPTION 'simulated round-two AIRun failure';
               END IF;
               RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_fail_round_two_airun
           BEFORE INSERT ON "AIRun"
           FOR EACH ROW EXECUTE FUNCTION fail_round_two_airun()"#,
    )
    .execute(&pool)
    .await?;
    let err_auto =
        trigger_automatic_round_two_fix(&state, &llm_ok, project_id, fresh_pr, now).await;
    assert_eq!(err_auto.outcome, FollowUpOutcome::Error);
    sqlx::query(r#"DROP TRIGGER trg_fail_round_two_airun ON "AIRun""#)
        .execute(&pool)
        .await?;

    // 5f. Automatic Round-2 with GateBlocked (no runner alive -> GateBlocked).
    sqlx::query(r#"UPDATE "CodeRepository" SET "runnerId" = NULL WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "Runner" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let gate_blocked =
        trigger_automatic_round_two_fix(&state, &llm_ok, project_id, fresh_pr, now).await;
    assert_eq!(gate_blocked.outcome, FollowUpOutcome::GateBlocked);

    // 5f2. External-agent registered PR watch refuses automatic Round-2 cleanly (L1610-1620),
    //      and read_commit_files exercises GitHub (unbound/missing app) + plain Git -> Ok(vec![]).
    let ext_pr = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "title", "pullRequestNumber",
               "pullRequestState", "productionStatus", "productionBaseline"
           ) VALUES ($1, 1, $2, $3, 'External watch PR', 901, 'merged', 'Regressed',
                     '{"externalWatch": {"registeredByExternalAgent": true}}'::jsonb)"#,
    )
    .bind(ext_pr)
    .bind(project_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;
    let ext_auto = trigger_automatic_round_two_fix(&state, &llm_ok, project_id, ext_pr, now).await;
    assert_eq!(ext_auto.outcome, FollowUpOutcome::NotOptedIn);
    let dummy_repo = FixRepository {
        id: repo_id,
        hosted_at: Some("Git".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("api".to_string()),
        main_branch_name: Some("main".to_string()),
        github_app_installation_id: Some("inst-unbound".to_string()),
    };
    assert!(read_commit_files(
        &state,
        project_id,
        &dummy_repo,
        CodeRepositoryType::Git,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    )
    .await
    .is_ok_and(|f| f.is_empty()));
    assert!(read_commit_files(
        &state,
        project_id,
        &dummy_repo,
        CodeRepositoryType::GitHub,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    )
    .await
    .is_ok_and(|f| f.is_empty()));

    // 5g. Closed pool exercises DB error paths (failed(), read_original_run error, automatic error).
    pool.close().await;
    let closed_auto =
        trigger_automatic_round_two_fix(&state, &llm_ok, project_id, fresh_pr, now).await;
    assert!(!closed_auto.enqueued);
    assert!(read_original_run(&state, project_id, reply_exc)
        .await
        .is_err());
    assert!(
        find_existing_follow_up_runs(&state, project_id, fresh_pr, None)
            .await
            .is_err()
    );

    Ok(())
}
