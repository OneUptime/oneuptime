use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn start_refusal_display_covers_all_variants() {
    for refusal in [
        StartRefusal::ProjectBlocked,
        StartRefusal::NotFound,
        StartRefusal::TurnedOff,
        StartRefusal::NoSteps,
        StartRefusal::ProductSwitchedOff,
        StartRefusal::NotQueued,
    ] {
        assert!(!refusal.to_string().is_empty());
    }
}

#[tokio::test]
async fn start_runbook_covers_refusals_step_ordering_queueing_and_fail_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let products = ServerProducts::new(Arc::clone(&service), "", false);
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let recorded = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            audit_emitter: Some(audit_log.clone()),
            ..PgServiceConfig::default()
        },
    );
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RbStartProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rbstart-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let req = |runbook_id: Uuid| RunbookStart {
        project_id,
        runbook_id,
        incident_id: None,
        alert_id: None,
        trigger_type: "AiAutoRemediation",
        trigger_details: Map::from_iter([("source".to_string(), json!("test"))]),
        triggered_by_user_id: None,
        inputs: Map::new(),
        records: None,
    };

    // 1. NotFound
    assert_eq!(
        start_runbook(&pool, Some(&products), req(Uuid::new_v4()), now).await?,
        Err(StartRefusal::NotFound)
    );

    // 2. TurnedOff
    let off_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
           VALUES ($1, 1, $2, 'Disabled RB', 'disabled-rb', FALSE, '[{"id":"s1","order":1}]'::jsonb)"#,
    )
    .bind(off_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        start_runbook(&pool, Some(&products), req(off_id), now).await?,
        Err(StartRefusal::TurnedOff)
    );

    // 3. NoSteps
    let empty_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
           VALUES ($1, 1, $2, 'Empty RB', 'empty-rb', TRUE, '[]'::jsonb)"#,
    )
    .bind(empty_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        start_runbook(&pool, Some(&products), req(empty_id), now).await?,
        Err(StartRefusal::NoSteps)
    );

    // 4. Success with unsorted steps + audit log entry
    let ok_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
           VALUES ($1, 1, $2, 'Restart Web', 'restart-web', TRUE, $3)"#,
    )
    .bind(ok_id)
    .bind(project_id)
    .bind(json!([
        {"id": "second", "order": 2},
        {"id": "first", "order": 1.0}
    ]))
    .execute(&pool)
    .await?;

    let started = start_runbook(
        &pool,
        Some(&products),
        RunbookStart {
            records: Some(&recorded),
            ..req(ok_id)
        },
        now,
    )
    .await?
    .map_err(|r| format!("unexpected refusal: {r}"))?;
    assert_eq!(started.name, "Restart Web");

    let step_execs: Value =
        sqlx::query_scalar(r#"SELECT "stepExecutions" FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(started.execution_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(step_execs[0]["step"]["id"], json!("first"));
    assert_eq!(step_execs[1]["step"]["id"], json!("second"));
    assert_eq!(audit_log.events().len(), 1);

    // 5. Blocked project is refused cleanly.
    let blocked_project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked")
           VALUES ($1, 1, 'Blocked', $2, TRUE)"#,
    )
    .bind(blocked_project)
    .bind(format!("blocked-{}", blocked_project.simple()))
    .execute(&pool)
    .await?;
    assert_eq!(
        start_runbook(
            &pool,
            Some(&products),
            RunbookStart {
                project_id: blocked_project,
                ..req(ok_id)
            },
            now,
        )
        .await?,
        Err(StartRefusal::ProjectBlocked)
    );

    // 5b. When Runbooks is switched off in GlobalConfig.serverProducts, start_runbook refuses
    //     even when callers pass `products = None`.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "serverProducts")
           VALUES ($1, 1, '{"off":["runbooks"]}'::jsonb)
           ON CONFLICT ("_id") DO UPDATE SET "serverProducts" = '{"off":["runbooks"]}'::jsonb"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert_eq!(
        start_runbook(&pool, None, req(ok_id), now).await?,
        Err(StartRefusal::ProductSwitchedOff)
    );
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverProducts" = NULL WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;

    // 6. The queue takes no job: transaction rolls back so no unqueued run or audit entry is written (#21717).
    sqlx::query(r#"ALTER TABLE "ou_jobs" RENAME TO "ou_jobs_away""#)
        .execute(&pool)
        .await?;
    let start = RunbookStart {
        records: Some(&recorded),
        ..req(ok_id)
    };
    let refused = start_runbook(&pool, Some(&products), start, now).await?;
    assert_eq!(refused, Err(StartRefusal::NotQueued));
    let total_runs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#)
            .bind(ok_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(total_runs, 1);
    assert_eq!(audit_log.events().len(), 1);

    Ok(())
}
