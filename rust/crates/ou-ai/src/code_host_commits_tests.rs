use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::{CodeHostCommitReader, ConnectionCommitReader};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::suspect_commits::CommitReader;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockCommitTransport;

#[async_trait]
impl CodeHostTransport for MockCommitTransport {
    async fn send(
        &self,
        req: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = req.url.as_str();
        if url.contains("/repository/compare") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({
                    "commits": [{
                        "id": "aaa1111", "message": "fix bug", "author_name": "Ada",
                        "author_email": "ada@test", "committed_date": "2026-06-01T00:00:00Z",
                        "web_url": "https://gl.test/c/aaa1111"
                    }],
                    "diffs": [{ "new_path": "src/a.rs", "old_path": "src/a.rs", "diff": "@@ -1 +1 @@\n-x\n+y" }]
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/merge_requests") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!([{
                    "iid": 4, "title": "Fix PR", "web_url": "https://gl.test/mr/4",
                    "author": {"username": "ada"}, "merged_at": "2026-06-01T01:00:00Z"
                }])
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/diff") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!([{ "new_path": "src/a.rs", "old_path": "src/a.rs", "diff": "@@ -1 +1 @@\n-x\n+y" }])
                    .to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/repository/commits?") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!([{
                    "id": "aaa1111", "message": "fix bug", "author_name": "Ada",
                    "author_email": "ada@test", "committed_date": "2026-06-01T00:00:00Z",
                    "web_url": "https://gl.test/c/aaa1111"
                }])
                .to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            json!({
                "id": "aaa1111", "message": "fix bug", "author_name": "Ada",
                "author_email": "ada@test", "committed_date": "2026-06-01T00:00:00Z",
                "web_url": "https://gl.test/c/aaa1111"
            })
            .to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn connection_commit_reader_covers_commit_reader_and_code_host_commit_reader() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CHC', $2)"#,
    )
    .bind(project_id)
    .bind(format!("chc-{suffix}"))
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
           VALUES ($1, 1, $2, 'svc', $3, 'GitLab', 'acme', 'svc', '77', $4)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("svc-{suffix}"))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    let hosts = CodeHosts::new(db, Arc::new(MockCommitTransport));
    let api = hosts.reader(repo_id).await?.ok_or("missing api")?;
    let reader = ConnectionCommitReader::new(api);
    assert_eq!(reader.provider(), CodeRepositoryType::GitLab);
    assert!(reader.lists_commits_of_file());
    assert!(reader.reads_patches());

    let range = CommitReader::compare(&reader, "base", "head")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(range.commits.len(), 1);
    let (sum, files) = CommitReader::commit(&reader, "aaa1111")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(sum.sha, "aaa1111");
    assert_eq!(files.len(), 1);
    let prs = CommitReader::pull_requests_of_commit(&reader, "aaa1111")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(prs.len(), 1);
    let file_commits = CommitReader::commits_of_file(&reader, "src/a.rs", Some("main"), 5)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(file_commits.len(), 1);
    let (_, patched) = CommitReader::commit_with_patches(&reader, "aaa1111")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(patched.len(), 1);

    // CodeHostCommitReader trait methods
    let ch_range = CodeHostCommitReader::compare_range(&reader, "base", "head")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ch_range.commits.len(), 1);
    let (_, ch_files) = CodeHostCommitReader::commit_and_files(&reader, "aaa1111")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ch_files.len(), 1);
    let ch_prs = CodeHostCommitReader::pull_requests_for_commit(&reader, "aaa1111")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ch_prs.len(), 1);
    Ok(())
}
