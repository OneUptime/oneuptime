use serde_json::{json, Map};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn stub_followed_fix(project_id: Uuid) -> FollowedFix {
    FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id: None,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: None,
        created_at: None,
        merge_commit_sha: None,
        merged_at: None,
        production_status: None,
        production_status_at: None,
        production_summary: None,
        production_check: None,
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
    }
}

#[test]
fn pure_target_extractors_handle_empty_malformed_and_invalid_inputs() {
    assert!(infrastructure_fix_issue_ids(None).is_empty());
    assert!(infrastructure_fix_issue_ids(Some(&json!({"groupId": "", "request": "x"}))).is_empty());
    assert!(
        infrastructure_fix_issue_ids(Some(&json!({"groupId": "g1", "request": "  "}))).is_empty()
    );
    assert!(
        infrastructure_fix_issue_ids(Some(&json!({"groupId": "g1", "request": "fix"}))).is_empty()
    );
    assert!(infrastructure_fix_issue_ids(Some(&json!({
        "groupId": "g1",
        "request": "fix",
        "stores": ["not-an-obj", {"name": "", "issueId": Uuid::new_v4().to_string()}]
    })))
    .is_empty());

    assert!(telemetry_leak_fix_issue_ids(None).is_empty());
    assert!(
        telemetry_leak_fix_issue_ids(Some(&json!({"serviceId": "", "request": "x"}))).is_empty()
    );
    assert!(telemetry_leak_fix_issue_ids(Some(&json!({
        "serviceId": "s1",
        "request": "scrub",
        "leaks": [{}]
    })))
    .is_empty());
    assert_eq!(read_fix_text(None, 10), "");
    assert_eq!(read_fix_text(Some(&json!("abcdef")), 3), "abc");
}

#[tokio::test]
async fn data_security_fix_targets_resolve_runs_followups_and_linked_prs_with_live_pg() -> TestResult
{
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let logs_store_id = Uuid::new_v4();
    let pg_store_id = Uuid::new_v4();
    let logs_issue_id = Uuid::new_v4();
    let pg_issue_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'DsTargetProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("dst-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Owner', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("own-{}@example.com", user_id.simple()))
    .bind(format!("own-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
           VALUES ($1, 1, $2, 'App Logs', $3, 'Logs'),
                  ($4, 1, $2, 'Orders DB', $5, 'PostgreSQL')"#,
    )
    .bind(logs_store_id)
    .bind(project_id)
    .bind(format!("logs-{}", logs_store_id.simple()))
    .bind(pg_store_id)
    .bind(format!("pg-{}", pg_store_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'ik-logs', 'sensitive-data-in-telemetry', 'Card in logs', 'High', 'Open'),
                  ($4, 1, $2, $5, 'ik-pg', 'public-access', 'Public DB', 'High', 'Open')"#,
    )
    .bind(logs_issue_id)
    .bind(project_id)
    .bind(logs_store_id)
    .bind(pg_issue_id)
    .bind(pg_store_id)
    .execute(&pool)
    .await?;

    // check_of_store
    assert_eq!(
        check_of_store(&pool, project_id, None).await?,
        FixProductionCheck::StoreConfiguration
    );
    assert_eq!(
        check_of_store(&pool, project_id, Some(logs_store_id)).await?,
        FixProductionCheck::TelemetryLeak
    );
    assert_eq!(
        check_of_store(&pool, project_id, Some(pg_store_id)).await?,
        FixProductionCheck::StoreConfiguration
    );

    // Missing run -> None
    assert!(read_data_security_fix_target(&pool, Uuid::new_v4())
        .await?
        .is_none());

    // First-turn run with triggeredByDataSecurityIssueId + follow-up turn pointing to it via codeTaskId
    let first_turn_id = Uuid::new_v4();
    let second_turn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "userId", "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'CodeRequest', $3, $4)"#,
    )
    .bind(first_turn_id)
    .bind(project_id)
    .bind(user_id)
    .bind(logs_issue_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "codeTaskId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'CodeRequest', $3)"#,
    )
    .bind(second_turn_id)
    .bind(project_id)
    .bind(first_turn_id)
    .execute(&pool)
    .await?;

    let target = read_data_security_fix_target(&pool, second_turn_id)
        .await?
        .ok_or("expected target from follow-up turn")?;
    assert_eq!(target.check, FixProductionCheck::TelemetryLeak);
    assert_eq!(target.issue_ids, vec![logs_issue_id]);
    assert_eq!(target.task_id, Some(first_turn_id));
    assert_eq!(target.asked_by_user_id, Some(user_id));

    // Infrastructure fix run always resolves to StoreConfiguration
    let infra_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "taskContext")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'FixInfrastructureCode', $3)"#,
    )
    .bind(infra_run_id)
    .bind(project_id)
    .bind(json!({
        "infrastructureFix": {
            "groupId": "grp-1",
            "request": "Harden DB",
            "stores": [{"name": "Orders DB", "issueId": pg_issue_id.to_string()}]
        }
    }))
    .execute(&pool)
    .await?;
    let infra_target = read_data_security_fix_target(&pool, infra_run_id)
        .await?
        .ok_or("expected infra target")?;
    assert_eq!(infra_target.check, FixProductionCheck::StoreConfiguration);
    assert_eq!(infra_target.issue_ids, vec![pg_issue_id]);

    // Run with no issue IDs -> None; run referencing deleted/nonexistent issue -> None
    let empty_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'CodeRequest')"#,
    )
    .bind(empty_run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(read_data_security_fix_target(&pool, empty_run_id)
        .await?
        .is_none());

    // read_linked_data_security_fix_target: missing, explicit check, inferred check
    assert!(
        read_linked_data_security_fix_target(&pool, project_id, Uuid::new_v4(), None, None)
            .await?
            .is_none()
    );
    let linked_inferred =
        read_linked_data_security_fix_target(&pool, project_id, logs_issue_id, None, Some(user_id))
            .await?
            .ok_or("expected linked inferred")?;
    assert_eq!(linked_inferred.check, FixProductionCheck::TelemetryLeak);
    assert!(linked_inferred.task_id.is_none());

    // read_data_security_target_of_fix: linked issue, ai_run_id, and neither
    let mut fix = stub_followed_fix(project_id);
    assert!(read_data_security_target_of_fix(&pool, &fix)
        .await?
        .is_none());

    fix.ai_run_id = Some(first_turn_id);
    assert!(read_data_security_target_of_fix(&pool, &fix)
        .await?
        .is_some());

    fix.data_security_issue_id = Some(pg_issue_id);
    fix.production_check = Some("StoreConfiguration".to_string());
    fix.created_by_user_id = Some(user_id);
    let from_link = read_data_security_target_of_fix(&pool, &fix)
        .await?
        .ok_or("expected linked fix target")?;
    assert_eq!(from_link.check, FixProductionCheck::StoreConfiguration);
    assert_eq!(from_link.issue_ids, vec![pg_issue_id]);

    Ok(())
}
