use std::sync::Arc;

use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::Map;
use uuid::Uuid;

use super::super::super::check::FixProductionStatus;
use super::super::super::verdict::FixProductionVerdict;
use super::super::{FixProductionVerifier, FollowedFix};

#[tokio::test]
async fn after_verdict_fences_and_regression_demotion_cover_cache_and_early_exits(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let verifier = FixProductionVerifier::new(pool.clone(), db, ch)
        .with_cache(cache.clone())
        .with_dashboard_url("https://dash.example.com");

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'AfterVerdict Project', 'after-verdict-project')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let repo_id = Uuid::new_v4();
    let now = Utc::now();

    let mut fix = FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id: None,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: Some(repo_id),
        created_at: Some(now),
        merge_commit_sha: None,
        merged_at: Some(now),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(now),
        production_summary: None,
        production_check: Some("Exception".to_string()),
        production_baseline: Map::new(),
        pull_request_number: None,
        pull_request_url: None,
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: None,
        repo_name: None,
        repository: None,
        linked_fix_shown_written: false,
    };

    // Non-terminal verdict exits early
    verifier
        .after_verdict(
            &mut fix,
            &FixProductionVerdict::new(FixProductionStatus::Watching, "still watching"),
            None,
            now,
        )
        .await;

    // Terminal verdict skips comment when PR number is missing
    verifier
        .after_verdict(
            &mut fix,
            &FixProductionVerdict::new(FixProductionStatus::Verified, "verified clean"),
            None,
            now,
        )
        .await;

    // Fence take (no atomic cache -> true) & release
    assert!(verifier.take_fence("fence-key").await);
    verifier.release_fence("fence-key").await;

    // record_regression_demotion writes demotion entry into cache
    verifier
        .record_regression_demotion(&fix, "Error count doubled after deploy", now)
        .await;

    // post_verdict_comment: missing code repository -> skipped cleanly
    let mut fix_no_repo = fix.clone();
    fix_no_repo.code_repository_id = Some(Uuid::new_v4());
    let skipped = verifier
        .post_verdict_comment(
            &mut fix_no_repo,
            &FixProductionVerdict::new(FixProductionStatus::Regressed, "Regressed"),
            None,
            None,
            now,
        )
        .await;
    assert!(!skipped.posted);

    // Plain Git repository (does not support production review comments) -> skipped cleanly
    let git_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName"
           ) VALUES ($1, 1, $2, 'plain-git', 'plain-git', 'Git', 'acme', 'plain-git', 'main')"#,
    )
    .bind(git_repo)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut fix_git = fix.clone();
    fix_git.code_repository_id = Some(git_repo);
    let skipped_git = verifier
        .post_verdict_comment(
            &mut fix_git,
            &FixProductionVerdict::new(FixProductionStatus::Verified, "Verified"),
            None,
            None,
            now,
        )
        .await;
    assert!(!skipped_git.posted);

    Ok(())
}
