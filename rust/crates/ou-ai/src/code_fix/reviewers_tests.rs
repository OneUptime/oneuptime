use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use base64::Engine as _;
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockReviewerHostTransport {
    mode: &'static str,
}

#[async_trait]
impl CodeHostTransport for MockReviewerHostTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = request.url.as_str();
        let b64 = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
        if self.mode == "error" {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unavailable,
                "down",
            ));
        }
        if url.contains("/repository/files/") {
            if self.mode == "no_owners" {
                return Ok(CodeHostHttpResponse::new(
                    404,
                    "{}".to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("CODEOWNERS") {
                return Ok(CodeHostHttpResponse::new(
                    200,
                    json!({
                        "encoding": "base64",
                        "content": b64("src/* @alice @botuser\n"),
                        "blob_id": "111",
                        "last_commit_id": "222"
                    })
                    .to_string(),
                    BTreeMap::new(),
                ));
            }
            return Ok(CodeHostHttpResponse::new(
                404,
                "{}".to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/users?username=") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!([{"id": 42, "username": "alice"}]).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/merge_requests/") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({"iid": 7}).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/contents/") {
            if url.contains("CODEOWNERS") {
                return Ok(CodeHostHttpResponse::new(
                    200,
                    json!({"type": "file", "encoding": "base64", "content": b64("src/* @bob\n")})
                        .to_string(),
                    BTreeMap::new(),
                ));
            }
            return Ok(CodeHostHttpResponse::new(
                404,
                "{}".to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/requested_reviewers") {
            return Ok(CodeHostHttpResponse::new(
                201,
                "{}".to_string(),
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
async fn ask_on_code_host_covers_gitlab_forgejo_empty_missing_and_error_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "reviewer-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RevProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rev-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let gl_conn = Uuid::new_v4();
    let fg_conn = Uuid::new_v4();
    let conn_table =
        ou_db_pg::metadata::find_table("CodeRepositoryConnection").ok_or("no connection table")?;
    for (cid, prov, host, tok) in [
        (gl_conn, "GitLab", "https://gitlab.example.com", "glpat-1"),
        (fg_conn, "Forgejo", "https://code.example.com", "fgtok-1"),
    ] {
        let row: Map<String, Value> = json!({
            "_id": cid.to_string(),
            "projectId": project_id.to_string(),
            "provider": prov,
            "hostUrl": host,
            "accountLogin": "botuser",
            "credentials": json!({"token": tok, "username": "botuser"}).to_string(),
            "isReachableFromServer": true,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        service
            .create(conn_table, row, &InteractionProps::root(), Vec::new())
            .await?;
    }

    let gl_repo = Uuid::new_v4();
    let fg_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "organizationName", "repositoryName", "mainBranchName", "repositoryHostedAt", "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId")
           VALUES
               ($1, 1, $3, 'gl-api', 'gl-api', 'acme', 'api', 'main', 'GitLab', $4, 'https://gitlab.example.com/acme/api', 'acme/api'),
               ($2, 1, $3, 'fg-api', 'fg-api', 'acme', 'api', 'main', 'Forgejo', $5, 'https://code.example.com/acme/api', NULL)"#,
    )
    .bind(gl_repo)
    .bind(fg_repo)
    .bind(project_id)
    .bind(gl_conn)
    .bind(fg_conn)
    .execute(&pool)
    .await?;

    // 1. GitLab happy path + empty changed_files + 404 CODEOWNERS + network error
    let mut gl_api = CodeHostConnectionApi::for_repository(
        Arc::clone(&service),
        Arc::new(MockReviewerHostTransport { mode: "ok" }),
        gl_repo,
    )
    .await?
    .ok_or("gl api")?;
    let empty_res = ask_on_code_host(
        &mut gl_api,
        CodeRepositoryType::GitLab,
        NewPullRequest {
            number: 7,
            base_ref_name: "main",
            changed_files: &[],
        },
    )
    .await;
    assert!(empty_res.is_empty());

    let files = vec!["src/app.ts".to_string()];
    let gl_res = ask_on_code_host(
        &mut gl_api,
        CodeRepositoryType::GitLab,
        NewPullRequest {
            number: 7,
            base_ref_name: "main",
            changed_files: &files,
        },
    )
    .await;
    assert_eq!(gl_res.reviewers, vec!["alice".to_string()]);

    let mut gl_err_api = CodeHostConnectionApi::for_repository(
        Arc::clone(&service),
        Arc::new(MockReviewerHostTransport { mode: "error" }),
        gl_repo,
    )
    .await?
    .ok_or("gl err api")?;
    assert!(ask_on_code_host(
        &mut gl_err_api,
        CodeRepositoryType::GitLab,
        NewPullRequest {
            number: 7,
            base_ref_name: "main",
            changed_files: &files,
        },
    )
    .await
    .is_empty());

    // 2. Forgejo happy path
    let mut fg_api = CodeHostConnectionApi::for_repository(
        Arc::clone(&service),
        Arc::new(MockReviewerHostTransport { mode: "ok" }),
        fg_repo,
    )
    .await?
    .ok_or("fg api")?;
    let fg_res = ask_on_code_host(
        &mut fg_api,
        CodeRepositoryType::Forgejo,
        NewPullRequest {
            number: 9,
            base_ref_name: "main",
            changed_files: &files,
        },
    )
    .await;
    assert_eq!(fg_res.reviewers, vec!["bob".to_string()]);

    Ok(())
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

#[tokio::test]
async fn ask_on_github_covers_empty_happy_path_no_owners_and_error_paths() -> TestResult {
    let b64 = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
    let codeowners_body = json!({
        "type": "file",
        "encoding": "base64",
        "content": b64("src/* @alice @acme/backend\n")
    })
    .to_string();

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let router = Router::new()
        .route(
            "/app/installations/{id}/access_tokens",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({"token": "ghs_test_token", "expires_at": "2099-01-01T00:00:00Z"})
                        .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/api/contents/.github/CODEOWNERS",
            get(move || {
                let body = codeowners_body.clone();
                async move { (StatusCode::OK, body) }
            }),
        )
        .route(
            "/repos/acme/api/pulls/{num}/requested_reviewers",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({
                        "requested_reviewers": [{"login": "alice"}],
                        "requested_teams": [{"slug": "backend"}]
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/empty/contents/{*path}",
            get(|| async { (StatusCode::NOT_FOUND, "{}".to_string()) }),
        )
        .route(
            "/repos/acme/err/contents/{*path}",
            get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom".to_string()) }),
        );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let app = ephemeral_github_app(&format!("http://{addr}"))?;
    let repo_ok = ConversationRepository {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "api",
    };

    // Empty changed_files -> immediate default
    assert!(ask_on_github(
        &app,
        repo_ok,
        NewPullRequest {
            number: 11,
            base_ref_name: "main",
            changed_files: &[],
        }
    )
    .await
    .is_empty());

    // Happy path: finds .github/CODEOWNERS and requests @alice & @acme/backend
    let files = vec!["src/billing.ts".to_string()];
    let asked = ask_on_github(
        &app,
        repo_ok,
        NewPullRequest {
            number: 11,
            base_ref_name: "main",
            changed_files: &files,
        },
    )
    .await;
    assert_eq!(asked.reviewers, vec!["alice".to_string()]);
    assert_eq!(asked.team_reviewers, vec!["backend".to_string()]);

    // Unmatched path -> empty reviewers
    let unmatched = vec!["docs/readme.md".to_string()];
    assert!(ask_on_github(
        &app,
        repo_ok,
        NewPullRequest {
            number: 11,
            base_ref_name: "main",
            changed_files: &unmatched,
        }
    )
    .await
    .is_empty());

    // Missing CODEOWNERS (404) & server error (500)
    let repo_empty = ConversationRepository {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "empty",
    };
    assert!(ask_on_github(
        &app,
        repo_empty,
        NewPullRequest {
            number: 12,
            base_ref_name: "main",
            changed_files: &files,
        }
    )
    .await
    .is_empty());

    let repo_err = ConversationRepository {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "err",
    };
    assert!(ask_on_github(
        &app,
        repo_err,
        NewPullRequest {
            number: 13,
            base_ref_name: "main",
            changed_files: &files,
        }
    )
    .await
    .is_empty());

    server.abort();
    // Unreachable token endpoint -> not_asked
    let bad_app = ephemeral_github_app("http://127.0.0.1:1")?;
    assert!(ask_on_github(
        &bad_app,
        repo_ok,
        NewPullRequest {
            number: 14,
            base_ref_name: "main",
            changed_files: &files,
        }
    )
    .await
    .is_empty());

    Ok(())
}
