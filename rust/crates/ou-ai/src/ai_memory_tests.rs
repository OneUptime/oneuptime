use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::{
    read_code_fix_outcomes, select_code_fix_outcomes, CodeFixOutcome, CodeFixOutcomeStatus,
    MemoryReader, MemorySubjectKind,
};

fn outcome(
    id: &str,
    number: Option<i64>,
    repo: Option<&str>,
    status: CodeFixOutcomeStatus,
    minutes_ago: i64,
) -> CodeFixOutcome {
    CodeFixOutcome {
        pull_request_id: id.to_string(),
        pull_request_number: number,
        title: format!("Fix {id}"),
        repository: repo.map(str::to_string),
        status,
        production_summary: Some("Verified in prod".to_string()),
        decided_at: Utc::now() - Duration::minutes(minutes_ago),
        text: format!("PR {id}"),
    }
}

#[test]
fn select_code_fix_outcomes_dedups_sorts_and_preserves_verified_and_regressed() {
    assert!(select_code_fix_outcomes(&[], 5).is_empty());
    let sample = outcome(
        "pr-1",
        Some(10),
        Some("acme/api"),
        CodeFixOutcomeStatus::Verified,
        5,
    );
    assert!(select_code_fix_outcomes(&[sample], 0).is_empty());

    let items = vec![
        outcome(
            "pr-dup-id",
            Some(11),
            Some("acme/api"),
            CodeFixOutcomeStatus::Verified,
            1,
        ),
        outcome(
            "pr-dup-id",
            Some(11),
            Some("acme/api"),
            CodeFixOutcomeStatus::Verified,
            2,
        ),
        outcome(
            "pr-dup-num",
            Some(11),
            Some("ACME/API"),
            CodeFixOutcomeStatus::Verified,
            3,
        ),
        outcome(
            "pr-v2",
            Some(12),
            Some("acme/api"),
            CodeFixOutcomeStatus::Verified,
            4,
        ),
        outcome(
            "pr-v3",
            Some(13),
            Some("acme/api"),
            CodeFixOutcomeStatus::Verified,
            5,
        ),
        outcome(
            "pr-reg",
            Some(9),
            Some("acme/api"),
            CodeFixOutcomeStatus::Regressed,
            30,
        ),
    ];

    // limit=2 must keep newest Verified AND newest Regressed
    let picked = select_code_fix_outcomes(&items, 2);
    assert_eq!(picked.len(), 2);
    assert!(picked
        .iter()
        .any(|o| o.status == CodeFixOutcomeStatus::Verified));
    assert!(picked
        .iter()
        .any(|o| o.status == CodeFixOutcomeStatus::Regressed));

    // limit=3 fills remaining slot with next newest
    let picked3 = select_code_fix_outcomes(&items, 3);
    assert_eq!(picked3.len(), 3);

    // limit=1 truncates cleanly without pair preservation
    let picked1 = select_code_fix_outcomes(&items, 1);
    assert_eq!(picked1.len(), 1);
    assert_eq!(picked1[0].pull_request_id, "pr-dup-id");
}

#[tokio::test]
async fn read_code_fix_outcomes_reads_carried_and_run_linked_pull_requests(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let pr_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Memory Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("mem-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "title", "pullRequestNumber", "pullRequestState", "headRefName",
               "baseRefName", "productionStatus", "productionStatusAt",
               "productionSummary", "carriedIncidentIds"
           ) VALUES ($1, $2, $2, 1, $3, 'Fix checkout NPE', 77, 'merged', 'fix/npe', 'main',
                     'Verified', $2, 'Zero errors since deploy', $4::jsonb)"#,
    )
    .bind(pr_id)
    .bind(now)
    .bind(project_id)
    .bind(serde_json::json!([inc_id.to_string()]))
    .execute(&pool)
    .await?;

    let root = InteractionProps::root();
    let map = read_code_fix_outcomes(
        &service,
        MemoryReader::Person(&root),
        project_id,
        MemorySubjectKind::Incident,
        &[inc_id],
    )
    .await;
    let list = map.get(&inc_id).ok_or("expected outcome for incident")?;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].pull_request_number, Some(77));
    assert_eq!(list[0].status, CodeFixOutcomeStatus::Verified);
    assert!(list[0].text.contains("Fix checkout NPE"));
    Ok(())
}
