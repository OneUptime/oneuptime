use std::sync::Arc;

use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn pull_request_sync_covers_debug_no_hosts_missing_repo_and_deadline_stop() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let sync = PullRequestSync::new(pool.clone(), db);
    assert!(format!("{sync:?}").contains("PullRequestSync"));

    // 1. Empty table -> due=0
    let empty = sync.run(&|| false).await?;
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

    let report = sync.run(&|| false).await?;
    assert_eq!(report.due, 3);
    assert_eq!(report.passed_by, 3);

    // 3. Deadline immediately passed -> stopped_at_deadline = true
    let stopped = sync.run(&|| true).await?;
    assert!(stopped.stopped_at_deadline);

    Ok(())
}
