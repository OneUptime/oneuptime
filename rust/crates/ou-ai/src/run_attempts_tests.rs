use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn failure_kind_and_attempt_outcome_cover_all_variants() {
    for (kind, expected) in [
        (FailureKind::ContextWindow, "ContextWindow"),
        (FailureKind::NotConfigured, "NotConfigured"),
        (FailureKind::LimitReached, "LimitReached"),
        (
            FailureKind::IncidentTokenLimitPaused,
            "IncidentTokenLimitPaused",
        ),
        (
            FailureKind::IncidentTokenLimitUsedUp,
            "IncidentTokenLimitUsedUp",
        ),
        (FailureKind::AlertTokenLimitPaused, "AlertTokenLimitPaused"),
        (FailureKind::AlertTokenLimitUsedUp, "AlertTokenLimitUsedUp"),
        (FailureKind::CreditsUsedUp, "CreditsUsedUp"),
        (FailureKind::ServerStopped, "ServerStopped"),
        (FailureKind::Other, "Other"),
    ] {
        assert_eq!(kind.as_str(), expected);
    }

    assert_eq!(
        FailedAttemptOutcome::Requeued.event_type(),
        Some("AttemptEnded")
    );
    assert_eq!(
        FailedAttemptOutcome::Finalized.event_type(),
        Some("RunFailed")
    );
    assert_eq!(FailedAttemptOutcome::Noop.event_type(), None);
}

#[tokio::test]
async fn last_call_used_global_provider_covers_true_false_missing_and_error() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let run_global = Uuid::new_v4();
    let run_byok = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'RunAttProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ra-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    for rid in [run_global, run_byok] {
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
               VALUES ($1, 1, $2, 'Investigation', 'Running')"#,
        )
        .bind(rid)
        .bind(project_id)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "LlmLog" ("_id", "version", "projectId", "aiRunId", "isGlobalProvider", "status")
           VALUES ($1, 1, $2, $3, TRUE, 'Success'),
                  ($4, 1, $2, $5, FALSE, 'Success')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(run_global)
    .bind(Uuid::new_v4())
    .bind(run_byok)
    .execute(&pool)
    .await?;

    assert!(last_call_used_global_provider(&pool, run_global).await);
    assert!(!last_call_used_global_provider(&pool, run_byok).await);
    assert!(!last_call_used_global_provider(&pool, Uuid::new_v4()).await);

    record_attempt_end(
        &pool,
        project_id,
        run_global,
        "AttemptEnded",
        serde_json::json!({ "outcome": "WillRetry" }),
    )
    .await;
    let event_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_global)
    .fetch_all(&pool)
    .await?;
    assert_eq!(event_ids.len(), 1);
    assert_eq!(event_ids[0].get_version_num(), 7);

    sqlx::query(r#"DROP TABLE "LlmLog" CASCADE"#)
        .execute(&pool)
        .await?;
    assert!(!last_call_used_global_provider(&pool, run_global).await);
    Ok(())
}
