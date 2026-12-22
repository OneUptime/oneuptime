use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::{
    pull_request_closed_message, pull_request_not_found_message, repository_not_connected_message,
    AskRefused, AskedRepository, ProductionReviewAsk,
};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::production_review::host::ProductionReviewHosts;
use crate::production_review::poller::ProductionReviewPoller;
use crate::production_review::queue::ProductionReviewQueue;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockPrTransport {
    mode: &'static str,
}

#[async_trait]
impl CodeHostTransport for MockPrTransport {
    async fn send(
        &self,
        req: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = req.url.as_str();
        if self.mode == "not_found" {
            return Ok(CodeHostHttpResponse::new(
                404,
                r#"{"message":"not found"}"#.to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/members/all/") || url.contains("/collaborators/") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({ "access_level": 40, "permission": "write" }).to_string(),
                BTreeMap::new(),
            ));
        }
        let state = if self.mode == "closed" {
            "closed"
        } else {
            "opened"
        };
        let body = json!({
            "iid": 7,
            "title": "Fix race",
            "state": state,
            "draft": false,
            "web_url": "https://gitlab.example/acme/app/-/merge_requests/7",
            "author": { "id": 11, "username": "alice" },
            "sha": "abcdef1234567890",
            "source_branch": "fix-race",
            "target_branch": "main",
            "source_project_id": 99,
            "target_project_id": 99,
            "changes_count": "2",
            "updated_at": "2026-06-01T00:00:00Z",
            "labels": []
        });
        Ok(CodeHostHttpResponse::new(
            200,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

#[test]
fn ask_refused_and_messages_cover_all_providers() {
    assert!(pull_request_closed_message("merge request").contains("closed"));
    for provider in [
        CodeRepositoryType::GitHub,
        CodeRepositoryType::GitLab,
        CodeRepositoryType::Forgejo,
        CodeRepositoryType::Git,
    ] {
        assert!(!repository_not_connected_message(provider).is_empty());
        assert!(!pull_request_not_found_message(provider, 12).is_empty());
    }
    let bad = AskRefused::BadData("oops".to_string());
    assert_eq!(bad.to_string(), "oops");
    let from_db: AskRefused = DbError::Database("db".to_string()).into();
    assert!(matches!(from_db, AskRefused::Failed(_)));
    let from_sqlx: AskRefused = sqlx::Error::RowNotFound.into();
    assert!(matches!(from_sqlx, AskRefused::Failed(_)));
}

#[tokio::test]
async fn production_review_ask_covers_git_github_unconnected_closed_not_found_and_open_gitlab(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'PR Ask', $2)"#,
    )
    .bind(project_id)
    .bind(format!("prask-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepositoryConnection"
             ("_id", "version", "projectId", "provider", "hostUrl", "accountLogin", "credentials", "isReachableFromServer")
           VALUES ($1, 1, $2, 'GitLab', 'https://gitlab.example', 'oneuptime-bot', $3, true)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(json!({"token": "glpat-123", "username": "oneuptime-bot"}).to_string())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
             ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
              "organizationName", "repositoryName", "gitLabProjectId", "codeRepositoryConnectionId")
           VALUES ($1, 1, $2, 'app', $3, 'GitLab', 'acme', 'app', '99', $4)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("app-{suffix}"))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(32));
    let queue = ProductionReviewQueue::new(pool.clone(), Semaphore::in_process());

    let mk_ask = |mode: &'static str| {
        let hosts = ProductionReviewHosts::new(db.clone()).with_code_hosts(CodeHosts::new(
            db.clone(),
            Arc::new(MockPrTransport { mode }),
        ));
        let poller =
            ProductionReviewPoller::new(pool.clone(), hosts.clone(), queue.clone(), cache.clone());
        ProductionReviewAsk::new(db.clone(), hosts, queue.clone(), None, poller)
    };

    let ask_open = mk_ask("open");
    let _q = ask_open.queue();

    // 1. Plain Git repo -> refused (no PRs)
    let git_repo = AskedRepository {
        id: Uuid::new_v4(),
        provider: CodeRepositoryType::Git,
        github_app_installation_id: None,
        organization_name: None,
        repository_name: None,
    };
    assert!(matches!(
        ask_open.ask(project_id, &git_repo, 1, None).await,
        Err(AskRefused::BadData(_))
    ));

    // 2. GitHub repo not bound -> refused
    let gh_repo = AskedRepository {
        id: Uuid::new_v4(),
        provider: CodeRepositoryType::GitHub,
        github_app_installation_id: Some("999".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("web".to_string()),
    };
    assert!(matches!(
        ask_open.ask(project_id, &gh_repo, 1, None).await,
        Err(AskRefused::BadData(_))
    ));

    // 3. Unconnected GitLab repo -> refused
    let missing_gl = AskedRepository {
        id: Uuid::new_v4(),
        provider: CodeRepositoryType::GitLab,
        github_app_installation_id: None,
        organization_name: Some("acme".to_string()),
        repository_name: Some("missing".to_string()),
    };
    assert!(matches!(
        ask_open.ask(project_id, &missing_gl, 7, None).await,
        Err(AskRefused::BadData(_))
    ));

    // 4. Connected GitLab repo: 404 -> BadData, closed -> BadData, open -> queues ReviewRun!
    let gl_repo = AskedRepository {
        id: repo_id,
        provider: CodeRepositoryType::GitLab,
        github_app_installation_id: None,
        organization_name: Some("acme".to_string()),
        repository_name: Some("app".to_string()),
    };
    assert!(matches!(
        mk_ask("not_found").ask(project_id, &gl_repo, 7, None).await,
        Err(AskRefused::BadData(_))
    ));
    assert!(matches!(
        mk_ask("closed").ask(project_id, &gl_repo, 7, None).await,
        Err(AskRefused::BadData(_))
    ));
    let queued = ask_open
        .ask(project_id, &gl_repo, 7, None)
        .await
        .map_err(|e| format!("ask open: {e}"))?;
    assert_eq!(queued.project_id, project_id);
    Ok(())
}
