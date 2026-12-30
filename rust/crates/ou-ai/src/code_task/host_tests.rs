use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::{NotRead, RepositoryReaders};
use crate::change_code::CodeToolRepository;
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_task::access::Repository;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockHostFileTransport;

#[async_trait]
impl CodeHostTransport for MockHostFileTransport {
    async fn send(
        &self,
        req: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = req.url.as_str();
        if url.contains("/repository/tree") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!([{"path": "src/lib.rs", "type": "blob"}]).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/repository/branches/main") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({"name": "main"}).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/repository/branches") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!([{"name": "main"}, {"name": "main-fix"}]).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("ref=deadbeef") {
            return Ok(CodeHostHttpResponse::new(
                404,
                r#"{"message":"not found"}"#.to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/repository/files/") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({
                    "encoding": "base64",
                    "content": base64::engine::general_purpose::STANDARD.encode("fn main() {}"),
                    "blob_id": "111",
                    "last_commit_id": "222"
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            "{}".to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn repository_readers_covers_tree_file_commit_fallback_branches_and_errors() -> TestResult {
    assert_eq!(NotRead("boom".to_string()).to_string(), "boom");

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CTH', $2)"#,
    )
    .bind(project_id)
    .bind(format!("cth-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepositoryConnection"
             ("_id", "version", "projectId", "provider", "hostUrl", "accountLogin", "credentials", "isReachableFromServer")
           VALUES ($1, 1, $2, 'GitLab', 'https://gl.test', 'bot', $3, true)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(json!({"token": "tok-1", "username": "bot"}).to_string())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
             ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
              "organizationName", "repositoryName", "gitLabProjectId", "codeRepositoryConnectionId")
           VALUES ($1, 1, $2, 'svc', $3, 'GitLab', 'acme', 'svc', '55', $4)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("cthsvc-{suffix}"))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));

    // Without code_hosts -> error
    let empty_readers = RepositoryReaders::new(db.clone());
    assert!(format!("{empty_readers:?}").contains("RepositoryReaders"));
    assert!(empty_readers.github_app().is_none());
    assert!(empty_readers.code_hosts().is_none());
    let _ = empty_readers.service();

    let tool_repo = CodeToolRepository {
        id: repo_id,
        name: Some("svc".to_string()),
        hosted_at: CodeRepositoryType::GitLab,
        organization_name: Some("acme".to_string()),
        repository_name: Some("svc".to_string()),
        main_branch_name: Some("main".to_string()),
        description: None,
        repository_url: None,
        github_app_installation_id: None,
    };
    assert!(empty_readers
        .code_tree(project_id, &tool_repo)
        .await
        .is_err());

    // GitHub repo without github_app -> error
    let gh_repo = Repository {
        id: Uuid::new_v4(),
        repository_hosted_at: Some("GitHub".to_string()),
        ..Repository::default()
    };
    assert!(empty_readers.reader(project_id, &gh_repo).await.is_err());

    // With code_hosts: code_tree (cached on second call), code_file with commit fallback + direct commit hit,
    // branch_names, has_branch
    let readers = RepositoryReaders::new(db.clone())
        .with_code_hosts(CodeHosts::new(db, Arc::new(MockHostFileTransport)));
    assert!(readers.code_hosts().is_some());

    let tree1 = readers
        .code_tree(project_id, &tool_repo)
        .await
        .map_err(|e| format!("tree1: {e}"))?;
    assert_eq!(tree1.len(), 1);
    let tree2 = readers
        .code_tree(project_id, &tool_repo)
        .await
        .map_err(|e| format!("tree2: {e}"))?;
    assert_eq!(tree2.len(), 1);

    // Commit SHA 404 falls back to branch "main"
    let file_fallback = readers
        .code_file(
            project_id,
            &tool_repo,
            "main",
            "src/lib.rs",
            Some("deadbeef"),
        )
        .await
        .map_err(|e| format!("fallback: {e}"))?
        .ok_or("missing file")?;
    assert_eq!(file_fallback.reference, "main");
    assert_eq!(file_fallback.content, "fn main() {}");

    // Direct commit SHA hit
    let file_commit = readers
        .code_file(
            project_id,
            &tool_repo,
            "main",
            "src/lib.rs",
            Some("goodsha"),
        )
        .await
        .map_err(|e| format!("commit: {e}"))?
        .ok_or("missing file")?;
    assert_eq!(file_commit.reference, "goodsha");

    // HostReader::branch_names and has_branch
    let repo_row = Repository {
        id: repo_id,
        repository_hosted_at: Some("GitLab".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("svc".to_string()),
        ..Repository::default()
    };
    let mut reader = readers
        .reader(project_id, &repo_row)
        .await
        .map_err(|e| e.to_string())?;
    let branches = reader
        .branch_names("main", 10)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(branches.names.len(), 2);
    assert!(reader.has_branch("main").await.map_err(|e| e.to_string())?);
    Ok(())
}
