use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_code_host::github::app::replies::{GitHubRefusal, ReplyError};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_code_host::hosts::types::{
    CodeHostChangedFiles, CodeHostComment, CodeHostDiffRefs, CodeHostLineComment,
    CodeHostPullRequestDetails,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::{
    is_bot_login, AuthorWriteAccess, ConnectionReviewHost, LineSuggestion, LineSuggestionFormat,
    PolledReviewHost, ProductionReviewHost, ProductionReviewHosts, ReviewHostError,
    ReviewHostErrorKind,
};
use crate::code_fix::pull_request_opener::CodeHosts;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockHostTransport {
    kind: &'static str,
    fail_edit: bool,
}

#[async_trait]
impl CodeHostTransport for MockHostTransport {
    async fn send(
        &self,
        req: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = req.url.as_str();
        let method = req.method;
        if self.kind == "gitlab" {
            if url.contains("/notes/") && method == CodeHostHttpMethod::Put && self.fail_edit {
                return Ok(CodeHostHttpResponse::new(
                    404,
                    r#"{"message":"gone"}"#.to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("/notes") {
                return Ok(CodeHostHttpResponse::new(
                    201,
                    json!({"id": 55}).to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("/statuses/") {
                return Ok(CodeHostHttpResponse::new(
                    201,
                    json!({"id": 1}).to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("/discussions") {
                return Ok(CodeHostHttpResponse::new(
                    201,
                    json!({"id": "d1", "notes": [{"type": "DiffNote", "position": {"new_line": 10}}]}).to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("/members/all/") {
                return Ok(CodeHostHttpResponse::new(
                    200,
                    json!({"access_level": 30}).to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("/merge_requests?") {
                return Ok(CodeHostHttpResponse::new(
                    200,
                    "[]".to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("/diffs") {
                return Ok(CodeHostHttpResponse::new(
                    200,
                    json!([{"new_path": "a.rs", "old_path": "a.rs", "diff": "@@ -1 +1 @@\n-a\n+b"}]).to_string(),
                    BTreeMap::new(),
                ));
            }
            if url.contains("/merge_requests/1") {
                return Ok(CodeHostHttpResponse::new(
                    200,
                    json!({
                        "iid": 1, "title": "MR", "state": "opened", "draft": false,
                        "web_url": "https://gl.test/a/b/-/merge_requests/1",
                        "author": {"id": 9, "username": "dev"},
                        "sha": "1111111", "source_branch": "f", "target_branch": "main",
                        "source_project_id": 10, "target_project_id": 10,
                        "changes_count": "1", "updated_at": "2026-06-01T00:00:00Z"
                    })
                    .to_string(),
                    BTreeMap::new(),
                ));
            }
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({"visibility": "private"}).to_string(),
                BTreeMap::new(),
            ));
        }
        // Forgejo
        if url.contains("/version") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({"version": "18.0.0"}).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/reviews") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({"id": 77}).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/statuses/") {
            return Ok(CodeHostHttpResponse::new(
                201,
                json!({"id": 1}).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/issues/comments/") && method == CodeHostHttpMethod::Patch {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({"id": 12, "html_url": "https://fj.test/c/12"}).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/collaborators/") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({"permission": "write"}).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.contains("/pulls?") {
            return Ok(CodeHostHttpResponse::new(
                200,
                "[]".to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            json!({"private": false}).to_string(),
            BTreeMap::new(),
        ))
    }
}

#[test]
fn review_host_error_conversions_and_bot_detection_cover_all_branches() {
    for (status, expected) in [
        (401, ReviewHostErrorKind::Unauthorized),
        (403, ReviewHostErrorKind::Forbidden),
        (404, ReviewHostErrorKind::NotFound),
        (500, ReviewHostErrorKind::Other),
    ] {
        let e = ReviewHostError::from(ReplyError::Refused(GitHubRefusal {
            status,
            message: "err".to_string(),
            ..Default::default()
        }));
        assert_eq!(e.kind, expected);
    }
    assert_eq!(
        ReviewHostError::from(ReplyError::InstallationNotFound).kind,
        ReviewHostErrorKind::Other
    );

    assert!(!is_bot_login(None));
    assert!(!is_bot_login(Some("   ")));
    assert!(is_bot_login(Some("dependabot[bot]")));
    assert!(is_bot_login(Some("release-bot")));
    assert!(is_bot_login(Some("deploy_bot")));
    assert!(is_bot_login(Some("project_42_bot_1a2b")));
    assert!(is_bot_login(Some("group_99_bot_abcd")));
    assert!(!is_bot_login(Some("project_abc_bot_123")));
    assert!(!is_bot_login(Some("alice")));
}

#[tokio::test]
async fn connection_review_host_covers_gitlab_and_forgejo_comment_status_suggestions_and_polling(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let gl_conn = Uuid::new_v4();
    let gl_repo = Uuid::new_v4();
    let fj_conn = Uuid::new_v4();
    let fj_repo = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RH', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rh-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepositoryConnection"
             ("_id", "version", "projectId", "provider", "hostUrl", "accountLogin", "credentials", "isReachableFromServer")
           VALUES
             ($1, 1, $3, 'GitLab', 'https://gl.test', 'bot', $4, true),
             ($2, 1, $3, 'Forgejo', 'https://fj.test', 'bot', $4, true)"#,
    )
    .bind(gl_conn)
    .bind(fj_conn)
    .bind(project_id)
    .bind(json!({"token": "tok-1", "username": "bot"}).to_string())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
             ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
              "organizationName", "repositoryName", "gitLabProjectId", "codeRepositoryConnectionId")
           VALUES
             ($1, 1, $3, 'gl', $4, 'GitLab', 'acme', 'gl', '10', $6),
             ($2, 1, $3, 'fj', $5, 'Forgejo', 'acme', 'fj', NULL, $7)"#,
    )
    .bind(gl_repo)
    .bind(fj_repo)
    .bind(project_id)
    .bind(format!("gl-{suffix}"))
    .bind(format!("fj-{suffix}"))
    .bind(gl_conn)
    .bind(fj_conn)
    .execute(&pool)
    .await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    // GitLab host
    let gl_hosts = ProductionReviewHosts::new(db.clone()).with_code_hosts(CodeHosts::new(
        db.clone(),
        Arc::new(MockHostTransport {
            kind: "gitlab",
            fail_edit: true,
        }),
    ));
    let gl: ConnectionReviewHost = gl_hosts
        .open_polled(gl_repo)
        .await?
        .ok_or("missing gl host")?;
    assert!(format!("{gl:?}").contains("ConnectionReviewHost"));
    assert_eq!(gl.provider(), CodeRepositoryType::GitLab);
    assert!(gl.writes_commit_statuses());
    assert!(gl.writes_suggestions());
    assert!(gl.commit_reader().is_some());
    assert_eq!(
        gl.line_suggestion_format().await,
        LineSuggestionFormat::GitLabSuggestion
    );
    assert_eq!(gl.is_repository_public().await, Some(false));

    let mut pr = gl.get_pull_request(1).await?;
    let files = gl.list_files(&pr, 10).await?;
    assert_eq!(files.files.len(), 1);

    // Edit fails (404) -> falls back to creating new note!
    let note = gl.write_comment(1, &pr.html_url, Some(99), "body").await?;
    assert_eq!(note.comment_id, 55);
    gl.write_commit_status("1111111", false, "Review", "ok", "https://app.test")
        .await?;

    // Suggestions without diff_refs -> empty; with diff_refs -> posts diff discussion!
    let suggestion = LineSuggestion {
        key: "k1".to_string(),
        comment: CodeHostLineComment {
            path: "a.rs".to_string(),
            old_path: None,
            line: 10,
            body: "fix".to_string(),
        },
    };
    assert!(gl
        .write_suggestions(&pr, "rev", std::slice::from_ref(&suggestion))
        .await?
        .is_empty());
    pr.diff_refs = Some(CodeHostDiffRefs {
        base_sha: "0000".to_string(),
        head_sha: "1111".to_string(),
        start_sha: "0000".to_string(),
    });
    assert_eq!(
        gl.write_suggestions(&pr, "rev", std::slice::from_ref(&suggestion))
            .await?,
        vec!["k1"]
    );
    assert!(gl
        .list_updated_pull_requests(Utc::now())
        .await?
        .pull_requests
        .is_empty());
    assert_eq!(
        gl.author_write_access(&pr).await?,
        AuthorWriteAccess::CanWrite
    );

    // Forgejo host
    let fj_hosts = ProductionReviewHosts::new(db.clone()).with_code_hosts(CodeHosts::new(
        db,
        Arc::new(MockHostTransport {
            kind: "forgejo",
            fail_edit: false,
        }),
    ));
    let fj: ConnectionReviewHost = fj_hosts
        .open_polled(fj_repo)
        .await?
        .ok_or("missing fj host")?;
    assert_eq!(fj.provider(), CodeRepositoryType::Forgejo);
    assert_eq!(fj.is_repository_public().await, Some(true));
    let edited = fj
        .write_comment(1, "https://fj.test/pr/1", Some(12), "updated")
        .await?;
    assert_eq!(edited.comment_id, 12);
    fj.write_commit_status("1111111", true, "Review", "fail", "https://app.test")
        .await?;
    assert_eq!(
        fj.write_suggestions(&pr, "rev", &[suggestion]).await?,
        vec!["k1"]
    );
    assert_eq!(
        fj.line_suggestion_format().await,
        LineSuggestionFormat::Diff
    );
    assert!(fj
        .list_updated_pull_requests(Utc::now())
        .await?
        .pull_requests
        .is_empty());
    assert_eq!(
        fj.author_write_access(&pr).await?,
        AuthorWriteAccess::CanWrite
    );

    // Default ProductionReviewHost trait methods (write_suggestions, line_suggestion_format, commit_reader)
    struct MinimalReviewHost;
    #[async_trait]
    impl ProductionReviewHost for MinimalReviewHost {
        fn provider(&self) -> CodeRepositoryType {
            CodeRepositoryType::GitHub
        }
        async fn get_pull_request(
            &self,
            _number: u64,
        ) -> Result<CodeHostPullRequestDetails, ReviewHostError> {
            Err(ReviewHostError {
                kind: ReviewHostErrorKind::NotFound,
                message: "not found".to_string(),
            })
        }
        async fn list_files(
            &self,
            _pull_request: &CodeHostPullRequestDetails,
            _max_files: usize,
        ) -> Result<CodeHostChangedFiles, ReviewHostError> {
            Err(ReviewHostError {
                kind: ReviewHostErrorKind::NotFound,
                message: "not found".to_string(),
            })
        }
        async fn is_repository_public(&self) -> Option<bool> {
            None
        }
        async fn write_comment(
            &self,
            _number: u64,
            _pull_request_url: &str,
            _comment_id: Option<i64>,
            _body: &str,
        ) -> Result<CodeHostComment, ReviewHostError> {
            Err(ReviewHostError {
                kind: ReviewHostErrorKind::NotFound,
                message: "not found".to_string(),
            })
        }
    }
    let min_host = MinimalReviewHost;
    assert_eq!(min_host.pull_request_term(), "pull request");
    assert!(min_host.review_command().await.is_none());
    assert!(!min_host.writes_check_runs());
    assert!(!min_host.writes_commit_statuses());
    assert!(!min_host.writes_suggestions());
    assert!(min_host.write_suggestions(&pr, "b", &[]).await?.is_empty());
    assert_eq!(
        min_host.line_suggestion_format().await,
        LineSuggestionFormat::Suggestion
    );
    assert!(min_host.commit_reader().is_none());

    Ok(())
}
