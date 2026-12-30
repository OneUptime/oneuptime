//! Unit and live PostgreSQL + mock GitLab transport tests covering `code_task/revert.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{AtomicCacheBackend, CacheError, LocalCacheBackend};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::daily_usage::AiDailyUsageCounter;
use crate::production_review::report::ProductionReviewPosting;
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ENCRYPTION_SECRET: &str = "revert-test-secret";
const MERGE_SHA: &str = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";

#[derive(Debug)]
struct MockGitLabTransport {
    collide_first_branch: bool,
    collide_all_branches: bool,
    missing_base_branch: bool,
    missing_parent_file: bool,
    missing_base_file: bool,
    diverge_file_content: bool,
    diverge_blob_sha: bool,
    recreate_removed_file: bool,
    removed_status: bool,
    empty_files: bool,
    is_public: bool,
    commit_made: AtomicBool,
}

impl Default for MockGitLabTransport {
    fn default() -> Self {
        Self {
            collide_first_branch: false,
            collide_all_branches: false,
            missing_base_branch: false,
            missing_parent_file: false,
            missing_base_file: false,
            diverge_file_content: false,
            diverge_blob_sha: false,
            recreate_removed_file: false,
            removed_status: false,
            empty_files: false,
            is_public: false,
            commit_made: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl CodeHostTransport for MockGitLabTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = &request.url;
        let method = match request.method {
            CodeHostHttpMethod::Get => "GET",
            CodeHostHttpMethod::Post => "POST",
            CodeHostHttpMethod::Put => "PUT",
            CodeHostHttpMethod::Patch => "PATCH",
            CodeHostHttpMethod::Delete => "DELETE",
        };
        let ok = |v: Value| {
            Ok(CodeHostHttpResponse::new(
                200,
                v.to_string(),
                BTreeMap::new(),
            ))
        };
        let created = |v: Value| {
            Ok(CodeHostHttpResponse::new(
                201,
                v.to_string(),
                BTreeMap::new(),
            ))
        };
        let not_found = || {
            Ok(CodeHostHttpResponse::new(
                404,
                "{}".to_string(),
                BTreeMap::new(),
            ))
        };

        if method == "GET" && url.ends_with("/api/v4/projects/acme%2Fapi") {
            return ok(json!({
                "id": 1,
                "path_with_namespace": "acme/api",
                "default_branch": "main",
                "visibility": if self.is_public { "public" } else { "private" }
            }));
        }
        if method == "GET" && url.contains("/repository/commits/") && url.contains("/diff") {
            if self.empty_files {
                return ok(json!([]));
            }
            return ok(json!([{
                "old_path": "src/pay.ts",
                "new_path": "src/pay.ts",
                "new_file": false,
                "deleted_file": self.removed_status,
                "renamed_file": false,
                "diff": "@@ -1,1 +1,1 @@\n-old\n+new"
            }]));
        }
        if method == "GET" && url.contains("/repository/commits/") {
            return ok(json!({
                "id": MERGE_SHA,
                "title": "Fix payment",
                "author_name": "Alice",
                "committed_date": "2026-10-22T10:00:00Z"
            }));
        }
        if method == "GET" && url.contains("/repository/branches/") {
            if url.ends_with("/main") {
                if self.missing_base_branch {
                    return not_found();
                }
                return ok(json!({ "name": "main", "commit": { "id": MERGE_SHA } }));
            }
            if self.collide_all_branches {
                return ok(json!({
                    "name": "collides",
                    "commit": { "id": MERGE_SHA }
                }));
            }
            // First revert branch collides if configured!
            if self.collide_first_branch && url.ends_with("oneuptime-revert-pr-42-1a2b3c4") {
                return ok(json!({
                    "name": "oneuptime-revert-pr-42-1a2b3c4",
                    "commit": { "id": MERGE_SHA }
                }));
            }
            return not_found();
        }
        if method == "POST" && url.ends_with("/repository/branches") {
            return created(json!({ "name": "oneuptime-revert-pr-42-1a2b3c4-2" }));
        }
        if method == "GET" && url.contains("/repository/files/") {
            let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
            let is_parent = url.contains("~1") || url.contains("%7E1");
            let is_main = url.contains("ref=main");
            if is_parent && self.missing_parent_file {
                return not_found();
            }
            if is_main && self.missing_base_file {
                return not_found();
            }
            if self.removed_status && is_main && !self.recreate_removed_file {
                return not_found();
            }
            let content = if is_parent {
                "const ok = true;\n"
            } else if is_main && self.diverge_file_content {
                "const diverged = true;\n"
            } else {
                "const broken = true;\n"
            };
            let blob_id = if is_main && self.diverge_blob_sha {
                "blob-diverged"
            } else {
                "blob-same"
            };
            return ok(json!({
                "file_path": "src/pay.ts",
                "blob_id": blob_id,
                "last_commit_id": MERGE_SHA,
                "encoding": "base64",
                "content": b64(content)
            }));
        }
        if method == "POST" && url.ends_with("/repository/commits") {
            self.commit_made.store(true, Ordering::SeqCst);
            return created(json!({ "id": "9999999999999999999999999999999999999999" }));
        }
        if method == "POST" && url.ends_with("/merge_requests") {
            return created(json!({
                "iid": 99,
                "web_url": "https://gitlab.example/acme/api/-/merge_requests/99"
            }));
        }
        not_found()
    }
}

struct FailingLockCache;

#[async_trait]
impl AtomicCacheBackend for FailingLockCache {
    async fn increment_if_below(
        &self,
        _: &str,
        _: u64,
        _: u64,
        _: Duration,
    ) -> Result<Option<u64>, CacheError> {
        Err(CacheError::Backend("offline".to_string()))
    }
    async fn increment_with_expiry(&self, _: &str, _: Duration) -> Result<u64, CacheError> {
        Err(CacheError::Backend("offline".to_string()))
    }
    async fn set_if_absent(&self, _: &str, _: String, _: Duration) -> Result<bool, CacheError> {
        Err(CacheError::Backend("offline".to_string()))
    }
    async fn delete_if_value(&self, _: &str, _: &str) -> Result<bool, CacheError> {
        Err(CacheError::Backend("offline".to_string()))
    }
    async fn take(&self, _: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("offline".to_string()))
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
    transport: Arc<dyn CodeHostTransport>,
    counters: Option<Arc<dyn AtomicCacheBackend>>,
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
    let auth = Arc::new(InMemoryAuthResolver::new("jwt-revert-test"));
    let mut state = CodeTaskApiState::new(
        auth,
        Arc::clone(&service),
        pool,
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    )
    .with_dashboard_url("https://dash.example.com".to_string())
    .with_code_hosts(CodeHosts::new(service, transport));
    if let Some(c) = counters {
        state = state.with_try_again_counters(c);
    }
    state
}

#[test]
fn covers_revert_body_edge_variants_and_deployed_commit_fallback() {
    let body = build_revert_pull_request_body(&RevertBody {
        pull_request_number: None,
        pull_request_url: None,
        merge_commit_sha: MERGE_SHA,
        production_summary: Some("Latency spiked 3x"),
        deployed_version: None,
        deployed_commit_sha: Some(MERGE_SHA),
        task_url: Some("https://dash.example.com/t/1"),
        product_name: "",
        posting: ProductionReviewPosting::Review,
        is_public_repository: Some(false),
        pull_request_term: "",
        omit_telemetry_summary: false,
    });
    assert!(body.contains("### OneUptime: Revert regressed pull request commit `1a2b3c4`"));
    assert!(body.contains("**Deployed commit:** `1a2b3c4`"));

    let private_link = build_revert_pull_request_body(&RevertBody {
        pull_request_number: Some(7),
        pull_request_url: Some("https://gitlab.example/a/b/-/merge_requests/7"),
        merge_commit_sha: MERGE_SHA,
        production_summary: Some("Errors rose"),
        deployed_version: Some("v2.0.0"),
        deployed_commit_sha: None,
        task_url: None,
        product_name: "Acme",
        posting: ProductionReviewPosting::Link,
        is_public_repository: Some(false),
        pull_request_term: "merge request",
        omit_telemetry_summary: false,
    });
    assert!(private_link.contains("merge request !7"));
    assert!(private_link.contains("This repository is configured to post links only."));
    assert!(!private_link.contains("Errors rose"));
}

#[tokio::test]
async fn covers_direct_revert_collision_divergence_runner_fallback_privacy_and_locks() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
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
    let conn_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let llm_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "enableAi")
           VALUES ($1, 1, 'Acme', $2, 'enterprise', TRUE)"#,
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

    // Seed GitLab CodeRepositoryConnection through PgService so credentials are encrypted cleanly!
    let conn_row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example",
        "accountLogin": "bot",
        "credentials": json!({ "token": "glpat-revert-test", "username": "bot" }).to_string(),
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
               "codeRepositoryConnectionId")
           VALUES ($1, 1, $2, 'api', $3, 'GitLab', 'acme', 'api', 'main', $4)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("api-{repo_id}"))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{inc_state_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev 1', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{inc_sev_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber",
               "isPrivate", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Private payment outage', $3, 1, TRUE, $4, $5)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{inc_id}"))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    // First turn carrying incident + reply turn -> tests fix_privacy and read_original_run inheritance.
    let first_turn_id = Uuid::new_v4();
    let reply_turn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "triggeredByIncidentId")
           VALUES ($1, 1, $3, 'CodeFix', 'Completed', 'FixException', $4),
                  ($2, 1, $3, 'CodeFix', 'Completed', 'CodeRequest', NULL)"#,
    )
    .bind(first_turn_id)
    .bind(reply_turn_id)
    .bind(project_id)
    .bind(inc_id)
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
               "mergeCommitSha", "baseRefName", "productionStatus", "productionSummary", "deployedVersion")
           VALUES ($1, 1, $2, $3, $4, 'Fix payment', 42, 'https://gitlab.example/acme/api/-/merge_requests/42',
               'merged', $5, 'main', 'Regressed', 'Errors doubled', 'v2.0.0')"#,
    )
    .bind(pr_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(reply_turn_id)
    .bind(MERGE_SHA)
    .execute(&pool)
    .await?;

    // 1. fix_privacy resolves private incident inherited from first turn!
    let (is_private, task_id) = fix_privacy(&pool, project_id, pr_id).await?;
    assert!(is_private);
    assert_eq!(task_id, Some(first_turn_id));
    assert_eq!(
        fix_privacy(&pool, project_id, Uuid::new_v4()).await?,
        (false, None)
    );

    // 2. acquire_lock / release_lock with failing cache fails open.
    let failing_state = build_state(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(MockGitLabTransport::default()),
        Some(Arc::new(FailingLockCache)),
    );
    assert!(acquire_lock(&failing_state, "k1").await);
    release_lock(&failing_state, "k1").await;

    // 3. Direct revert via mock GitLab WITH branch-name collision on attempt 1 -> succeeds on attempt 2!
    let cache = Arc::new(LocalCacheBackend::new(100));
    let collide_transport = Arc::new(MockGitLabTransport {
        collide_first_branch: true,
        ..MockGitLabTransport::default()
    });
    let state_direct = build_state(
        pool.clone(),
        Arc::clone(&service),
        collide_transport.clone(),
        Some(cache.clone()),
    );
    let props = owner_props(project_id, user_id);
    let res = create_revert_pull_request(&state_direct, &props, project_id, user_id, pr_id).await?;
    assert_eq!(res.mode, RevertMode::Opened);
    assert!(!res.already_existed);
    assert_eq!(
        res.branch_name.as_deref(),
        Some("oneuptime-revert-pr-42-1a2b3c4-2")
    );
    assert_eq!(res.pull_request_number, Some(99));
    assert!(collide_transport.commit_made.load(Ordering::SeqCst));

    // Second click returns existing Opened revert with already_existed = true!
    let res2 =
        create_revert_pull_request(&state_direct, &props, project_id, user_id, pr_id).await?;
    assert!(res2.already_existed);
    assert_eq!(res2.mode, RevertMode::Opened);

    // 4. Direct revert failure branches (diverged content, diverged blob, removed recreated, Git provider) + Runner fallback!
    let fix = read_fix(&pool, project_id, pr_id).await?.ok_or("fix")?;
    let repo_access = state_direct
        .access(&props, project_id)
        .get_readable_repository(repo_id)
        .await?;
    for transport in [
        MockGitLabTransport {
            diverge_file_content: true,
            ..MockGitLabTransport::default()
        },
        MockGitLabTransport {
            diverge_blob_sha: true,
            ..MockGitLabTransport::default()
        },
        MockGitLabTransport {
            removed_status: true,
            recreate_removed_file: true,
            ..MockGitLabTransport::default()
        },
        MockGitLabTransport {
            empty_files: true,
            ..MockGitLabTransport::default()
        },
        MockGitLabTransport {
            missing_base_branch: true,
            ..MockGitLabTransport::default()
        },
        MockGitLabTransport {
            missing_parent_file: true,
            ..MockGitLabTransport::default()
        },
        MockGitLabTransport {
            missing_base_file: true,
            ..MockGitLabTransport::default()
        },
        MockGitLabTransport {
            collide_all_branches: true,
            ..MockGitLabTransport::default()
        },
    ] {
        let st = build_state(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(transport),
            None,
        );
        assert!(
            try_direct_revert(&st, project_id, &repo_access, &fix, MERGE_SHA, None, false)
                .await
                .is_err()
        );
    }

    // Plain Git provider cannot direct-revert (L1505-1508)
    let mut git_repo_access = repo_access.clone();
    git_repo_access.repository_hosted_at = Some("Git".to_string());
    assert!(try_direct_revert(
        &state_direct,
        project_id,
        &git_repo_access,
        &fix,
        MERGE_SHA,
        None,
        false
    )
    .await
    .is_err());

    // Runner fallback: PR #43 where direct revert fails (diverged content) -> queues a Runner CodeFix task!
    let pr_runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "title", "pullRequestNumber", "pullRequestState", "mergeCommitSha", "productionStatus")
           VALUES ($1, 1, $2, $3, 'Diverged fix', 43, 'merged', $4, 'Regressed')"#,
    )
    .bind(pr_runner_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(MERGE_SHA)
    .execute(&pool)
    .await?;
    let state_fallback = build_state(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(MockGitLabTransport {
            diverge_file_content: true,
            ..MockGitLabTransport::default()
        }),
        Some(cache.clone()),
    );
    let queued =
        create_revert_pull_request(&state_fallback, &props, project_id, user_id, pr_runner_id)
            .await?;
    assert_eq!(queued.mode, RevertMode::Queued);
    assert!(!queued.already_existed);
    let queued_run_id = queued.ai_run_id.ok_or("missing queued run id")?;

    // Calling again returns existing Queued revert!
    let queued_again =
        create_revert_pull_request(&state_fallback, &props, project_id, user_id, pr_runner_id)
            .await?;
    assert!(queued_again.already_existed);
    assert_eq!(queued_again.ai_run_id, Some(queued_run_id));

    // If queued run transitions to Error, existing_revert returns None so it can be retried.
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Error' WHERE "_id" = $1"#)
        .bind(queued_run_id)
        .execute(&pool)
        .await?;
    let fresh = read_fix(&pool, project_id, pr_runner_id)
        .await?
        .ok_or("fix")?;
    assert!(
        existing_revert(&state_fallback, project_id, fresh.revert_evidence())
            .await?
            .is_none()
    );

    // Lock contention returns REVERT_BEING_CREATED_MESSAGE when lock is already held!
    let pr_lock_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "title", "pullRequestNumber", "pullRequestState", "mergeCommitSha", "productionStatus")
           VALUES ($1, 1, $2, $3, 'Locked fix', 44, 'merged', $4, 'Regressed')"#,
    )
    .bind(pr_lock_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(MERGE_SHA)
    .execute(&pool)
    .await?;
    let lock_key = format!("{REVERT_PR_LOCK_NAMESPACE}-{project_id}:{pr_lock_id}");
    assert!(acquire_lock(&state_fallback, &lock_key).await);
    let contested =
        create_revert_pull_request(&state_fallback, &props, project_id, user_id, pr_lock_id).await;
    assert!(matches!(contested, Err(DbError::BadData(m)) if m == REVERT_BEING_CREATED_MESSAGE));
    release_lock(&state_fallback, &lock_key).await;

    // Validation refusals: NotFound, not merged, not regressed, missing mergeCommitSha.
    assert!(matches!(
        create_revert_pull_request(&state_fallback, &props, project_id, user_id, Uuid::new_v4())
            .await,
        Err(DbError::NotFound(_))
    ));
    let open_pr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
               "title", "pullRequestNumber", "pullRequestState", "productionStatus")
           VALUES ($1, 1, $2, $3, 'Open PR', 45, 'open', 'Regressed')"#,
    )
    .bind(open_pr_id)
    .bind(project_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;
    assert!(matches!(
        create_revert_pull_request(&state_fallback, &props, project_id, user_id, open_pr_id).await,
        Err(DbError::BadData(m)) if m == REVERT_NOT_MERGED_MESSAGE
    ));

    Ok(())
}
