use std::sync::Arc;

use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use base64::Engine as _;
use ou_cache::LocalCacheBackend;
use ou_code_host::github::app::GitHubApp;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use tokio::net::TcpListener;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn ephemeral_github_app(base: &str) -> Result<GitHubApp, Box<dyn std::error::Error>> {
    let key = KeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
    let der = key.as_der().map_err(|_| "rsa pkcs8 failed")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    Ok(GitHubApp::new("10001", pem).with_api_base(base))
}

#[tokio::test]
async fn github_webhooks_cover_app_slug_comments_issues_prs_and_checks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let router = Router::new()
        .route(
            "/app",
            get(|| async { (StatusCode::OK, json!({"slug": "oneuptime-app"}).to_string()) }),
        )
        .route(
            "/app/installations/4242/access_tokens",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({"token": "ghs_wh_tok", "expires_at": "2099-01-01T00:00:00Z"})
                        .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/collaborators/alice/permission",
            get(|| async { (StatusCode::OK, json!({"permission": "write"}).to_string()) }),
        )
        .route(
            "/repos/acme/web/pulls/15",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "number": 15,
                        "title": "Fix header",
                        "state": "closed",
                        "html_url": "https://github.com/acme/web/pull/15",
                        "head": {"ref": "fix-15", "sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "repo": {"full_name": "acme/web"}},
                        "base": {"ref": "main", "repo": {"full_name": "acme/web"}},
                        "user": {"login": "alice"}
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/pulls/16",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "number": 16,
                        "title": "Fork PR",
                        "state": "open",
                        "html_url": "https://github.com/acme/web/pull/16",
                        "head": {"ref": "fork-16", "sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "repo": {"full_name": "outsider/web"}},
                        "base": {"ref": "main", "repo": {"full_name": "acme/web"}},
                        "user": {"login": "alice"}
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/issues/{num}/comments",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({"id": 9001, "html_url": "https://github.com/acme/web/issues/15#issuecomment-9001"})
                        .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/issues/comments/{id}/reactions",
            post(|| async { (StatusCode::CREATED, json!({"id": 1}).to_string()) }),
        );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let project_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "gitHubAppInstallationId")
           VALUES ($1, 1, 'GHWh', $2, TRUE, '4242')"#,
    )
    .bind(project_id)
    .bind(format!("ghwh-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId", "isGitHubCommandsEnabled"
           ) VALUES ($1, 1, $2, 'web', 'web', 'GitHub', 'acme', 'web', 'main', '4242', TRUE)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let app = Arc::new(ephemeral_github_app(&format!("http://{addr}"))?);
    let cache = Arc::new(LocalCacheBackend::new(256));
    let webhooks = CodeWebhooks::new(
        pool.clone(),
        Arc::clone(&db),
        cache.clone(),
        "https://dash.example.com",
    )
    .with_github_app(Arc::clone(&app), Some("OneUptime".to_string()));
    assert!(format!("{webhooks:?}").contains("CodeWebhooks"));

    // 1. app_slug reads from mock GitHub API & caches it
    assert_eq!(webhooks.app_slug().await.as_deref(), Some("oneuptime-app"));
    assert_eq!(
        read_app_slug(app.as_ref(), cache.as_ref(), Some("OneUptime"))
            .await
            .as_deref(),
        Some("oneuptime-app")
    );

    // 2. Non-interactive event, check_run & workflow_run without ci_repairs, check_suite
    assert!(
        !webhooks
            .handle_github_event("star", Some("del-1"), &json!({}))
            .await?
            .handled
    );
    assert_eq!(
        webhooks
            .handle_github_event("check_run", Some("del-2"), &json!({}))
            .await?
            .outcome,
        "ci-repair-not-configured"
    );
    assert_eq!(
        webhooks
            .handle_github_event("workflow_run", Some("del-3"), &json!({}))
            .await?
            .outcome,
        "ci-repair-not-configured"
    );
    let _ = webhooks
        .handle_github_event(
            "check_suite",
            Some("del-4"),
            &json!({
                "action": "completed",
                "installation": {"id": 4242},
                "repository": {"full_name": "acme/web", "name": "web", "owner": {"login": "acme"}},
                "check_suite": {"head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "conclusion": "success"}
            }),
        )
        .await?;

    // 3. issue_comment: bot ignored, @oneuptime-app help, cancel, review on closed PR #15, revise on fork PR #16, production review not served
    let comment_payload = |sender: &str, body: &str, num: i64, is_pr: bool| {
        let mut issue = json!({
            "number": num,
            "title": "Test",
            "html_url": format!("https://github.com/acme/web/issues/{num}")
        });
        if is_pr {
            issue["pull_request"] = json!({"url": "https://api.github.com/..."});
        }
        json!({
            "action": "created",
            "installation": {"id": 4242},
            "repository": {"full_name": "acme/web", "name": "web", "owner": {"login": "acme"}},
            "sender": {"login": sender, "type": if sender.ends_with("[bot]") { "Bot" } else { "User" }},
            "comment": {"id": 500 + num, "body": body, "html_url": "https://github.com/acme/web/issues/15#comment-500"},
            "issue": issue
        })
    };

    assert!(
        !webhooks
            .handle_github_event(
                "issue_comment",
                Some("del-bot"),
                &comment_payload("dependabot[bot]", "@oneuptime-app review", 15, true),
            )
            .await?
            .handled
    );
    for (body, num, is_pr, del) in [
        ("@oneuptime-app help", 15, true, "del-help"),
        ("@oneuptime-app cancel", 15, true, "del-cancel"),
        ("@oneuptime-app review", 15, true, "del-closed"),
        ("@oneuptime-app revise tighten types", 16, true, "del-fork"),
        ("@oneuptime-app production review", 16, true, "del-prodrev"),
        ("@oneuptime-app implement add retry", 17, false, "del-impl"),
    ] {
        let out = webhooks
            .handle_github_event(
                "issue_comment",
                Some(del),
                &comment_payload("alice", body, num, is_pr),
            )
            .await?;
        assert!(out.handled, "expected handled for {body}: {out:?}");
    }

    // 4. issues (labeled with default trigger label) & pull_request (closed / synchronize)
    let _ = webhooks
        .handle_github_event(
            "issues",
            Some("del-iss"),
            &json!({
                "action": "labeled",
                "installation": {"id": 4242},
                "repository": {"full_name": "acme/web", "name": "web", "owner": {"login": "acme"}},
                "sender": {"login": "alice", "type": "User"},
                "label": {"name": DEFAULT_GITHUB_TRIGGER_LABEL},
                "issue": {
                    "number": 22,
                    "title": "Fix bug",
                    "body": "Details",
                    "html_url": "https://github.com/acme/web/issues/22"
                }
            }),
        )
        .await?;
    for action in ["closed", "synchronize"] {
        let _ = webhooks
            .handle_github_event(
                "pull_request",
                Some("del-pr"),
                &json!({
                    "action": action,
                    "installation": {"id": 4242},
                    "repository": {"full_name": "acme/web", "name": "web", "owner": {"login": "acme"}},
                    "sender": {"login": "alice", "type": "User"},
                    "pull_request": {
                        "number": 15,
                        "state": if action == "closed" { "closed" } else { "open" },
                        "merged": action == "closed",
                        "merge_commit_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "head": {"ref": "fix-15", "sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}
                    }
                }),
            )
            .await?;
    }

    server.abort();
    Ok(())
}
