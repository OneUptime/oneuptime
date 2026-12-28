use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::code_fix::lessons::store::LessonStore;
use crate::code_fix::pull_request_opener::CodeHosts;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockGitLabLearningTransport {
    with_merge_commit: bool,
}

#[async_trait]
impl CodeHostTransport for MockGitLabLearningTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = request.url.as_str();
        let body = if url.contains("/merge_requests/") && url.contains("/commits") {
            let mut commits = vec![json!({
                "id": "aaa1111",
                "title": "AI fix",
                "message": "AI fix",
                "author_name": "oneuptime-bot",
                "author_email": "bot@oneuptime.com"
            })];
            if self.with_merge_commit {
                commits.push(json!({
                    "id": "mmm2222",
                    "title": "Merge branch 'main' into fix",
                    "message": "Merge branch 'main' into fix",
                    "author_name": "Alice",
                    "author_email": "alice@acme.com"
                }));
            }
            commits.push(json!({
                "id": "bbb3333",
                "title": "Use Result instead of unwrap and keep tests clean",
                "message": "Use Result instead of unwrap and keep tests clean",
                "author_name": "Alice",
                "author_email": "alice@acme.com"
            }));
            Value::Array(commits)
        } else if url.contains("/repository/compare") {
            json!({
                "diffs": [{
                    "new_path": "src/billing/charge.ts",
                    "old_path": "src/billing/charge.ts",
                    "new_file": false,
                    "deleted_file": false,
                    "renamed_file": false,
                    "diff": "@@ -1,3 +1,5 @@\n-const x = raw();\n+const x = safeRead();\n+assertNonEmpty(x);\n"
                }]
            })
        } else if url.contains("/repository/commits/bbb3333/diff") {
            json!([{
                "new_path": "src/billing/charge.ts",
                "old_path": "src/billing/charge.ts",
                "new_file": false,
                "deleted_file": false,
                "renamed_file": false,
                "diff": "@@ -1,3 +1,5 @@\n-const x = raw();\n+const x = safeRead();\n+assertNonEmpty(x);\n"
            }])
        } else if url.contains("/merge_requests/") && url.contains("/notes") {
            json!([
                {
                    "body": "Always validate tenant ownership in src/billing/charge.ts before mutating rows.",
                    "author": {"username": "alice"},
                    "system": false,
                    "position": {"new_path": "src/billing/charge.ts"}
                },
                {
                    "body": "Bot note",
                    "author": {"username": "oneuptime-bot"},
                    "system": false
                }
            ])
        } else {
            json!([])
        };
        Ok(CodeHostHttpResponse::new(
            200,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn lesson_capture_enforces_fail_closed_privacy_and_learns_from_gitlab_merges_and_regressions(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "lesson-capture-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = LessonStore::new(Arc::new(LocalCacheBackend::new(128)));
    let capture = LessonCapture::new(store.clone(), pool.clone(), Arc::clone(&db))
        .with_github_app(None)
        .with_code_hosts(Some(CodeHosts::new(
            Arc::clone(&db),
            Arc::new(MockGitLabLearningTransport {
                with_merge_commit: false,
            }),
        )));
    assert!(format!("{capture:?}").contains("LessonCapture"));

    let now = Utc::now();
    // Open PR skipped immediately
    assert_eq!(
        capture
            .capture(Uuid::new_v4(), PullRequestState::Open, now)
            .await,
        CaptureOutcome::Skipped("still-open")
    );
    // Missing PR skipped
    assert_eq!(
        capture
            .capture(Uuid::new_v4(), PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("pull-request-not-found")
    );

    let project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let public_inc = Uuid::new_v4();
    let private_inc = Uuid::new_v4();
    let private_alert = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'LessonsProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("lessons-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (iid, is_priv, num) in [(public_inc, false, 1), (private_inc, true, 2)] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "isPrivate")
               VALUES ($1, 1, $2, 'Inc', $7, $3, $4, $5, $6)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(inc_state)
        .bind(inc_sev)
        .bind(num)
        .bind(is_priv)
        .bind(format!("inc-{num}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber", "isPrivate")
           VALUES ($1, 1, $2, 'Secret Alert', $3, $4, 1, TRUE)"#,
    )
    .bind(private_alert)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    let conn_id = Uuid::new_v4();
    let conn_table = find_table("CodeRepositoryConnection").ok_or("missing conn table")?;
    db.create(
        conn_table,
        map_of(json!({
            "_id": conn_id.to_string(),
            "projectId": project_id.to_string(),
            "provider": "GitLab",
            "hostUrl": "https://gitlab.example.test",
            "accountLogin": "oneuptime-bot",
            "credentials": json!({"token": "glpat-learn", "username": "oneuptime-bot"}).to_string(),
            "isReachableFromServer": true
        })),
        &InteractionProps::root(),
        Vec::new(),
    )
    .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId"
           ) VALUES ($1, 1, $2, 'billing', 'billing', 'GitLab', 'acme', 'billing', 'main', $3, 'https://gitlab.example.test/acme/billing', '77')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let plain_repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES ($1, 1, $2, 'plain', 'plain', 'Git', 'acme', 'plain', 'main')"#,
    )
    .bind(plain_repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Eligible CodeFix run with codeChanges + public incident
    let good_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "title",
               "triggeredByIncidentId", "codeChanges"
           ) VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'Fix charge', $3, $4)"#,
    )
    .bind(good_run)
    .bind(project_id)
    .bind(public_inc)
    .bind(json!({"files": [{"path": "src/billing/charge.ts", "status": "modified", "additions": 3, "deletions": 1, "patch": "+raw()"}]}))
    .execute(&pool)
    .await?;

    // Non-CodeFix run & restricted Data Security run
    let non_codefix_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "title")
           VALUES ($1, 1, $2, 'IncidentInvestigation', 'Completed', 'Inv')"#,
    )
    .bind(non_codefix_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let ds_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "title")
           VALUES ($1, 1, $2, 'CodeFix', 'FixSensitiveDataInTelemetry', 'Completed', 'DS')"#,
    )
    .bind(ds_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let reply_to_ds = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeTaskId", "status", "title")
           VALUES ($1, 1, $2, 'CodeFix', $3, 'Completed', 'Reply')"#,
    )
    .bind(reply_to_ds)
    .bind(project_id)
    .bind(ds_run)
    .execute(&pool)
    .await?;

    // Insert PRs testing every eligibility skip reason
    let insert_pr = |run_id: Option<Uuid>,
                     r_id: Uuid,
                     pr_num: Option<i32>,
                     carried_inc: Value,
                     carried_al: Value| {
        let pr_id = Uuid::new_v4();
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "AIAgentTaskPullRequest" (
                       "_id", "version", "projectId", "codeRepositoryId", "aiRunId",
                       "pullRequestNumber", "pullRequestUrl", "pullRequestState", "title",
                       "carriedIncidentIds", "carriedAlertIds", "productionCheck",
                       "productionSummary", "deployedVersion"
                   ) VALUES ($1, 1, $2, $3, $4, $5, 'https://gitlab.example.test/acme/billing/-/merge_requests/12', 'Merged', 'Fix charge', $6, $7, 'Exception', 'Error rate increased 3x after deploy', 'v1.2.3')"#,
            )
            .bind(pr_id)
            .bind(project_id)
            .bind(r_id)
            .bind(run_id)
            .bind(pr_num)
            .bind(carried_inc)
            .bind(carried_al)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(pr_id)
        }
    };

    let pr_no_run = insert_pr(None, repo_id, Some(1), json!([]), json!([])).await?;
    assert_eq!(
        capture
            .capture(pr_no_run, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("no-codefix-run")
    );

    let pr_non_cf = insert_pr(
        Some(non_codefix_run),
        repo_id,
        Some(2),
        json!([]),
        json!([]),
    )
    .await?;
    assert_eq!(
        capture
            .capture(pr_non_cf, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("non-codefix-run")
    );

    let pr_ds = insert_pr(Some(ds_run), repo_id, Some(3), json!([]), json!([])).await?;
    assert_eq!(
        capture.capture(pr_ds, PullRequestState::Merged, now).await,
        CaptureOutcome::Skipped("restricted-security-run")
    );

    let pr_reply_ds = insert_pr(Some(reply_to_ds), repo_id, Some(4), json!([]), json!([])).await?;
    assert_eq!(
        capture
            .capture(pr_reply_ds, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("restricted-first-turn")
    );

    let pr_priv_inc = insert_pr(
        Some(good_run),
        repo_id,
        Some(5),
        json!([private_inc.to_string()]),
        json!([]),
    )
    .await?;
    assert_eq!(
        capture
            .capture(pr_priv_inc, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("private-or-missing-incident")
    );

    let pr_priv_al = insert_pr(
        Some(good_run),
        repo_id,
        Some(6),
        json!([]),
        json!([private_alert.to_string()]),
    )
    .await?;
    assert_eq!(
        capture
            .capture(pr_priv_al, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("private-or-missing-alert")
    );

    let pr_no_num = insert_pr(Some(good_run), repo_id, None, json!([]), json!([])).await?;
    assert_eq!(
        capture
            .capture(pr_no_num, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("missing-pull-request-metadata")
    );

    let pr_plain = insert_pr(Some(good_run), plain_repo_id, Some(7), json!([]), json!([])).await?;
    assert_eq!(
        capture
            .capture(pr_plain, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("code-host-reader-unavailable")
    );

    // Eligible GitLab Merged PR -> captures human edit + review comment lessons!
    let pr_good = insert_pr(Some(good_run), repo_id, Some(12), json!([]), json!([])).await?;
    let merged_out = capture
        .capture(pr_good, PullRequestState::Merged, now)
        .await;
    assert!(
        matches!(merged_out, CaptureOutcome::Recorded(_)),
        "got {merged_out:?}"
    );

    // Also ClosedUnmerged path + intermediate-branch-merge individual commit fetch path!
    let capture_merge = LessonCapture::new(store.clone(), pool.clone(), Arc::clone(&db))
        .with_code_hosts(Some(CodeHosts::new(
            Arc::clone(&db),
            Arc::new(MockGitLabLearningTransport {
                with_merge_commit: true,
            }),
        )));
    assert!(matches!(
        capture_merge
            .capture(pr_good, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Recorded(_)
    ));
    assert!(matches!(
        capture_merge
            .capture(pr_good, PullRequestState::Closed, now)
            .await,
        CaptureOutcome::Recorded(_)
    ));

    // Production regression capture (eligible + fallback empty summary/version -> reads from row; ineligible -> Skipped)
    assert!(matches!(
        capture
            .capture_production_regression(pr_good, "", None, now)
            .await,
        CaptureOutcome::Recorded(_)
    ));
    assert_eq!(
        capture
            .capture_production_regression(pr_priv_inc, "regressed", Some("v2"), now)
            .await,
        CaptureOutcome::Skipped("private-or-missing-incident")
    );

    // Forgejo host + intermediate merge commit with 2 human commits touching the same path (exercises
    // LearningReader Forgejo fallback in commits, compare_with_patches, commit_files_with_patches,
    // and human_edit_files duplicate-path merging!)
    #[derive(Debug)]
    struct MockForgejoLearningTransport;
    #[async_trait]
    impl CodeHostTransport for MockForgejoLearningTransport {
        async fn send(
            &self,
            request: CodeHostHttpRequest,
        ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
            let url = request.url.as_str();
            let body = if url.contains("/pulls/") && url.contains("/commits") {
                json!([
                    {"sha": "f0001", "commit": {"message": "AI fix", "author": {"name": "oneuptime-bot", "email": "bot@oneuptime.com"}}, "author": {"login": "oneuptime-bot"}},
                    {"sha": "f0002", "commit": {"message": "Merge branch 'main' into fix", "author": {"name": "Alice", "email": "alice@acme.com"}}, "author": {"login": "alice"}},
                    {"sha": "f0003", "commit": {"message": "First human edit", "author": {"name": "Alice", "email": "alice@acme.com"}}, "author": {"login": "alice"}},
                    {"sha": "f0004", "commit": {"message": "Second human edit on same file", "author": {"name": "Alice", "email": "alice@acme.com"}}, "author": {"login": "alice"}}
                ])
            } else if url.contains("/git/commits/") {
                json!({
                    "sha": "f0003",
                    "commit": {"message": "Human edit", "author": {"name": "Alice", "email": "alice@acme.com"}},
                    "files": [{"filename": "src/billing/charge.ts", "status": "modified", "additions": 4, "deletions": 1}]
                })
            } else if url.contains("/compare/") {
                json!({
                    "commits": [],
                    "files": [{"filename": "src/billing/charge.ts", "status": "modified", "additions": 2, "deletions": 0}]
                })
            } else {
                json!([])
            };
            Ok(CodeHostHttpResponse::new(
                200,
                body.to_string(),
                BTreeMap::new(),
            ))
        }
    }

    let fg_conn_id = Uuid::new_v4();
    db.create(
        conn_table,
        map_of(json!({
            "_id": fg_conn_id.to_string(),
            "projectId": project_id.to_string(),
            "provider": "Forgejo",
            "hostUrl": "https://code.example.test",
            "accountLogin": "oneuptime-bot",
            "credentials": json!({"token": "fg-learn", "username": "oneuptime-bot"}).to_string(),
            "isReachableFromServer": true
        })),
        &InteractionProps::root(),
        Vec::new(),
    )
    .await?;
    let fg_repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "repositoryUrl"
           ) VALUES ($1, 1, $2, 'fg-billing', 'fg-billing', 'Forgejo', 'acme', 'billing', 'main', $3, 'https://code.example.test/acme/billing')"#,
    )
    .bind(fg_repo_id)
    .bind(project_id)
    .bind(fg_conn_id)
    .execute(&pool)
    .await?;
    let pr_fg = insert_pr(Some(good_run), fg_repo_id, Some(44), json!([]), json!([])).await?;
    let capture_fg =
        LessonCapture::new(store.clone(), pool.clone(), Arc::clone(&db)).with_code_hosts(Some(
            CodeHosts::new(Arc::clone(&db), Arc::new(MockForgejoLearningTransport)),
        ));
    let _ = capture_fg
        .capture(pr_fg, PullRequestState::Merged, now)
        .await;

    Ok(())
}

#[test]
fn learning_file_of_and_commit_snapshot_convert_commit_files_cleanly() {
    let cf = ou_code_host::hosts::types::CodeHostCommitFile {
        path: "src/lib.rs".to_string(),
        status: "modified".to_string(),
        additions: Some(12),
        deletions: Some(3),
    };
    let lf = learning_file_of(cf);
    assert_eq!(lf.path, "src/lib.rs");
    assert_eq!(lf.additions, 12);
    assert_eq!(lf.deletions, 3);
    assert!(lf.patch.is_none());

    let snap = commit_snapshot(LearningCommit {
        sha: "abc123".to_string(),
        message: "fix bug".to_string(),
        author_login: Some("alice".to_string()),
        author_name: Some("Alice".to_string()),
        author_email: Some("alice@example.com".to_string()),
        is_bot: false,
    });
    assert_eq!(snap.sha, "abc123");
    assert_eq!(snap.author_login.as_deref(), Some("alice"));
}
