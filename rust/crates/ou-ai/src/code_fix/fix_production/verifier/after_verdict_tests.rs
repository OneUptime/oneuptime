use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use base64::Engine as _;
use chrono::Utc;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend};
use ou_code_host::github::app::GitHubApp;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::super::super::check::FixProductionStatus;
use super::super::super::verdict::FixProductionVerdict;
use super::super::{FixProductionVerifier, FollowedFix};
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::CodeTaskApiState;
use crate::daily_usage::AiDailyUsageCounter;
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

#[derive(Debug)]
struct StubLlm;

#[async_trait]
impl ProjectLlm for StubLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("unused".to_string()))
    }
}

struct FailingAtomicCache;

#[async_trait]
impl AtomicCacheBackend for FailingAtomicCache {
    async fn increment_if_below(
        &self,
        _key: &str,
        _by: u64,
        _limit: u64,
        _ttl: std::time::Duration,
    ) -> Result<Option<u64>, CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }

    async fn increment_with_expiry(
        &self,
        _key: &str,
        _ttl: std::time::Duration,
    ) -> Result<u64, CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }

    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: std::time::Duration,
    ) -> Result<bool, CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Ok(false)
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }
}

fn ephemeral_pem() -> Result<String, Box<dyn std::error::Error>> {
    let pair = KeyPair::generate(KeySize::Rsa2048)?;
    let der = pair.as_der()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let mut pem = String::from("-----BEGIN PRIVATE KEY-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(chunk)?);
        pem.push('\n');
    }
    pem.push_str("-----END PRIVATE KEY-----\n");
    Ok(pem)
}

#[tokio::test]
async fn after_verdict_fences_and_regression_demotion_cover_cache_and_early_exits(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&db)));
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
        Arc::new(InMemoryAuthResolver::new("av-jwt")),
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    ));

    // Mock GitHub API server: issue 42 succeeds (201), issue 99 fails (500)
    let app = Router::new()
        .route(
            "/app/installations/{inst}/access_tokens",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({ "token": "ghs_test", "expires_at": "2099-01-01T00:00:00Z" }).to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({ "private": true, "default_branch": "main" }).to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/issues/{num}/comments",
            post(|Path(num): Path<u64>| async move {
                if num == 42 {
                    (
                        StatusCode::CREATED,
                        json!({ "id": 777, "html_url": "https://github.com/acme/web/pull/42#issuecomment-777" }).to_string(),
                    )
                } else {
                    (StatusCode::INTERNAL_SERVER_ERROR, "server boom".to_string())
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let gh_app =
        Arc::new(GitHubApp::new("10001", ephemeral_pem()?).with_api_base(format!("http://{addr}")));

    let verifier = FixProductionVerifier::new(pool.clone(), Arc::clone(&db), ch)
        .with_cache(cache.clone())
        .with_atomic_cache(cache.clone())
        .with_github_app(Arc::clone(&gh_app))
        .with_round_two(code_tasks, Arc::new(StubLlm))
        .with_dashboard_url("https://dash.example.com");

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'AfterVerdict Project', 'after-verdict-project', 'inst-av-1')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let repo_id = Uuid::new_v4();
    let now = Utc::now();

    let mut fix = FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id: None,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: Some(repo_id),
        created_at: Some(now),
        merge_commit_sha: None,
        merged_at: Some(now),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(now),
        production_summary: None,
        production_check: Some("Exception".to_string()),
        production_baseline: Map::new(),
        pull_request_number: None,
        pull_request_url: None,
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: None,
        repo_name: None,
        repository: None,
        linked_fix_shown_written: false,
    };

    // Non-terminal verdict exits early
    verifier
        .after_verdict(
            &mut fix,
            &FixProductionVerdict::new(FixProductionStatus::Watching, "still watching"),
            None,
            now,
        )
        .await;

    // Terminal Regressed verdict exercises round_two branch (not opted in) + skipped comment (no PR#)
    verifier
        .after_verdict(
            &mut fix,
            &FixProductionVerdict::new(FixProductionStatus::Regressed, "regressed"),
            None,
            now,
        )
        .await;

    // Fence take (atomic cache: first true, second false) & release
    assert!(verifier.take_fence("fence-key").await);
    assert!(!verifier.take_fence("fence-key").await);
    verifier.release_fence("fence-key").await;
    assert!(verifier.take_fence("fence-key").await);
    verifier.release_fence("fence-key").await;

    // Failing atomic cache falls back to true
    let failing_v = FixProductionVerifier::new(
        pool.clone(),
        Arc::clone(&db),
        ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?,
    )
    .with_atomic_cache(Arc::new(FailingAtomicCache));
    assert!(failing_v.take_fence("fail-key").await);

    // record_regression_demotion writes demotion entry into cache (with + without valid AIRun)
    verifier
        .record_regression_demotion(&fix, "Error count doubled after deploy", now)
        .await;
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType", "status")
           VALUES ($1, 1, $2, 'CodeFix', 'FixException', 'Completed')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut fix_with_run = fix.clone();
    fix_with_run.ai_run_id = Some(run_id);
    verifier
        .record_regression_demotion(&fix_with_run, "Still failing", now)
        .await;

    // post_verdict_comment with PR# set: externalWatch postVerdictComment=false skipped
    let mut fix_ext_off = fix.clone();
    fix_ext_off.pull_request_number = Some(42);
    fix_ext_off.production_baseline.insert(
        "externalWatch".to_string(),
        json!({ "postVerdictComment": false }),
    );
    let skipped_ext = verifier
        .post_verdict_comment(
            &mut fix_ext_off,
            &FixProductionVerdict::new(FixProductionStatus::Verified, "Verified"),
            None,
            None,
            now,
        )
        .await;
    assert!(!skipped_ext.posted);

    // post_verdict_comment: missing code repository -> skipped cleanly
    let mut fix_no_repo = fix.clone();
    fix_no_repo.pull_request_number = Some(42);
    fix_no_repo.code_repository_id = Some(Uuid::new_v4());
    let skipped = verifier
        .post_verdict_comment(
            &mut fix_no_repo,
            &FixProductionVerdict::new(FixProductionStatus::Regressed, "Regressed"),
            None,
            None,
            now,
        )
        .await;
    assert!(!skipped.posted);

    // Plain Git repository (does not support production review comments) -> skipped cleanly
    let git_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName"
           ) VALUES ($1, 1, $2, 'plain-git', 'plain-git', 'Git', 'acme', 'plain-git', 'main')"#,
    )
    .bind(git_repo)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut fix_git = fix.clone();
    fix_git.pull_request_number = Some(42);
    fix_git.code_repository_id = Some(git_repo);
    let skipped_git = verifier
        .post_verdict_comment(
            &mut fix_git,
            &FixProductionVerdict::new(FixProductionStatus::Verified, "Verified"),
            None,
            None,
            now,
        )
        .await;
    assert!(!skipped_git.posted);

    // GitHub repo with UNBOUND installation -> skipped cleanly (comment_host refuses)
    let unbound_gh = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId"
           ) VALUES ($1, 1, $2, 'unbound', 'unbound', 'GitHub', 'acme', 'web', 'main', 'inst-other')"#,
    )
    .bind(unbound_gh)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut fix_unbound = fix.clone();
    fix_unbound.pull_request_number = Some(42);
    fix_unbound.code_repository_id = Some(unbound_gh);
    assert!(
        !verifier
            .post_verdict_comment(
                &mut fix_unbound,
                &FixProductionVerdict::new(FixProductionStatus::Verified, "Verified"),
                None,
                None,
                now,
            )
            .await
            .posted
    );

    // GitHub repo with BOUND installation:
    let bound_gh = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId"
           ) VALUES ($1, 1, $2, 'web', 'web', 'GitHub', 'acme', 'web', 'main', 'inst-av-1')"#,
    )
    .bind(bound_gh)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let pr_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title",
               "pullRequestNumber", "pullRequestState"
           ) VALUES ($1, 1, $2, $3, $4, 'Fix crash', 42, 'merged')"#,
    )
    .bind(pr_row_id)
    .bind(project_id)
    .bind(bound_gh)
    .bind(run_id)
    .execute(&pool)
    .await?;

    // (a) Pre-held fence -> skipped with "already in flight or posted"
    let fence_key = format!(
        "{}-{project_id}:{pr_row_id}:Verified",
        super::VERDICT_COMMENT_DEDUPE_NAMESPACE
    );
    cache
        .set(
            &fence_key,
            "1".to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;
    let mut fix_gh = fix_with_run.clone();
    fix_gh.id = pr_row_id;
    fix_gh.code_repository_id = Some(bound_gh);
    fix_gh.pull_request_number = Some(42);
    let skipped_fence = verifier
        .post_verdict_comment(
            &mut fix_gh,
            &FixProductionVerdict::new(FixProductionStatus::Verified, "Verified"),
            None,
            None,
            now,
        )
        .await;
    assert!(!skipped_fence.posted);
    cache.delete(&fence_key).await?;

    // (b) Write error (PR #99 -> 500) -> releases fence and returns skipped error
    let mut fix_gh_err = fix_gh.clone();
    fix_gh_err.pull_request_number = Some(99);
    let err_res = verifier
        .post_verdict_comment(
            &mut fix_gh_err,
            &FixProductionVerdict::new(FixProductionStatus::Regressed, "Regressed"),
            None,
            Some(run_id),
            now,
        )
        .await;
    assert!(!err_res.posted);

    // (c) Happy path (PR #42 -> 201 Created) -> posts comment and records verdictComment
    let ok_res = verifier
        .post_verdict_comment(
            &mut fix_gh,
            &FixProductionVerdict::new(FixProductionStatus::Verified, "Verified clean"),
            None,
            Some(run_id),
            now,
        )
        .await;
    assert!(ok_res.posted, "expected comment posted: {ok_res:?}");
    assert_eq!(ok_res.comment_id, Some(777));

    srv.abort();
    Ok(())
}
