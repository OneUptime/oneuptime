use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::suspect_commits::CommitReadError;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "change-code-test-secret";
const BASE_SHA: &str = "1111111111111111111111111111111111111111";
const HEAD_SHA: &str = "2222222222222222222222222222222222222222";

struct StubCommitReader {
    compare_ok: bool,
    commit_ok: bool,
    prs_ok: bool,
}

#[async_trait]
impl CodeHostCommitReader for StubCommitReader {
    async fn compare_range(
        &self,
        _base: &str,
        _head: &str,
    ) -> Result<CodeHostCommitRange, CommitReadError> {
        if self.compare_ok {
            Ok(CodeHostCommitRange::default())
        } else {
            Err(CommitReadError::Failed("not ancestor".to_string()))
        }
    }

    async fn commit_and_files(
        &self,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostCommitFile>), CommitReadError> {
        if self.commit_ok {
            Ok((
                CodeHostCommitSummary {
                    sha: sha.to_string(),
                    ..CodeHostCommitSummary::default()
                },
                Vec::new(),
            ))
        } else {
            Err(CommitReadError::Failed("commit 404".to_string()))
        }
    }

    async fn pull_requests_for_commit(
        &self,
        _sha: &str,
    ) -> Result<Vec<CodeHostPullRequestSummary>, CommitReadError> {
        if self.prs_ok {
            Ok(Vec::new())
        } else {
            Err(CommitReadError::Failed("prs 500".to_string()))
        }
    }
}

#[derive(Debug)]
struct MockGitLabCommitTransport;

#[async_trait]
impl CodeHostTransport for MockGitLabCommitTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = &request.url;
        if url.contains("/repository/compare") {
            return Ok(CodeHostHttpResponse::new(
                200,
                json!({
                    "commits": [{
                        "id": HEAD_SHA,
                        "title": "Fix race",
                        "message": "Fix race",
                        "author_name": "Alice",
                        "committed_date": "2026-01-01T00:00:00Z"
                    }],
                    "diffs": [{
                        "new_path": "src/lib.rs",
                        "old_path": "src/lib.rs",
                        "new_file": false,
                        "renamed_file": false,
                        "deleted_file": false,
                        "diff": "@@ -1 +1 @@\n-a\n+b"
                    }]
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            json!({}).to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn pure_change_code_helpers_and_reader_cover_compare_fallback_and_errors() -> TestResult {
    // parse_repository_address edge cases: www.github.com, scp, empty, >MAX_ADDRESS_LENGTH, .git
    assert!(parse_repository_address(None).is_none());
    assert!(parse_repository_address(Some(&"a".repeat(2100))).is_none());
    let scp = parse_repository_address(Some("git@gitlab.corp:group/sub/api.git"))
        .ok_or("expected scp")?;
    assert_eq!(scp.host.as_deref(), Some("gitlab.corp"));
    assert_eq!(scp.path, "group/sub/api");
    let www_gh = parse_repository_address(Some("https://www.github.com/acme/sub/repo.git"))
        .ok_or("expected www gh")?;
    assert_eq!(www_gh.host.as_deref(), Some("github.com"));
    assert!(parse_repository_address(Some("https://gitlab.corp/onlyone")).is_none());
    assert!(parse_repository_address(Some("https://gitlab.corp/org/.git")).is_none());
    assert!(parse_repository_address(Some("not-a-repo")).is_none());

    // is_previous_deploy_of branches
    let curr = ChangeCodeFields {
        commit_sha: Some("abcdef123456".to_string()),
        repository_url: Some("https://github.com/acme/api".to_string()),
        environment: Some("production".to_string()),
    };
    assert!(!is_previous_deploy_of(
        &curr,
        &ChangeCodeFields {
            commit_sha: Some("abcdef1".to_string()),
            ..curr.clone()
        }
    ));
    assert!(!is_previous_deploy_of(
        &curr,
        &ChangeCodeFields {
            commit_sha: Some("9999999".to_string()),
            environment: Some("staging".to_string()),
            ..curr.clone()
        }
    ));
    assert!(!is_previous_deploy_of(
        &curr,
        &ChangeCodeFields {
            commit_sha: Some("9999999".to_string()),
            repository_url: Some("https://github.com/acme/other".to_string()),
            ..curr.clone()
        }
    ));
    // Unparseable repository URLs fall back to case-insensitive equality
    assert!(!is_previous_deploy_of(
        &ChangeCodeFields {
            commit_sha: Some("aaaaaaa".to_string()),
            repository_url: Some("custom-a".to_string()),
            environment: None,
        },
        &ChangeCodeFields {
            commit_sha: Some("bbbbbbb".to_string()),
            repository_url: Some("custom-b".to_string()),
            environment: None,
        }
    ));
    assert!(is_previous_deploy_of(
        &curr,
        &ChangeCodeFields {
            commit_sha: Some("9999999".to_string()),
            ..curr.clone()
        }
    ));

    // ChangeRepositoryReader::read: compare Ok, compare Err -> fallback Ok, commit Err, prs Err
    let make_reader = |compare_ok, commit_ok, prs_ok| ChangeRepositoryReader {
        name: ChangeRepository {
            owner: "acme".to_string(),
            name: "api".to_string(),
            provider: CodeRepositoryType::GitLab,
        },
        host_name: "GitLab",
        reader: Box::new(StubCommitReader {
            compare_ok,
            commit_ok,
            prs_ok,
        }),
    };
    let ok_range = make_reader(true, true, true)
        .read(Some(BASE_SHA), HEAD_SHA)
        .await?;
    assert!(ok_range.range.is_some());
    assert_eq!(ok_range.base_commit_sha.as_deref(), Some(BASE_SHA));

    let fallback = make_reader(false, true, true)
        .read(Some(BASE_SHA), HEAD_SHA)
        .await?;
    assert_eq!(
        fallback.uncompared_base_commit_sha.as_deref(),
        Some(BASE_SHA)
    );
    assert!(fallback.commit.is_some());

    assert!(make_reader(false, false, true)
        .read(None, HEAD_SHA)
        .await
        .is_err());
    assert!(make_reader(false, true, false)
        .read(None, HEAD_SHA)
        .await
        .is_err());

    // Debug impls
    let opened = OpenedChangeRepository::Opened(Box::new(make_reader(true, true, true)));
    assert!(format!("{opened:?}").contains("Opened"));
    let note = OpenedChangeRepository::Note("missing".to_string());
    assert!(format!("{note:?}").contains("Note"));

    Ok(())
}

#[tokio::test]
async fn change_code_lookup_and_tool_repositories_cover_github_binding_gitlab_and_plain_git(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let conn_ok_id = Uuid::new_v4();
    let repo_gl_id = Uuid::new_v4();
    let repo_gh_bound_id = Uuid::new_v4();
    let repo_gh_unbound_id = Uuid::new_v4();
    let repo_plain_git_id = Uuid::new_v4();
    let root = InteractionProps::root();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'ChangeCodeProj', $2, 'inst-bound-1')"#,
    )
    .bind(project_id)
    .bind(format!("cc-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let conn_row: Map<String, Value> = json!({
        "_id": conn_ok_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example",
        "accountLogin": "bot",
        "credentials": json!({ "token": "glpat-cc-test", "username": "bot" }).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .ok_or("map")?;
    db.create(
        table("CodeRepositoryConnection")?,
        conn_row,
        &root,
        Vec::new(),
    )
    .await?;

    // GitLab connected repo
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId")
           VALUES ($1, 1, $2, 'billing', $3, 'GitLab', 'acme', 'billing', 'main', $4)"#,
    )
    .bind(repo_gl_id)
    .bind(project_id)
    .bind(format!("gl-{}", repo_gl_id.simple()))
    .bind(conn_ok_id)
    .execute(&pool)
    .await?;
    // GitHub bound repo
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'gh-ok', $3, 'GitHub', 'acme', 'gh-ok', 'main', 'inst-bound-1')"#,
    )
    .bind(repo_gh_bound_id)
    .bind(project_id)
    .bind(format!("gh1-{}", repo_gh_bound_id.simple()))
    .execute(&pool)
    .await?;
    // GitHub unbound repo (must be filtered out!)
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'gh-rogue', $3, 'GitHub', 'acme', 'gh-rogue', 'main', 'inst-other-tenant')"#,
    )
    .bind(repo_gh_unbound_id)
    .bind(project_id)
    .bind(format!("gh2-{}", repo_gh_unbound_id.simple()))
    .execute(&pool)
    .await?;
    // Plain Git repo (goes to plain_git, not readable)
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "repositoryUrl")
           VALUES ($1, 1, $2, 'plain', $3, 'Git', 'acme', 'plain', 'https://git.corp/acme/plain.git')"#,
    )
    .bind(repo_plain_git_id)
    .bind(project_id)
    .bind(format!("git-{}", repo_plain_git_id.simple()))
    .execute(&pool)
    .await?;

    let all = code_tool_repositories(&db, project_id, &root, None).await?;
    assert_eq!(all.plain_git.len(), 1);
    assert_eq!(all.readable.len(), 2);
    assert!(all.readable.iter().any(|r| r.id == repo_gl_id));
    assert!(all.readable.iter().any(|r| r.id == repo_gh_bound_id));
    assert!(!all.readable.iter().any(|r| r.id == repo_gh_unbound_id));

    let single = code_tool_repositories(&db, project_id, &root, Some(repo_gl_id)).await?;
    assert_eq!(single.readable.len(), 1);

    let by_svc = repository_named_by_service(&db, project_id, Some("billing")).await?;
    assert_eq!(by_svc, Some(repo_gl_id));

    // ChangeCodeLookup::open tests
    let commits_no_hosts = CodeHostCommits::new(Arc::clone(&db));
    let lookup_no_hosts = ChangeCodeLookup {
        db: &db,
        commits: &commits_no_hosts,
        project_id,
        props: &root,
    };
    assert!(format!("{lookup_no_hosts:?}").contains("ChangeCodeLookup"));

    // Invalid SHA
    assert!(matches!(
        lookup_no_hosts
            .open(
                &ChangeCodeFields {
                    commit_sha: Some("not-a-sha".to_string()),
                    ..ChangeCodeFields::default()
                },
                None,
            )
            .await?,
        OpenedChangeRepository::Note(msg) if msg.contains("not a commit SHA")
    ));
    // Unmatched repo URL
    assert!(matches!(
        lookup_no_hosts
            .open(
                &ChangeCodeFields {
                    commit_sha: Some(HEAD_SHA.to_string()),
                    repository_url: Some("https://github.com/other/missing".to_string()),
                    environment: None,
                },
                None,
            )
            .await?,
        OpenedChangeRepository::Note(msg) if msg.contains("No repository connected")
    ));
    // Matched by service name, but no code hosts configured -> not reached note
    assert!(matches!(
        lookup_no_hosts
            .open(
                &ChangeCodeFields {
                    commit_sha: Some(HEAD_SHA.to_string()),
                    repository_url: None,
                    environment: None,
                },
                Some("billing"),
            )
            .await?,
        OpenedChangeRepository::Note(msg) if msg.contains("not reached")
    ));
    // GitHub bound repo with no github_app configured -> not reached note
    assert!(matches!(
        lookup_no_hosts
            .open(
                &ChangeCodeFields {
                    commit_sha: Some(HEAD_SHA.to_string()),
                    repository_url: Some("https://github.com/acme/gh-ok".to_string()),
                    environment: None,
                },
                None,
            )
            .await?,
        OpenedChangeRepository::Note(msg) if msg.contains("not reached")
    ));

    // With mock GitLab CodeHosts -> opens and compares commits!
    let commits_with_gl = CodeHostCommits::new(Arc::clone(&db)).with_code_hosts(CodeHosts::new(
        Arc::clone(&db),
        Arc::new(MockGitLabCommitTransport),
    ));
    let lookup_gl = ChangeCodeLookup {
        db: &db,
        commits: &commits_with_gl,
        project_id,
        props: &root,
    };
    let opened = lookup_gl
        .open(
            &ChangeCodeFields {
                commit_sha: Some(HEAD_SHA.to_string()),
                repository_url: None,
                environment: None,
            },
            Some("billing"),
        )
        .await?;
    let OpenedChangeRepository::Opened(reader) = opened else {
        return Err("expected opened GitLab reader".into());
    };
    let code = reader.read(Some(BASE_SHA), HEAD_SHA).await?;
    assert_eq!(code.repository.owner, "acme");
    assert_eq!(code.repository.name, "billing");
    assert!(code.range.is_some());

    Ok(())
}
