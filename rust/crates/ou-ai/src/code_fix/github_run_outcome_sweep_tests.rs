use std::sync::Arc;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::extract::Path;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use base64::Engine as _;
use chrono::Utc;
use ou_code_host::github::app::GitHubApp;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use tokio::net::TcpListener;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn ephemeral_pem() -> Result<String, Box<dyn std::error::Error>> {
    let pair = KeyPair::generate(KeySize::Rsa2048)?;
    let der = pair.as_der()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let mut pem = String::from("-----BEGIN PRIVATE KEY-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(chunk)?);
        pem.push('\n');
    }
    pem.push_str("-----END PRIVATE KEY-----\n");
    Ok(pem)
}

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

    // 4. Sweep with a real ephemeral RSA GitHubApp + mock GitHub API covering:
    //    - issue 20 -> 201 Created (OutcomeDelivery::Delivered -> answered += 1)
    //    - issue 21 -> 404 Not Found (OutcomeDelivery::RefusedForGood -> refused_for_good += 1)
    //    - issue 22 -> 500 Server Error (OutcomeDelivery::Failed -> deferred += 1)
    let gh_mock = Router::new()
        .route(
            "/app/installations/{inst}/access_tokens",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({ "token": "ghs_sweep", "expires_at": "2099-01-01T00:00:00Z" }).to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/api/issues/{num}/comments",
            post(|Path(num): Path<u64>| async move {
                match num {
                    20 => (
                        StatusCode::CREATED,
                        json!({ "id": 501, "html_url": "https://github.com/acme/api/issues/20#issuecomment-501" }).to_string(),
                    ),
                    21 => (
                        StatusCode::NOT_FOUND,
                        json!({ "message": "Not Found" }).to_string(),
                    ),
                    _ => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "message": "Temporary outage" }).to_string(),
                    ),
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, gh_mock).await;
    });
    let gh_app =
        Arc::new(GitHubApp::new("10001", ephemeral_pem()?).with_api_base(format!("http://{addr}")));

    for issue_num in [20u64, 21, 22] {
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "codeFixTaskType", "status", "completedAt",
                   "taskContext"
               ) VALUES ($1, 1, $2, 'CodeFix', 'GitHubIssueFix', 'Completed', now(), $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(json!({
            "github": {
                "codeRepositoryId": repo_id,
                "installationId": "inst-bound-1",
                "organizationName": "acme",
                "repositoryName": "api",
                "commandType": "FixIssue",
                "issueNumber": issue_num
            }
        }))
        .execute(&pool)
        .await?;
    }

    let live_sweep = GitHubRunOutcomeSweep::new(
        pool.clone(),
        Arc::clone(&service),
        Some(gh_app),
        "https://app.example.com/dashboard",
    );
    let live_report = live_sweep.sweep_once(now, &|| true).await?;
    assert_eq!(live_report.answered, 1, "live_report={live_report:?}");
    assert_eq!(
        live_report.refused_for_good, 1,
        "live_report={live_report:?}"
    );
    assert_eq!(live_report.deferred, 1, "live_report={live_report:?}");

    srv.abort();
    Ok(())
}
