use std::sync::Arc;

use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::*;
use crate::store::PgAiPipelinesStore;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn ci_repairs_covers_debug_builders_missing_pr_unbound_github_and_gitlab_skip() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = PgAiPipelinesStore::new(pool.clone());
    let products = ServerProducts::new(Arc::clone(&db), "", false);
    let cache = Arc::new(LocalCacheBackend::new(64));

    let repairs = CiRepairs::new(pool.clone(), store)
        .with_locks(cache)
        .with_server_products(products);
    assert!(format!("{repairs:?}").contains("CiRepairs"));

    let found_empty = Found {
        failure: None,
        delivery_id: None,
    };
    assert_eq!(found_empty.trigger_source(), "polling");
    assert_eq!(found_empty.head_sha(), None);

    // 1. Missing pull request -> NoMatchingPullRequest
    let r1 = repairs.repair(Uuid::new_v4(), found_empty).await?;
    assert_eq!(r1.outcome, CiRepairOutcome::NoMatchingPullRequest);

    let project_id = Uuid::new_v4();
    let gh_repo = Uuid::new_v4();
    let gl_repo = Uuid::new_v4();
    let gh_pr = Uuid::new_v4();
    let gl_pr = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'CiRepProj', $2, FALSE)"#,
    )
    .bind(project_id)
    .bind(format!("cr-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName"
           ) VALUES
           ($1, 1, $3, 'gh', 'gh', 'GitHub', 'acme', 'gh', 'main'),
           ($2, 1, $3, 'gl', 'gl', 'GitLab', 'acme', 'gl', 'main')"#,
    )
    .bind(gh_repo)
    .bind(gl_repo)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "title",
               "pullRequestState", "pullRequestNumber", "headRefName", "baseRefName"
           ) VALUES
           ($1, 1, $3, $4, 'GH PR', 'open', 1, 'fix/a', 'main'),
           ($2, 1, $3, $5, 'GL PR', 'open', 2, 'fix/b', 'main')"#,
    )
    .bind(gh_pr)
    .bind(gl_pr)
    .bind(project_id)
    .bind(gh_repo)
    .bind(gl_repo)
    .execute(&pool)
    .await?;

    // 2. Unbound GitHub repo -> NoMatchingPullRequest
    let r2 = repairs
        .repair(
            gh_pr,
            Found {
                failure: None,
                delivery_id: None,
            },
        )
        .await?;
    assert_eq!(r2.outcome, CiRepairOutcome::NoMatchingPullRequest);

    // 3. GitLab repo with enableAi = FALSE -> hits decide() refusal path cleanly!
    let r3 = repairs
        .repair(
            gl_pr,
            Found {
                failure: None,
                delivery_id: None,
            },
        )
        .await?;
    assert!(r3.ai_run_id.is_none());

    Ok(())
}
