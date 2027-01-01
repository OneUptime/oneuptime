//! A runbook's schedule starts one run for each of its times, also when the server stops or the
//! database fails on the way (#18842).

use super::*;
use chrono::SubsecRound;

/// Once a year, so that nothing falls due by itself while a test runs.
const YEARLY: &str = "0 0 1 1 *";

/// A runbook with a yearly schedule that has its next run wait for the one before it.
async fn scheduled(
    pool: &sqlx::PgPool,
    project: Uuid,
    name: &str,
    next: Option<DateTime<Utc>>,
    queued: Option<DateTime<Utc>>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let runbook = json!({
        "name": name, "isEnabled": true, "isScheduleEnabled": true, "scheduleCron": YEARLY,
        "scheduleOverlapPolicy": "RunAfter", "scheduleNextRunAt": next,
        "scheduleQueuedRunAt": queued,
        "steps": [{ "id": "check", "title": "Check", "type": "Manual" }],
    });
    let id = seed_row(pool, &project.to_string(), "Runbook", runbook).await?;
    Ok(id.parse()?)
}

/// The runs cannot be read, and then the server stops when it has taken the time off the schedule
/// and writes the run. The time is still due, or the run still waits: the next look starts it, and
/// the one after that starts nothing.
#[tokio::test]
async fn a_look_that_is_cut_short_leaves_the_run_to_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = insert_project(&pool, "Acme", false, false).await?;
    let (deps, deadline) = (test_deps(&pool), JobDeadline::none());
    let look = || start_scheduled_runbooks(&deps, &deadline);
    let time = Utc::now().trunc_subsecs(3) - ChronoDuration::minutes(2);
    let next = compute_next_runbook_run(Some(YEARLY), None, Utc::now());
    for (name, next, queued) in [("Due", Some(time), None), ("Waiting", next, Some(time))] {
        let runbook = scheduled(&pool, project, name, next, queued).await?;

        sqlx::query(r#"ALTER TABLE "RunbookExecution" RENAME TO "RunbookExecution away""#)
            .execute(&pool)
            .await?;
        assert!(look().await.is_err(), "{name}");
        sqlx::query(r#"ALTER TABLE "RunbookExecution away" RENAME TO "RunbookExecution""#)
            .execute(&pool)
            .await?;

        let mut other = pool.begin().await?;
        sqlx::query(r#"LOCK TABLE "RunbookExecution" IN EXCLUSIVE MODE"#)
            .execute(&mut *other)
            .await?;
        let cut_short = tokio::time::timeout(Duration::from_secs(1), look()).await;
        assert!(cut_short.is_err(), "{name}: {cut_short:?}");
        other.rollback().await?;

        assert_eq!(look().await?, 1, "{name}");
        assert_eq!(look().await?, 0, "{name}");
        let runs: Vec<String> = sqlx::query_scalar(
            r#"SELECT "triggerDetails"->>'scheduledFor' FROM "RunbookExecution"
               WHERE "runbookId" = $1"#,
        )
        .bind(runbook)
        .fetch_all(&pool)
        .await?;
        let time = time.to_rfc3339_opts(SecondsFormat::Millis, true);
        assert_eq!(runs, [time], "{name}");
    }
    Ok(())
}

/// Each step of the look fails for the runbooks of one project: to set a schedule's next time, to
/// start a run that is due, to start one that waited, and to write down that one waits. Those of
/// the other project have their turn all the same, and the first have theirs with the next look.
#[tokio::test]
async fn a_runbook_that_cannot_be_looked_at_holds_up_no_other() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (deps, deadline) = (test_deps(&pool), JobDeadline::none());
    let next = compute_next_runbook_run(Some(YEARLY), None, Utc::now());
    let minutes_ago =
        |minutes| Some(Utc::now().trunc_subsecs(3) - ChronoDuration::minutes(minutes));
    // The longer due and the longer waiting come first.
    let (of_held, of_free) = (minutes_ago(3), minutes_ago(2));
    for (kind, time) in [("Held", of_held), ("Free", of_free)] {
        let project = insert_project(&pool, kind, false, false).await?;
        for (what, next, queued) in [
            ("busy", time, None),
            ("due", time, None),
            ("new", None, None),
            ("waiting", next, time),
        ] {
            let name = format!("{kind} {what}");
            let runbook = scheduled(&pool, project, &name, next, queued).await?;
            if what == "busy" {
                let run = json!({
                    "runbookId": runbook, "runbookNameSnapshot": name, "status": "Running",
                    "triggerType": "Manual",
                });
                seed_row(&pool, &project.to_string(), "RunbookExecution", run).await?;
            }
        }
    }
    for sql in [
        r#"ALTER TABLE "RunbookExecution" ADD CONSTRAINT held
           CHECK ("runbookNameSnapshot" NOT IN ('Held due', 'Held waiting'))"#,
        r#"ALTER TABLE "Runbook" ADD CONSTRAINT held
           CHECK ((name <> 'Held new' OR "scheduleNextRunAt" IS NULL)
                  AND (name <> 'Held busy' OR "scheduleQueuedRunAt" IS NULL))"#,
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }

    // Of each runbook: its next time, the time that waits, and the runs its schedule started.
    type Schedule = (String, Option<DateTime<Utc>>, Option<DateTime<Utc>>, i64);
    let schedules = || async {
        sqlx::query_as::<_, Schedule>(
            r#"SELECT r.name, r."scheduleNextRunAt", r."scheduleQueuedRunAt",
                      (SELECT count(*) FROM "RunbookExecution" e
                       WHERE e."runbookId" = r."_id" AND e."triggerType" = 'Schedule')
               FROM "Runbook" r ORDER BY r.name"#,
        )
        .fetch_all(&pool)
        .await
    };
    let done_for = |kind: &str, time| -> [Schedule; 4] {
        [
            (format!("{kind} busy"), next, time, 0),
            (format!("{kind} due"), next, None, 1),
            (format!("{kind} new"), next, None, 0),
            (format!("{kind} waiting"), next, None, 1),
        ]
    };
    let still_to_do: [Schedule; 4] = [
        ("Held busy".to_string(), of_held, None, 0),
        ("Held due".to_string(), of_held, None, 0),
        ("Held new".to_string(), None, None, 0),
        ("Held waiting".to_string(), next, of_held, 0),
    ];
    assert_eq!(start_scheduled_runbooks(&deps, &deadline).await?, 3);
    let after_the_first = [done_for("Free", of_free), still_to_do].concat();
    assert_eq!(schedules().await?, after_the_first);

    for sql in [
        r#"ALTER TABLE "RunbookExecution" DROP CONSTRAINT held"#,
        r#"ALTER TABLE "Runbook" DROP CONSTRAINT held"#,
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    let done = [done_for("Free", of_free), done_for("Held", of_held)].concat();
    for handled in [3, 0] {
        let look = start_scheduled_runbooks(&deps, &deadline).await?;
        assert_eq!(look, handled);
        assert_eq!(schedules().await?, done);
    }
    Ok(())
}

/// The steps of as many runbooks of one project as a look takes cannot be read, and these are due
/// the longest. Their times pass, and the next look starts the runbook of another project.
#[tokio::test]
async fn runbooks_that_cannot_be_read_hold_up_no_other() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (deps, deadline) = (test_deps(&pool), JobDeadline::none());
    let minutes_ago = |minutes| Some(Utc::now() - ChronoDuration::minutes(minutes));
    let project = insert_project(&pool, "Unreadable", false, false).await?;
    for n in 0..RUNBOOK_SCHEDULER_BATCH_SIZE {
        let name = format!("Unreadable {n}");
        scheduled(&pool, project, &name, minutes_ago(3), None).await?;
    }
    let next = compute_next_runbook_run(Some(YEARLY), None, Utc::now());
    scheduled(&pool, project, "Waiting", next, minutes_ago(3)).await?;
    sqlx::query(r#"UPDATE "Runbook" SET "steps" = '[1e400]'"#)
        .execute(&pool)
        .await?;
    let project = insert_project(&pool, "Acme", false, false).await?;
    scheduled(&pool, project, "Due", minutes_ago(2), None).await?;

    for started in [0, 1, 0] {
        let look = start_scheduled_runbooks(&deps, &deadline).await?;
        assert_eq!(look, started);
    }
    let still_to_do: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Runbook"
           WHERE "scheduleNextRunAt" <= now() OR "scheduleQueuedRunAt" IS NOT NULL"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(still_to_do, 0);
    Ok(())
}
