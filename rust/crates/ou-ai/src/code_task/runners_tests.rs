use chrono::Utc;
use uuid::Uuid;

use super::{Availability, Decision, KeptOffReason, RepositoryRunnerFacts, RunnerChoice};

#[tokio::test]
async fn runner_choice_covers_global_availability_kept_off_and_no_runner_statuses(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "useGlobalRunners")
           VALUES ($1, $2, $2, 1, 'Runners Test', $3, TRUE)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("run-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let choice = RunnerChoice {
        pool: &pool,
        keeps_connection_tokens_off_global_runners: true,
        now,
    };

    // 1. No global runners -> Offline
    assert_eq!(
        choice.global_runner_code_fix_availability().await?,
        Availability::Offline
    );

    // 2. Forgejo repo with keeps_connection_tokens_off_global_runners=true -> kept_off_reason
    let forgejo_facts = RepositoryRunnerFacts {
        runner_id: None,
        is_global_runner_picked: Some(true),
        repository_hosted_at: Some("Forgejo".to_string()),
        minted_token_refused_at: None,
    };
    let status_kept_off = choice
        .status_for_repository(project_id, &forgejo_facts)
        .await?;
    assert_eq!(status_kept_off.decision, Decision::Global);
    assert!(status_kept_off.needs_own_runner_for_its_token);
    assert_eq!(
        status_kept_off.kept_off_reason,
        Some(KeptOffReason::ConnectionToken)
    );

    // 3. Global runner online that does NOT take code fixes -> OnlineButNoneTakesCodeFixes
    let r1 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "createdAt", "updatedAt", "version", "name", "slug", "key",
               "isGlobalRunner", "lastAlive", "canRunCodeFixes", "takesCodeFixes"
           ) VALUES ($1, $2, $2, 1, 'Global 1', 'global-1', 'k1', TRUE, $2, TRUE, FALSE)"#,
    )
    .bind(r1)
    .bind(now)
    .execute(&pool)
    .await?;

    let gh_facts = RepositoryRunnerFacts {
        runner_id: None,
        is_global_runner_picked: Some(true),
        repository_hosted_at: Some("GitHub".to_string()),
        minted_token_refused_at: None,
    };
    let status_no_cf = choice.status_for_repository(project_id, &gh_facts).await?;
    assert!(!status_no_cf.is_online);
    assert!(status_no_cf.takes_no_code_fixes);

    // 4. Global runner online that DOES take code fixes -> Online
    let r2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "createdAt", "updatedAt", "version", "name", "slug", "key",
               "isGlobalRunner", "lastAlive", "canRunCodeFixes", "takesCodeFixes"
           ) VALUES ($1, $2, $2, 1, 'Global 2', 'global-2', 'k2', TRUE, $2, TRUE, TRUE)"#,
    )
    .bind(r2)
    .bind(now)
    .execute(&pool)
    .await?;

    let status_online = choice.status_for_repository(project_id, &gh_facts).await?;
    assert!(status_online.is_online);
    assert!(!status_online.takes_no_code_fixes);

    // 5. Project with useGlobalRunners=false -> Decision::NoRunner
    sqlx::query(r#"UPDATE "Project" SET "useGlobalRunners" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let status_none = choice.status_for_repository(project_id, &gh_facts).await?;
    assert_eq!(status_none.decision, Decision::NoRunner);
    assert!(!status_none.is_online);
    Ok(())
}
