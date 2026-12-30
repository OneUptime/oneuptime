use std::sync::Arc;

use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::http::{CodeHostHttpError, CodeHostHttpErrorKind};
use ou_db_pg::PgService;
use uuid::Uuid;

use super::*;

const PROJECT: Uuid = Uuid::from_u128(0x1a00_0000_0000_4000_8000_0000_0000_0001);
const OTHER_PROJECT: Uuid = Uuid::from_u128(0x1a00_0000_0000_4000_8000_0000_0000_0002);
const GITHUB_REPO: Uuid = Uuid::from_u128(0x1a00_0000_0000_4000_8000_0000_0000_0011);
const OTHER_INSTALLATION_REPO: Uuid = Uuid::from_u128(0x1a00_0000_0000_4000_8000_0000_0000_0012);
const GIT_REPO: Uuid = Uuid::from_u128(0x1a00_0000_0000_4000_8000_0000_0000_0013);
const GITLAB_REPO: Uuid = Uuid::from_u128(0x1a00_0000_0000_4000_8000_0000_0000_0014);

#[test]
fn what_a_host_answers_is_handed_on_as_the_suspects_read_it() {
    let range = range_of(CodeHostCommitRange {
        status: "ahead".to_string(),
        total_commits: 1,
        commits: vec![CodeHostCommitSummary {
            sha: "abc1234".to_string(),
            message: "Fix (#3)".to_string(),
            author_name: "Ada".to_string(),
            author_login: Some("ada".to_string()),
            date: Some("2026-12-01T10:00:00Z".to_string()),
            pull_request_numbers: vec![3],
        }],
        files: vec![CodeHostCommitFile {
            path: "src/a.ts".to_string(),
            status: "modified".to_string(),
            additions: Some(1),
            deletions: None,
        }],
        is_truncated: false,
    });
    assert_eq!(
        range,
        CommitRange {
            commits: vec![CommitSummary {
                sha: "abc1234".to_string(),
                message: "Fix (#3)".to_string(),
                author_name: "Ada".to_string(),
                author_login: Some("ada".to_string()),
                date: Some("2026-12-01T10:00:00Z".to_string()),
                pull_request_numbers: vec![3],
            }],
            files: vec![CommitFile {
                path: "src/a.ts".to_string(),
                status: "modified".to_string(),
            }],
        }
    );
    assert_eq!(
        changed_file_of(CodeHostChangedFile {
            filename: "b.ts".to_string(),
            previous_filename: Some("a.ts".to_string()),
            status: "renamed".to_string(),
            additions: 1,
            deletions: 1,
            patch: Some("@@ -1 +1 @@".to_string()),
        }),
        ChangedFile {
            filename: "b.ts".to_string(),
            previous_filename: Some("a.ts".to_string()),
            status: "renamed".to_string(),
            patch: Some("@@ -1 +1 @@".to_string()),
        }
    );
    assert_eq!(
        pull_request_of(CodeHostPullRequestSummary {
            number: 3,
            title: "Fix".to_string(),
            author_login: None,
            merged_at: Some("2026-12-01T11:00:00Z".to_string()),
            url: "https://gitlab.example.com/a/b/-/merge_requests/3".to_string(),
        }),
        PullRequestSummary {
            number: 3,
            title: "Fix".to_string(),
            author_login: None,
            url: "https://gitlab.example.com/a/b/-/merge_requests/3".to_string(),
        }
    );
}

#[test]
fn a_refused_token_or_a_gone_installation_asks_nothing_more_of_the_host() {
    assert!(matches!(
        host_error(CodeHostHttpError::new(CodeHostHttpErrorKind::Unauthorized, "refused")),
        CommitReadError::CredentialsRefused(message) if message == "refused"
    ));
    assert!(matches!(
        host_error(CodeHostHttpError::new(
            CodeHostHttpErrorKind::NotFound,
            "missing"
        )),
        CommitReadError::Failed(_)
    ));
    assert!(matches!(
        github_error(GitHubAppError::InstallationNotFound),
        CommitReadError::CredentialsRefused(_)
    ));
    assert!(matches!(
        github_error(GitHubAppError::Failed("GitHub is away".to_string())),
        CommitReadError::Failed(message) if message == "GitHub is away"
    ));
}

#[tokio::test]
async fn a_history_is_opened_only_where_its_host_has_an_api_for_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "version", "createdAt", "updatedAt")
           VALUES ('{PROJECT}', 'History Co', 'history-co', '4242', 1, now(), now()),
                  ('{OTHER_PROJECT}', 'Other Co', 'other-co', '4242', 1, now(), now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "version", "createdAt", "updatedAt")
           VALUES ('{GITHUB_REPO}', '{PROJECT}', 'web', 'web', 'acme', 'web', 'GitHub', '4242', 'main', 1, now(), now()),
                  ('{OTHER_INSTALLATION_REPO}', '{PROJECT}', 'old', 'old', 'acme', 'old', 'GitHub', '1111', 'main', 1, now(), now()),
                  ('{GIT_REPO}', '{PROJECT}', 'plain', 'plain', 'acme', 'plain', 'Git', NULL, 'main', 1, now(), now()),
                  ('{GITLAB_REPO}', '{PROJECT}', 'api', 'api', 'acme', 'api', 'GitLab', NULL, 'main', 1, now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let db = Arc::new(PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let app = Arc::new(GitHubApp::new(
        "10001",
        "not read before the first history read",
    ));
    let commits = CodeHostCommits::new(Arc::clone(&db)).with_github_app(app);

    // A GitHub repository connected through the installation the project is bound to.
    assert!(commits
        .open_reader_for_repository(PROJECT, GITHUB_REPO)
        .await?
        .is_some_and(|reader| reader.lists_commits_of_file() && reader.reads_patches()));
    // One connected through another installation, a plain Git one, another project's id,
    // and a GitLab one with nothing to reach its server through: none.
    for (project, repository) in [
        (PROJECT, OTHER_INSTALLATION_REPO),
        (PROJECT, GIT_REPO),
        (OTHER_PROJECT, GITHUB_REPO),
        (PROJECT, GITLAB_REPO),
        (PROJECT, Uuid::new_v4()),
    ] {
        assert!(
            commits
                .open_reader_for_repository(project, repository)
                .await?
                .is_none(),
            "{project} {repository}"
        );
    }
    // Without the App, no GitHub history; and the connection-only opener never opens one.
    assert!(CodeHostCommits::new(Arc::clone(&db))
        .open_reader_for_repository(PROJECT, GITHUB_REPO)
        .await?
        .is_none());
    assert!(commits
        .open_for_repository(PROJECT, GITHUB_REPO)
        .await?
        .is_none());
    Ok(())
}
