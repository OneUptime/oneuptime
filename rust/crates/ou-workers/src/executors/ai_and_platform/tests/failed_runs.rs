//! What a run of a runbook that OneUptime itself failed leaves in the project's audit log.

use super::*;
use ou_db_pg::RecordingAuditEmitter;

/// A run that stopped making progress and one whose job was lost each leave an entry of
/// OneUptime's in the audit log, while a scheduled run whose queue enqueue fails rolls back
/// atomically leaving neither an orphaned execution nor a failed-start audit entry (#17802,
/// #21717).
#[tokio::test]
async fn a_run_that_oneuptime_fails_is_in_the_audit_log_with_when_and_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        },
    );
    let mut deps = test_deps(&pool);
    deps.service = Arc::new(service);
    let project_id = insert_project(&pool, "Acme", false, false).await?;
    let project = project_id.to_string();
    let steps = json!([{ "id": "s1", "title": "Restart it", "type": "script", "order": 1 }]);
    let runbook = json!({ "name": "Restart the API", "isEnabled": true, "steps": steps });
    let runbook = seed_row(&pool, &project, "Runbook", runbook).await?;
    let now = Utc::now();
    let run = |status: &str, minutes_ago: i64| {
        json!({
            "runbookId": runbook,
            "runbookNameSnapshot": "Restart the API",
            "status": status,
            "updatedAt": now - ChronoDuration::minutes(minutes_ago),
        })
    };
    let stuck = seed_row(&pool, &project, "RunbookExecution", run("Running", 30)).await?;
    let lost = run("Scheduled", 25 * 60);
    let lost = seed_row(&pool, &project, "RunbookExecution", lost).await?;

    let deadline = JobDeadline::none();
    assert_eq!(timeout_stuck_runbook_executions(&deps, &deadline).await?, 1);
    assert_eq!(requeue_lost_scheduled_runbooks(&deps, &deadline).await?, 1);
    // There is no queue to put the next one into.
    sqlx::query(r#"DROP TABLE "ou_jobs""#)
        .execute(&pool)
        .await?;
    let is_started = start_scheduled_runbook_execution(
        &deps,
        pool.begin().await?,
        ScheduledRun {
            project_id,
            runbook_id: Uuid::parse_str(&runbook)?,
            runbook_name: "Restart the API",
            steps: Some(&steps),
            trigger_details: json!({}),
            now,
        },
    )
    .await?;
    assert!(!is_started);
    let total_runs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#)
            .bind(Uuid::parse_str(&runbook)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        total_runs, 2,
        "failed enqueue must roll back the scheduled RunbookExecution insert"
    );

    let told = audit.updates();
    let [of_stuck, of_lost] = told.as_slice() else {
        return Err(format!("one entry for each failed run: {told:?}").into());
    };
    assert_eq!(of_stuck.event.record_id, stuck);
    assert_eq!(of_lost.event.record_id, lost);
    for (entry, status_before, why) in [
        (of_stuck, "Running", "stopped making progress"),
        (of_lost, "Scheduled", "no worker took this run"),
    ] {
        assert_eq!(entry.event.table_name, "RunbookExecution");
        assert_eq!(entry.event.actor_type, "System");
        assert_eq!(entry.event.tenant_id.as_ref(), Some(&project));
        let (status, ended, reason): (String, DateTime<Utc>, String) = sqlx::query_as(
            r#"SELECT "status", "completedAt", "failureReason"
               FROM "RunbookExecution" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&entry.event.record_id)?)
        .fetch_one(&pool)
        .await?;
        assert!(reason.contains(why), "{reason}");
        let before = json!({ "status": status_before, "completedAt": null, "failureReason": null });
        assert_eq!(json!(entry.before), before);
        let after = json!({
            "status": status,
            "completedAt": ended.to_rfc3339_opts(SecondsFormat::Millis, true),
            "failureReason": reason,
        });
        assert_eq!(json!(entry.after), after);
        // Only OneUptime writes these, so an entry holds them because the write names them.
        assert_eq!(
            entry.include_columns,
            ["status", "completedAt", "failureReason"]
        );
    }
    Ok(())
}
