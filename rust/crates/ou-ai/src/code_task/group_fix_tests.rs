use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn viewer_props(project_id: Uuid, user_id: Uuid, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|perm| UserPermission {
                    permission: (*perm).to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                })
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn pure_group_fix_helpers_cover_state_counts_and_production_stripping() {
    assert_eq!(change_state("Working", true), state::OPENED);
    assert_eq!(change_state("Working", false), state::WRITING);
    assert_eq!(change_state("WaitingForYou", false), state::WAITING_FOR_YOU);
    assert_eq!(change_state("Failed", false), state::FAILED);
    assert_eq!(change_state("Stopped", false), state::FAILED);
    assert_eq!(change_state("Done", false), state::ENDED);

    assert_eq!(
        telemetry_leak_fix_issue_count(&json!({
            "leaks": [
                {"issueId": "  ABC-1  "},
                {"issueId": "abc-1"},
                {"issueId": ""}
            ],
            "issues": [
                {"issueId": "DEF-2"}
            ]
        })),
        2
    );
    assert_eq!(telemetry_leak_fix_issue_count(&json!({})), 0);

    // Non-object passes through untouched
    assert_eq!(
        strip_repository_scoped_production_links(json!("plain")),
        json!("plain")
    );
    // Object strips repository-scoped revert/follow-up links
    let stripped = strip_repository_scoped_production_links(json!({
        "status": "Regressed",
        "check": "exception",
        "summary": "Still firing",
        "statusAt": "2026-01-01T00:00:00Z",
        "deployedAt": "2026-01-01T00:00:00Z",
        "deployedVersion": "v1.2.3",
        "deployedCommitSha": "abc123",
        "revertPullRequestUrl": "https://github.com/acme/secret/pull/99",
        "followUpTaskId": "task-999"
    }));
    assert_eq!(stripped["status"], "Regressed");
    assert_eq!(stripped["deployedVersion"], "v1.2.3");
    assert!(stripped.get("revertPullRequestUrl").is_none());
    assert!(stripped.get("followUpTaskId").is_none());
}

#[tokio::test]
async fn group_fix_state_and_read_issue_code_fix_task_enforce_visibility_and_shape_with_live_pg(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let private_inc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'GroupFixProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("gf-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Alice', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("alice-{}@example.com", user_id.simple()))
    .bind(format!("alice-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName"
           ) VALUES ($1, 1, $2, 'Acme API', $3, 'GitHub', 'acme', 'api', 'main')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("acme-api-{}", repo_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', 1, '#ff0000')"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'SEV1', 'sev1', 1, '#ff0000')"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "declaredAt", "isPrivate"
           ) VALUES ($1, 1, $2, 'Secret Incident', $3, $4, $5, $6, TRUE)"#,
    )
    .bind(private_inc_id)
    .bind(project_id)
    .bind(format!("secret-{}", private_inc_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .bind(now)
    .execute(&pool)
    .await?;

    let full_viewer = viewer_props(project_id, user_id, &["ProjectOwner"]);
    let no_repo_viewer = viewer_props(project_id, user_id, &["ReadIncident"]);

    // Missing task returns None for both APIs
    let missing_id = Uuid::new_v4();
    assert!(
        group_fix_state(&db, &pool, project_id, missing_id, &full_viewer)
            .await
            .is_none()
    );
    assert!(
        read_issue_code_fix_task(&db, &pool, project_id, missing_id, &full_viewer, None, None)
            .await
            .is_none()
    );

    // 1. Private-incident-linked task is HIDDEN to non-member viewer
    let hidden_task_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeRepositoryId", "codeFixTaskType", "triggeredByIncidentId"
           ) VALUES ($1, 1, $2, 'CodeFix', 'Running', $3, 'FixSensitiveDataInTelemetry', $4)"#,
    )
    .bind(hidden_task_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(private_inc_id)
    .execute(&pool)
    .await?;

    let hidden_group = group_fix_state(&db, &pool, project_id, hidden_task_id, &no_repo_viewer)
        .await
        .ok_or("expected hidden group fix state")?;
    assert_eq!(hidden_group["state"], state::HIDDEN);
    assert_eq!(hidden_group["taskId"], "");

    let hidden_issue = read_issue_code_fix_task(
        &db,
        &pool,
        project_id,
        hidden_task_id,
        &no_repo_viewer,
        Some(3),
        None,
    )
    .await
    .ok_or("expected hidden issue fix state")?;
    assert_eq!(hidden_issue["state"], state::HIDDEN);
    assert_eq!(hidden_issue["issueCount"], 3);

    // 2. Telemetry leak fix task with reply + PR + production report
    let leak_task_id = Uuid::new_v4();
    let leak_reply_id = Uuid::new_v4();
    let pr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "needsUserInput",
               "codeRepositoryId", "codeFixTaskType", "taskContext"
           ) VALUES ($1, 1, $2, 'CodeFix', 'Running', FALSE, $3, 'FixSensitiveDataInTelemetry', $4)"#,
    )
    .bind(leak_task_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(json!({
        "telemetryLeakFix": {
            "serviceName": "checkout-api",
            "leaks": [{"issueId": "iss-1"}, {"issueId": "iss-2"}],
            "issues": [{"issueId": "iss-2"}, {"issueId": "iss-3"}]
        }
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "needsUserInput",
               "codeTaskId", "codeRepositoryId", "codeFixTaskType"
           ) VALUES ($1, 1, $2, 'CodeFix', 'Completed', TRUE, $3, $4, 'FixSensitiveDataInTelemetry')"#,
    )
    .bind(leak_reply_id)
    .bind(project_id)
    .bind(leak_task_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;

    // Before PR is opened, newest reply has needsUserInput=true -> state is "waiting"
    let waiting = group_fix_state(&db, &pool, project_id, leak_task_id, &full_viewer)
        .await
        .ok_or("expected waiting state")?;
    assert_eq!(waiting["state"], state::WAITING_FOR_YOU);
    assert_eq!(waiting["repositoryName"], "acme/api");

    // Root props skip repository lookup
    let root_view = group_fix_state(
        &db,
        &pool,
        project_id,
        leak_task_id,
        &InteractionProps::root(),
    )
    .await
    .ok_or("expected root state")?;
    assert_eq!(root_view["state"], state::WAITING_FOR_YOU);
    assert!(root_view.get("repositoryName").is_none());

    // Open a PR with production status on the task
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "aiRunId",
               "title", "pullRequestUrl", "pullRequestNumber", "pullRequestState",
               "productionCheck", "productionStatus", "productionStatusAt",
               "productionSummary", "deployedVersion", "deployedCommitSha",
               "productionBaseline"
           ) VALUES (
               $1, 1, $2, $3, $4,
               'Scrub credit card logs', 'https://github.com/acme/api/pull/77', 77, 'merged',
               'TelemetryLeak', 'Regressed', $5, 'Still leaking', 'v2.0.0', 'deadbeef',
               $6
           )"#,
    )
    .bind(pr_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(leak_task_id)
    .bind(now)
    .bind(json!({"revert": {"pullRequestUrl": "https://github.com/acme/api/pull/78"}}))
    .execute(&pool)
    .await?;

    let opened_group = group_fix_state(&db, &pool, project_id, leak_task_id, &full_viewer)
        .await
        .ok_or("expected opened group fix")?;
    assert_eq!(opened_group["state"], state::OPENED);
    assert_eq!(
        opened_group["pullRequestUrl"],
        "https://github.com/acme/api/pull/77"
    );
    assert_eq!(opened_group["pullRequestNumber"], 77);

    // An address of another scheme, kept before it was refused, is linked nowhere.
    let readdress = async |url: &str| {
        sqlx::query(r#"UPDATE "AIAgentTaskPullRequest" SET "pullRequestUrl" = $1 WHERE "_id" = $2"#)
            .bind(url)
            .bind(pr_id)
            .execute(&pool)
            .await
    };
    readdress("javascript:alert(1)").await?;
    let unlinked = group_fix_state(&db, &pool, project_id, leak_task_id, &full_viewer)
        .await
        .ok_or("expected opened group fix")?;
    assert_eq!(unlinked["state"], state::OPENED);
    assert!(unlinked.get("pullRequestUrl").is_none(), "{unlinked}");
    readdress("https://github.com/acme/api/pull/77").await?;

    // Full viewer sees repositoryName, pullRequest.url, and full production report
    let full_issue = read_issue_code_fix_task(
        &db,
        &pool,
        project_id,
        leak_task_id,
        &full_viewer,
        None,
        None,
    )
    .await
    .ok_or("expected full issue fix")?;
    assert_eq!(full_issue["state"], state::OPENED);
    assert_eq!(full_issue["issueCount"], 3);
    assert_eq!(full_issue["serviceName"], "checkout-api");
    assert_eq!(full_issue["repositoryName"], "acme/api");
    assert_eq!(
        full_issue["pullRequest"]["url"],
        "https://github.com/acme/api/pull/77"
    );
    assert_eq!(full_issue["pullRequest"]["number"], 77);
    assert_eq!(
        full_issue["pullRequest"]["production"]["status"],
        "Regressed"
    );

    // Root caller (readable_name = None) omits repositoryName, PR URL, and strips revert link
    let limited_issue = read_issue_code_fix_task(
        &db,
        &pool,
        project_id,
        leak_task_id,
        &InteractionProps::root(),
        None,
        None,
    )
    .await
    .ok_or("expected limited issue fix")?;
    assert!(limited_issue.get("repositoryName").is_none());
    assert!(limited_issue["pullRequest"].get("url").is_none());
    assert!(limited_issue["pullRequest"]["production"]
        .get("revertPullRequestUrl")
        .is_none());
    assert_eq!(
        limited_issue["pullRequest"]["production"]["status"],
        "Regressed"
    );

    // 3. Infrastructure fix task picks up infrastructureFix.storeCount and known overrides
    let infra_task_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeRepositoryId", "codeFixTaskType", "taskContext"
           ) VALUES ($1, 1, $2, 'CodeFix', 'Error', $3, 'FixInfrastructureCode', $4)"#,
    )
    .bind(infra_task_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(json!({"infrastructureFix": {"storeCount": 4}}))
    .execute(&pool)
    .await?;

    let infra_issue = read_issue_code_fix_task(
        &db,
        &pool,
        project_id,
        infra_task_id,
        &full_viewer,
        None,
        Some("override-svc"),
    )
    .await
    .ok_or("expected infra issue fix")?;
    assert_eq!(infra_issue["state"], state::FAILED);
    assert_eq!(infra_issue["issueCount"], 4);
    assert_eq!(infra_issue["serviceName"], "override-svc");

    Ok(())
}
