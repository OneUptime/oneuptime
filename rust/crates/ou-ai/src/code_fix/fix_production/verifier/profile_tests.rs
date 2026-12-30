use std::sync::Arc;

use chrono::Utc;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use super::super::super::check::FixProductionStatus;
use super::super::{FixProductionVerifier, FollowedFix};

fn profile_fix(project_id: Uuid, baseline: Map<String, serde_json::Value>) -> FollowedFix {
    FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id: None,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(Utc::now()),
        merge_commit_sha: None,
        merged_at: Some(Utc::now()),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(Utc::now()),
        production_summary: None,
        production_check: Some("Profile".to_string()),
        production_baseline: baseline,
        pull_request_number: Some(4),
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

#[tokio::test]
async fn profile_target_covers_external_watch_and_missing_task_and_insight_fallbacks(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let verifier = FixProductionVerifier::new(pool.clone(), db, ch);

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'ProfTarget Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("pt-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. External watch naming service + function directly
    let mut b1 = Map::new();
    b1.insert(
        "externalWatch".to_string(),
        json!({
            "mode": "Profile",
            "targetServiceId": svc_id.to_string(),
            "targetFunctionName": "compute_hash",
            "targetFileName": "src/hash.rs",
            "targetProfileType": "wall"
        }),
    );
    let res1 = verifier
        .profile_target(&profile_fix(project_id, b1))
        .await?;
    match res1 {
        Ok(target) => {
            assert_eq!(target.service_id, svc_id);
            assert_eq!(target.function_name, "compute_hash");
            assert_eq!(target.profile_type, "wall");
        }
        Err(v) => return Err(format!("expected profile target, got {}", v.summary).into()),
    }

    // 2. External watch missing service/function AND missing insight -> Unverifiable
    let mut b2 = Map::new();
    b2.insert("externalWatch".to_string(), json!({ "mode": "Profile" }));
    let res2 = verifier
        .profile_target(&profile_fix(project_id, b2))
        .await?;
    assert!(matches!(
        res2,
        Err(v) if v.status == FixProductionStatus::Unverifiable
    ));

    // 3. No run AND no external watch -> Unverifiable
    let res3 = verifier
        .profile_target(&profile_fix(project_id, Map::new()))
        .await?;
    assert!(matches!(
        res3,
        Err(v) if v.status == FixProductionStatus::Unverifiable
    ));

    // 4. External watch pointing at an insight with missing serviceId -> Unverifiable
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "insightType", "status", "severity", "fingerprint", "title",
               "detailMarkdown", "evidence", "occurrenceCount", "firstSeenAt", "lastSeenAt"
           ) VALUES ($1, $2, $2, 1, $3, 'ProfileHotspot', 'FixOpened', 'High', 'fp-prof-nosvc',
                     'Hotspot', 'Details', $4::jsonb, 1, $2, $2)"#,
    )
    .bind(insight_id)
    .bind(now)
    .bind(project_id)
    .bind(json!({ "profile": { "functionName": "slow_fn", "fileName": "src/slow.rs" } }))
    .execute(&pool)
    .await?;

    let mut b4 = Map::new();
    b4.insert(
        "externalWatch".to_string(),
        json!({ "mode": "Profile", "targetInsightId": insight_id.to_string() }),
    );
    let res4 = verifier
        .profile_target(&profile_fix(project_id, b4))
        .await?;
    assert!(matches!(
        res4,
        Err(v) if v.status == FixProductionStatus::Unverifiable && v.summary.contains("names no service")
    ));
    Ok(())
}
