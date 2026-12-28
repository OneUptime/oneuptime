use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use base64::Engine as _;
use ou_cache::LocalCacheBackend;
use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_workers::execution::DeadlineReason;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::*;
use crate::code_fix::pull_request_opener::CodeHosts;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn ephemeral_github_app(base: &str) -> Result<GitHubApp, Box<dyn std::error::Error>> {
    let key = KeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
    let der = key.as_der().map_err(|_| "rsa pkcs8 failed")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    Ok(GitHubApp::new("10001", pem).with_api_base(base))
}

#[derive(Debug)]
struct MockPrSyncHostTransport {
    fail_pr_number: i64,
}

#[async_trait]
impl CodeHostTransport for MockPrSyncHostTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = request.url.as_str();
        if url.contains(&format!("/merge_requests/{}", self.fail_pr_number))
            || url.contains(&format!("/pulls/{}", self.fail_pr_number))
        {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unavailable,
                "upstream down",
            ));
        }
        if url.contains("/merge_requests/") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({
                    "state": "merged",
                    "merge_commit_sha": "abcdef1234567890",
                    "merged_at": "2026-01-02T03:04:05Z",
                    "head_pipeline": {"status": "success"}
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/pulls/") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({
                    "state": "open",
                    "merged": false,
                    "merge_commit_sha": null,
                    "merged_at": null
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/status") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({
                    "state": "success",
                    "statuses": [{"context": "ci", "status": "success"}]
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            404,
            "{}".to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn pull_request_sync_covers_debug_no_hosts_missing_repo_and_deadline_stop() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let sync = PullRequestSync::new(pool.clone(), db, Arc::new(LocalCacheBackend::new(16)));
    assert!(format!("{sync:?}").contains("PullRequestSync"));

    // 1. Empty table -> due=0
    let empty = sync.run(&JobDeadline::none()).await?;
    assert_eq!(empty.due, 0);

    // 2. Seed GitHub + GitLab + missing-repo open PRs with no github_app / code_hosts -> PassedBy!
    let project_id = Uuid::new_v4();
    let gh_repo = Uuid::new_v4();
    let gl_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'PrSyncProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ps-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId"
           ) VALUES
           ($1, 1, $3, 'gh', 'gh', 'GitHub', 'acme', 'gh', 'main', 'inst-1'),
           ($2, 1, $3, 'gl', 'gl', 'GitLab', 'acme', 'gl', 'main', NULL)"#,
    )
    .bind(gh_repo)
    .bind(gl_repo)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (repo_id, num) in [(Some(gh_repo), 1), (Some(gl_repo), 2), (None, 3)] {
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" (
                   "_id", "version", "projectId", "codeRepositoryId", "title",
                   "pullRequestState", "pullRequestNumber"
               ) VALUES ($1, 1, $2, $3, 'PR', 'open', $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(repo_id)
        .bind(num)
        .execute(&pool)
        .await?;
    }

    let report = sync.run(&JobDeadline::none()).await?;
    assert_eq!(report.due, 3);
    assert_eq!(report.passed_by, 3);

    // 3. The run's time is up before it reads a pull request.
    let is_up = JobDeadline::none();
    is_up.end(DeadlineReason::Timeout("its time is up".to_string()));
    let stopped = sync.run(&is_up).await?;
    assert!(stopped.stopped_at_deadline);

    Ok(())
}

#[tokio::test]
async fn pull_request_sync_covers_github_and_gitlab_forgejo_read_and_error_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "pr-sync-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let router = Router::new()
        .route(
            "/app/installations/4242/access_tokens",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({
                        "token": "ghs_sync_tok",
                        "expires_at": "2099-01-01T00:00:00Z",
                        "permissions": {"checks": "read", "pull_requests": "read"}
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/app/installations/9999/access_tokens",
            post(|| async { (StatusCode::NOT_FOUND, "{}".to_string()) }),
        )
        .route(
            "/repos/acme/gh-ok/pulls/10",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "state": "closed",
                        "merged": true,
                        "merge_commit_sha": "1111222233334444",
                        "merged_at": "2026-01-02T00:00:00Z"
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/gh-ok/pulls/11",
            get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom".to_string()) }),
        )
        .route(
            "/repos/acme/gh-ok/commits/fix-branch/check-runs",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "total_count": 1,
                        "check_runs": [{"name": "ci", "status": "completed", "conclusion": "success"}]
                    })
                    .to_string(),
                )
            }),
        );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'SyncHosts', $2, '4242')"#,
    )
    .bind(project_id)
    .bind(format!("sh-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let conn_table = find_table("CodeRepositoryConnection").ok_or("no conn table")?;
    let gl_conn = Uuid::new_v4();
    let fg_conn = Uuid::new_v4();
    for (cid, prov, host, tok) in [
        (
            gl_conn,
            "GitLab",
            "https://gitlab.example.test",
            "glpat-sync",
        ),
        (fg_conn, "Forgejo", "https://code.example.test", "fg-sync"),
    ] {
        db.create(
            conn_table,
            map_of(json!({
                "_id": cid.to_string(),
                "projectId": project_id.to_string(),
                "provider": prov,
                "hostUrl": host,
                "accountLogin": "bot",
                "credentials": json!({"token": tok, "username": "bot"}).to_string(),
                "isReachableFromServer": true
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    }

    let gh_repo = Uuid::new_v4();
    let gh_unbound = Uuid::new_v4();
    let gl_repo = Uuid::new_v4();
    let fg_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId", "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId"
           ) VALUES
           ($1, 1, $5, 'gh-ok', 'gh-ok', 'GitHub', 'acme', 'gh-ok', 'main', '4242', NULL, NULL, NULL),
           ($2, 1, $5, 'gh-unb', 'gh-unb', 'GitHub', 'acme', 'gh-unb', 'main', '9999', NULL, NULL, NULL),
           ($3, 1, $5, 'gl-ok', 'gl-ok', 'GitLab', 'acme', 'gl-ok', 'main', NULL, $6, 'https://gitlab.example.test/acme/gl-ok', 'acme/gl-ok'),
           ($4, 1, $5, 'fg-ok', 'fg-ok', 'Forgejo', 'acme', 'fg-ok', 'main', NULL, $7, 'https://code.example.test/acme/fg-ok', NULL)"#,
    )
    .bind(gh_repo)
    .bind(gh_unbound)
    .bind(gl_repo)
    .bind(fg_repo)
    .bind(project_id)
    .bind(gl_conn)
    .bind(fg_conn)
    .execute(&pool)
    .await?;

    for (repo_id, num, head) in [
        (gh_repo, 10, Some("fix-branch")),
        (gh_repo, 11, Some("fix-branch")),
        (gh_unbound, 12, None),
        (gl_repo, 20, Some("gl-head")),
        (gl_repo, 21, Some("gl-fail")),
        (fg_repo, 30, Some("fg-head")),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" (
                   "_id", "version", "projectId", "codeRepositoryId", "title",
                   "pullRequestState", "pullRequestNumber", "headRefName"
               ) VALUES ($1, 1, $2, $3, 'PR', 'open', $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(repo_id)
        .bind(num)
        .bind(head)
        .execute(&pool)
        .await?;
    }

    let gh_app = Arc::new(ephemeral_github_app(&format!("http://{addr}"))?);
    let hosts = CodeHosts::new(
        Arc::clone(&db),
        Arc::new(MockPrSyncHostTransport { fail_pr_number: 21 }),
    );
    let sync = PullRequestSync::new(
        pool.clone(),
        Arc::clone(&db),
        Arc::new(LocalCacheBackend::new(16)),
    )
    .with_github_app(gh_app)
    .with_code_hosts(hosts);

    let report = sync.run(&JobDeadline::none()).await?;
    assert_eq!(report.due, 6);
    assert!(report.failed >= 2, "expected GH 500 + GL fail: {report:?}");
    assert!(
        report.passed_by >= 1,
        "expected unbound GH installation skipped: {report:?}"
    );

    // Sync WITHOUT code_hosts configured exercises the `told_no_code_hosts` path on GitLab/Forgejo PRs,
    // plus a PR without a pullRequestNumber exercises the early PassedBy guard.
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "title", "pullRequestState"
           ) VALUES ($1, 1, $2, $3, 'No Number PR', 'open')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(gl_repo)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "AIAgentTaskPullRequest"
           SET "nextSyncAt" = NULL, "pullRequestState" = 'open'
           WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let sync_no_hosts = PullRequestSync::new(
        pool.clone(),
        Arc::clone(&db),
        Arc::new(LocalCacheBackend::new(16)),
    );
    let no_hosts_report = sync_no_hosts.run(&JobDeadline::none()).await?;
    assert!(no_hosts_report.passed_by >= 1);

    server.abort();
    Ok(())
}
