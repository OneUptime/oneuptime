use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn sweep_report_handled_summary_and_fail_cover_all_counters() {
    let mut r = SweepReport {
        answered: 2,
        refused_for_good: 1,
        deferred: 3,
        not_bound: 1,
        unusable: 2,
        failed: 0,
        first_error: None,
    };
    r.fail("first err".to_string());
    r.fail("second err".to_string());
    assert_eq!(r.failed, 2);
    assert_eq!(r.first_error.as_deref(), Some("first err"));
    assert_eq!(r.handled(), 11);
    let summary = r.summary();
    assert!(summary.contains("answered 2 GitHub thread(s)"));
    assert!(summary.contains("1 refused for good"));
    assert!(summary.contains("3 to try again"));
    assert!(summary.contains("2 failed"));
}

#[tokio::test]
async fn github_run_outcome_sweep_covers_unusable_not_bound_deferred_and_stop_flag() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let sweep = GitHubRunOutcomeSweep::new(
        pool.clone(),
        Arc::clone(&service),
        None,
        "https://app.example.com/dashboard",
    );
    assert!(format!("{sweep:?}").contains("GitHubRunOutcomeSweep"));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'GhSweepProj', $2, 'inst-bound-1')"#,
    )
    .bind(project_id)
    .bind(format!("ghsweep-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Run with unusable GitHub context (missing owner/repo/number) -> marked unusable
    let bad_ctx_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "codeFixTaskType", "status", "completedAt",
               "taskContext"
           ) VALUES ($1, 1, $2, 'CodeFix', 'GitHubIssueFix', 'Completed', now(), $3)"#,
    )
    .bind(bad_ctx_run)
    .bind(project_id)
    .bind(json!({"github": {"installationId": ""}}))
    .execute(&pool)
    .await?;

    let repo_id = Uuid::new_v4().to_string();
    // 2. Run whose installation is NOT bound to project -> marked not_bound
    let unbound_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "codeFixTaskType", "status", "completedAt",
               "taskContext"
           ) VALUES ($1, 1, $2, 'CodeFix', 'GitHubIssueFix', 'Completed', now(), $3)"#,
    )
    .bind(unbound_run)
    .bind(project_id)
    .bind(json!({
        "github": {
            "codeRepositoryId": repo_id,
            "installationId": "inst-other-999",
            "organizationName": "acme",
            "repositoryName": "api",
            "commandType": "FixIssue",
            "issueNumber": 12
        }
    }))
    .execute(&pool)
    .await?;

    // 3. Run whose installation IS bound, with github_app = None -> deliver_outcome returns Failed -> deferred!
    let bound_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "codeFixTaskType", "status", "completedAt",
               "taskContext"
           ) VALUES ($1, 1, $2, 'CodeFix', 'GitHubIssueFix', 'Completed', now(), $3)"#,
    )
    .bind(bound_run)
    .bind(project_id)
    .bind(json!({
        "github": {
            "codeRepositoryId": repo_id,
            "installationId": "inst-bound-1",
            "organizationName": "acme",
            "repositoryName": "api",
            "commandType": "RevisePullRequest",
            "pullRequestNumber": 15
        }
    }))
    .execute(&pool)
    .await?;

    let now = Utc::now();
    // keep_going = false stops before processing any run
    let stopped = sweep.sweep_once(now, &|| false).await?;
    assert_eq!(stopped.handled(), 0);

    // Full sweep handles all 3 runs
    let report = sweep.sweep_once(now, &|| true).await?;
    assert_eq!(report.unusable, 1, "report={report:?}");
    assert_eq!(report.not_bound, 1, "report={report:?}");
    assert_eq!(report.deferred, 1, "report={report:?}");
    assert_eq!(report.failed, 0);

    Ok(())
}
