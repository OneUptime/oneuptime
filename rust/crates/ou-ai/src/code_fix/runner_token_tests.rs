use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_code_host::connections::CodeRepositoryConnectionCredentials;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::code_fix::pull_request_opener::CodeHosts;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[derive(Debug)]
struct StubTokenTransport {
    status: u16,
}

#[async_trait]
impl CodeHostTransport for StubTokenTransport {
    async fn send(
        &self,
        _request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if self.status >= 400 {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unauthorized,
                "401 unauthorized",
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            "001e# service=git-upload-pack\n0000".to_string(),
            BTreeMap::from([(
                "content-type".to_string(),
                "application/x-git-upload-pack-advertisement".to_string(),
            )]),
        ))
    }
}

#[tokio::test]
async fn runner_token_helpers_cover_gitlab_message_and_git_and_github_check_token() -> TestResult {
    let msg = gitlab_token_unavailable_message("rate limited");
    assert!(msg.contains("rate limited"));
    assert!(msg.contains("GitLab"));

    let creds = CodeRepositoryConnectionCredentials {
        username: "git".to_string(),
        token: "tok-123".to_string(),
    };

    // GitHub -> immediate Ok(())
    check_token(
        CodeRepositoryType::GitHub,
        "https://github.com",
        "https://github.com/acme/api.git",
        &creds,
        Arc::new(StubTokenTransport { status: 200 }),
    )
    .await?;

    // Plain Git -> calls GitSmartHttp::get_refs() (both Ok and 401 Err)
    check_token(
        CodeRepositoryType::Git,
        "https://git.example.test",
        "https://git.example.test/acme/api.git",
        &creds,
        Arc::new(StubTokenTransport { status: 200 }),
    )
    .await?;
    let err = check_token(
        CodeRepositoryType::Git,
        "https://git.example.test",
        "https://git.example.test/acme/api.git",
        &creds,
        Arc::new(StubTokenTransport { status: 401 }),
    )
    .await;
    assert!(err.is_err());

    Ok(())
}

#[derive(Debug)]
struct MockDecisionTransport {
    account_status: u16,
    mint_status: u16,
}

#[async_trait]
impl CodeHostTransport for MockDecisionTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = request.url.as_str();
        if url.contains("/access_tokens") {
            if self.mint_status == 401 {
                return Err(CodeHostHttpError::new(
                    CodeHostHttpErrorKind::Unauthorized,
                    "401 revoked",
                ));
            }
            if self.mint_status == 403 {
                return Ok(CodeHostHttpResponse::new(
                    403,
                    json!({"message": "403 Forbidden"}).to_string(),
                    BTreeMap::new(),
                ));
            }
            if self.mint_status == 503 {
                return Err(CodeHostHttpError::new(
                    CodeHostHttpErrorKind::Unavailable,
                    "503 unavailable",
                ));
            }
            return Ok(CodeHostHttpResponse::new(
                201,
                json!({
                    "id": 99,
                    "name": "ou-run",
                    "token": "glpat-minted-short",
                    "expires_at": "2099-01-02"
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if self.account_status == 401 {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unauthorized,
                "401 bad token",
            ));
        }
        if self.account_status == 503 {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unavailable,
                "503 temp",
            ));
        }
        if url.contains("info/refs") {
            return Ok(CodeHostHttpResponse::new(
                200,
                "001e# service=git-upload-pack\n0000".to_string(),
                BTreeMap::from([(
                    "content-type".to_string(),
                    "application/x-git-upload-pack-advertisement".to_string(),
                )]),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            json!({"username": "bot", "login": "bot"}).to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn decide_runner_token_covers_gitlab_minting_forgejo_git_and_all_refusals() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "runner-tok-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let worker_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RTProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rt-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'CodeFix', 'Running')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let conn_table = find_table("CodeRepositoryConnection").ok_or("no conn table")?;
    let gl_conn = Uuid::new_v4();
    let gl_priv_conn = Uuid::new_v4();
    let fg_conn = Uuid::new_v4();
    let git_conn = Uuid::new_v4();
    for (cid, prov, host, reachable) in [
        (gl_conn, "GitLab", "https://gitlab.example.test", true),
        (
            gl_priv_conn,
            "GitLab",
            "https://gitlab.internal.test",
            false,
        ),
        (fg_conn, "Forgejo", "https://code.example.test", true),
        (git_conn, "Git", "https://git.example.test", true),
    ] {
        db.create(
            conn_table,
            map_of(json!({
                "_id": cid.to_string(),
                "projectId": project_id.to_string(),
                "provider": prov,
                "hostUrl": host,
                "accountLogin": "bot",
                "credentials": json!({"token": "tok-live", "username": "bot"}).to_string(),
                "isReachableFromServer": reachable
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    }

    let gl_repo = Uuid::new_v4();
    let gl_priv_repo = Uuid::new_v4();
    let fg_repo = Uuid::new_v4();
    let git_repo = Uuid::new_v4();
    let no_conn_repo = Uuid::new_v4();
    for (rid, name, host, conn, url, gl_pid) in [
        (
            gl_repo,
            "gl",
            "GitLab",
            Some(gl_conn),
            "https://gitlab.example.test/acme/gl",
            Some("42"),
        ),
        (
            gl_priv_repo,
            "glp",
            "GitLab",
            Some(gl_priv_conn),
            "https://gitlab.internal.test/acme/glp",
            Some("43"),
        ),
        (
            fg_repo,
            "fg",
            "Forgejo",
            Some(fg_conn),
            "https://code.example.test/acme/fg",
            None,
        ),
        (
            git_repo,
            "gitr",
            "Git",
            Some(git_conn),
            "https://git.example.test/acme/gitr.git",
            None,
        ),
        (no_conn_repo, "nc", "GitLab", None, "", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" (
                   "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
                   "organizationName", "repositoryName", "mainBranchName",
                   "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId"
               ) VALUES ($1, 1, $2, $3, $3, $4, 'acme', $3, 'main', $5, $6, $7)"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(name)
        .bind(host)
        .bind(conn)
        .bind(url)
        .bind(gl_pid)
        .execute(&pool)
        .await?;
    }

    let hosts_ok = CodeHosts::new(
        Arc::clone(&db),
        Arc::new(MockDecisionTransport {
            account_status: 200,
            mint_status: 201,
        }),
    );
    let base_req = |repository_id: Uuid| RunnerTokenRequest {
        repository_id,
        worker_id: Some(worker_id),
        is_global_runner: false,
        keeps_connection_tokens_off_global_runners: false,
        supported_code_hosts: vec![
            CodeRepositoryType::GitHub,
            CodeRepositoryType::GitLab,
            CodeRepositoryType::Forgejo,
            CodeRepositoryType::Git,
        ],
        opens_pull_requests_through_server: true,
        run_id: Some(run_id),
        now,
    };

    // 1. Missing repo, no connection, unsupported host, keeps_off Forgejo, keeps_off GitLab without run_id, private repo + global runner
    assert!(matches!(
        hosts_ok
            .decide_runner_token(&base_req(Uuid::new_v4()))
            .await?,
        RunnerTokenDecision::Refusal(_)
    ));
    assert!(matches!(
        hosts_ok
            .decide_runner_token(&base_req(no_conn_repo))
            .await?,
        RunnerTokenDecision::Refusal(_)
    ));
    let mut unsup = base_req(fg_repo);
    unsup.supported_code_hosts = vec![CodeRepositoryType::GitHub];
    assert!(matches!(
        hosts_ok.decide_runner_token(&unsup).await?,
        RunnerTokenDecision::Refusal(_)
    ));
    let mut kept_fg = base_req(fg_repo);
    kept_fg.is_global_runner = true;
    kept_fg.keeps_connection_tokens_off_global_runners = true;
    assert!(matches!(
        hosts_ok.decide_runner_token(&kept_fg).await?,
        RunnerTokenDecision::Refusal(_)
    ));
    let mut kept_gl_old = base_req(gl_repo);
    kept_gl_old.is_global_runner = true;
    kept_gl_old.keeps_connection_tokens_off_global_runners = true;
    kept_gl_old.run_id = None;
    assert!(matches!(
        hosts_ok.decide_runner_token(&kept_gl_old).await?,
        RunnerTokenDecision::Refusal(_)
    ));
    let mut priv_global = base_req(gl_priv_repo);
    priv_global.is_global_runner = true;
    assert!(matches!(
        hosts_ok.decide_runner_token(&priv_global).await?,
        RunnerTokenDecision::Refusal(_)
    ));

    // 2. Grants: GitLab minted (201), Forgejo, plain Git
    let gl_grant = hosts_ok.decide_runner_token(&base_req(gl_repo)).await?;
    assert!(matches!(
        gl_grant,
        RunnerTokenDecision::Grant(g) if g.is_minted_for_run && g.token == "glpat-minted-short"
    ));
    assert!(matches!(
        hosts_ok.decide_runner_token(&base_req(fg_repo)).await?,
        RunnerTokenDecision::Grant(_)
    ));
    assert!(matches!(
        hosts_ok.decide_runner_token(&base_req(git_repo)).await?,
        RunnerTokenDecision::Grant(_)
    ));

    // 3. Minting 403 / 503 with keeps_off -> Refusal; without keeps_off -> falls back to connection token; account 503 -> continues!
    for mint_status in [403, 503] {
        let hosts_m = CodeHosts::new(
            Arc::clone(&db),
            Arc::new(MockDecisionTransport {
                account_status: 503,
                mint_status,
            }),
        );
        let mut req_k = base_req(gl_repo);
        req_k.is_global_runner = true;
        req_k.keeps_connection_tokens_off_global_runners = true;
        assert!(matches!(
            hosts_m.decide_runner_token(&req_k).await?,
            RunnerTokenDecision::Refusal(_)
        ));
        assert!(matches!(
            hosts_m.decide_runner_token(&base_req(gl_repo)).await?,
            RunnerTokenDecision::Grant(g) if !g.is_minted_for_run
        ));
    }

    // 4. Account 401 credential refusal -> marks connection refused & returns Refusal
    let hosts_401 = CodeHosts::new(
        Arc::clone(&db),
        Arc::new(MockDecisionTransport {
            account_status: 401,
            mint_status: 401,
        }),
    );
    assert!(matches!(
        hosts_401.decide_runner_token(&base_req(fg_repo)).await?,
        RunnerTokenDecision::Refusal(_)
    ));

    Ok(())
}
