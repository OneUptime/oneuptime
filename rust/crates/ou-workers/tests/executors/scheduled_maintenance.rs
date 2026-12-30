//! `ScheduledMaintenance:ChangeStateToOngoing` and `ScheduledMaintenance:ChangeStateToEnded`.

use crate::fixtures::{deps, run_job, run_job_failing, TestResult, WriteHooks};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, PubSubBackend};
use ou_db_pg::{DbError, HookContext, ModelHooks, OnCreate, PgRow};
use ou_runtime::app_metrics::notification::SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT;
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::CACHE_GENERATIONS_CHANNEL;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const TO_ONGOING: &str = "ScheduledMaintenance:ChangeStateToOngoing";
const TO_ENDED: &str = "ScheduledMaintenance:ChangeStateToEnded";
const SUPPRESSION: &str = "monitor-maintenance-suppression-generation";

async fn project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Maintenance', $1) RETURNING _id"#,
    )
    .bind(Uuid::new_v4().to_string())
    .fetch_one(pool)
    .await
}

/// A state of `project` at `order`, flagged as the kinds `flags` names (`s`cheduled,
/// `o`ngoing, `e`nded, `r`esolved).
async fn state(pool: &PgPool, project: Uuid, order: i16, flags: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "ScheduledMaintenanceState"
             (version, "projectId", name, slug, color, "order", "isScheduledState",
              "isOngoingState", "isEndedState", "isResolvedState")
           VALUES (1, $1, $2, $2, '#000000', $3, $4, $5, $6, $7) RETURNING _id"#,
    )
    .bind(project)
    .bind(format!("State {order}"))
    .bind(order)
    .bind(flags.contains('s'))
    .bind(flags.contains('o'))
    .bind(flags.contains('e'))
    .bind(flags.contains('r'))
    .fetch_one(pool)
    .await
}

/// The states of a project that added its own: Draft before Scheduled, Confirmed
/// between Scheduled and Ongoing, Verifying between Ongoing and Ended.
struct States {
    draft: Uuid,
    scheduled: Uuid,
    confirmed: Uuid,
    ongoing: Uuid,
    verifying: Uuid,
    ended: Uuid,
    completed: Uuid,
}

async fn states(pool: &PgPool, project: Uuid) -> Result<States, sqlx::Error> {
    let draft = state(pool, project, 1, "").await?;
    let scheduled = state(pool, project, 2, "s").await?;
    let confirmed = state(pool, project, 3, "").await?;
    let ongoing = state(pool, project, 4, "o").await?;
    let verifying = state(pool, project, 5, "").await?;
    let ended = state(pool, project, 6, "e").await?;
    let completed = state(pool, project, 7, "r").await?;
    Ok(States {
        draft,
        scheduled,
        confirmed,
        ongoing,
        verifying,
        ended,
        completed,
    })
}

/// The built-in states of a project (scheduled, ongoing, ended and completed), and
/// a draft of its own before them when `draft`: a state of its own no event waits
/// in or is in progress in.
async fn built_in_states(
    pool: &PgPool,
    project: Uuid,
    draft: bool,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    if draft {
        state(pool, project, 1, "").await?;
    }
    let scheduled = state(pool, project, 2, "s").await?;
    let ongoing = state(pool, project, 3, "o").await?;
    state(pool, project, 4, "e").await?;
    state(pool, project, 5, "r").await?;
    Ok((scheduled, ongoing))
}

/// An event of `project` in `state`, starting and ending `starts`/`ends` minutes from now.
async fn event(
    pool: &PgPool,
    project: Uuid,
    state: Uuid,
    starts: i32,
    ends: i32,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "ScheduledMaintenance"
             (version, "projectId", title, slug, "currentScheduledMaintenanceStateId",
              "startsAt", "endsAt")
           VALUES (1, $1, 'Upgrade', 'upgrade-' || uuid_generate_v4(), $2,
                   now() + make_interval(mins => $3),
                   now() + make_interval(mins => $4)) RETURNING _id"#,
    )
    .bind(project)
    .bind(state)
    .bind(starts)
    .bind(ends)
    .fetch_one(pool)
    .await
}

async fn current_state(pool: &PgPool, event: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "currentScheduledMaintenanceStateId" FROM "ScheduledMaintenance" WHERE _id = $1"#,
    )
    .bind(event)
    .fetch_one(pool)
    .await
}

/// The event's timeline: each entry's state, whether owners were told, the
/// subscribers' status and whether they are to be told.
async fn timeline(
    pool: &PgPool,
    event: Uuid,
) -> Result<Vec<(Uuid, bool, String, bool)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "scheduledMaintenanceStateId", "isOwnerNotified", "subscriberNotificationStatus",
                  "shouldStatusPageSubscribersBeNotified"
           FROM "ScheduledMaintenanceStateTimeline"
           WHERE "scheduledMaintenanceId" = $1
           ORDER BY "createdAt""#,
    )
    .bind(event)
    .fetch_all(pool)
    .await
}

/// Starts the events waiting in the scheduled state or a state of the project's
/// own placed after it, whose Starts At has passed: a timeline entry for the
/// project's ongoing state (owners to be told, subscribers as the event says),
/// and the event's current state. A draft waits for a person, an event not due
/// yet or deleted is left, an event whose last entry is ongoing already gets no
/// second one, and a project with no ongoing state has its events left.
#[tokio::test]
async fn events_due_to_start_are_moved_to_their_projects_ongoing_state() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let a = project(&pool).await?;
    let s = states(&pool, a).await?;
    let due_scheduled = event(&pool, a, s.scheduled, -60, 60).await?;
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance"
           SET "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing" = false
           WHERE _id = $1"#,
    )
    .bind(due_scheduled)
    .execute(&pool)
    .await?;
    let due_confirmed = event(&pool, a, s.confirmed, -1, 60).await?;
    let draft = event(&pool, a, s.draft, -60, 60).await?;
    let not_yet = event(&pool, a, s.scheduled, 10, 60).await?;
    let deleted = event(&pool, a, s.scheduled, -60, 60).await?;
    sqlx::query(r#"UPDATE "ScheduledMaintenance" SET "deletedAt" = now() WHERE _id = $1"#)
        .bind(deleted)
        .execute(&pool)
        .await?;
    // Its timeline says that it started, and the event itself does not.
    let cut_short = event(&pool, a, s.scheduled, -60, 60).await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStateTimeline"
             (version, "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(a)
    .bind(cut_short)
    .bind(s.ongoing)
    .execute(&pool)
    .await?;
    let b = project(&pool).await?;
    let b_scheduled = state(&pool, b, 1, "s").await?;
    let b_due = event(&pool, b, b_scheduled, -60, 60).await?;

    let (deps, cache) = deps(&pool, Vec::new());
    let mut announced = cache.subscribe(CACHE_GENERATIONS_CHANNEL).await?;
    let result = run_job(&deps, TO_ONGOING, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 3);

    for (moved, notify) in [(due_scheduled, false), (due_confirmed, true)] {
        assert_eq!(current_state(&pool, moved).await?, s.ongoing);
        assert_eq!(
            timeline(&pool, moved).await?,
            [(s.ongoing, false, "Pending".to_string(), notify)]
        );
    }
    for (left, in_state) in [
        (draft, s.draft),
        (not_yet, s.scheduled),
        (deleted, s.scheduled),
        (b_due, b_scheduled),
    ] {
        assert_eq!(current_state(&pool, left).await?, in_state);
    }
    for untouched in [draft, not_yet, deleted, b_due] {
        assert!(timeline(&pool, untouched).await?.is_empty());
    }
    // It goes on with the line it has.
    assert_eq!(current_state(&pool, cut_short).await?, s.ongoing);
    assert_eq!(timeline(&pool, cut_short).await?.len(), 1);

    // Every move has the project's resources under maintenance read again everywhere.
    let token = cache
        .get(&format!("{SUPPRESSION}-{a}"))
        .await?
        .ok_or("the generation was kept")?;
    let message = tokio::time::timeout(Duration::from_secs(10), announced.recv())
        .await?
        .ok_or("the generation was announced")?;
    let message: Value = serde_json::from_str(&message)?;
    assert_eq!(message[0], SUPPRESSION);
    assert_eq!(message[1], a.to_string());
    assert!(message[2].as_str().is_some_and(|sent| sent.contains('-')));
    assert!(token.contains('-'));
    assert_eq!(cache.get(&format!("{SUPPRESSION}-{b}")).await?, None);
    Ok(())
}

/// Ends the events in progress, in the ongoing state or a state of the project's
/// own placed after it, whose Ends At has passed; the events not due yet, and
/// those that have not started, are left.
#[tokio::test]
async fn events_past_their_end_are_moved_to_their_projects_ended_state() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let a = project(&pool).await?;
    let s = states(&pool, a).await?;
    let over = event(&pool, a, s.ongoing, -120, -1).await?;
    let verifying = event(&pool, a, s.verifying, -120, -60).await?;
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance"
           SET "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded" = false
           WHERE _id = $1"#,
    )
    .bind(verifying)
    .execute(&pool)
    .await?;
    let running = event(&pool, a, s.ongoing, -120, 30).await?;
    let confirmed = event(&pool, a, s.confirmed, -120, -60).await?;

    let (deps, _cache) = deps(&pool, Vec::new());
    let result = run_job(&deps, TO_ENDED, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 2);

    for (ended, notify) in [(over, true), (verifying, false)] {
        assert_eq!(current_state(&pool, ended).await?, s.ended);
        assert_eq!(
            timeline(&pool, ended).await?,
            [(s.ended, false, "Pending".to_string(), notify)]
        );
    }
    assert_eq!(current_state(&pool, running).await?, s.ongoing);
    assert_eq!(current_state(&pool, confirmed).await?, s.confirmed);
    Ok(())
}

/// More events than one read takes, in a project with no state of its own: every
/// one is moved.
#[tokio::test]
async fn every_due_event_is_moved_page_after_page() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let a = project(&pool).await?;
    let (scheduled, ongoing) = built_in_states(&pool, a, false).await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
             (version, "projectId", title, slug, "currentScheduledMaintenanceStateId",
              "startsAt", "endsAt")
           SELECT 1, $1, 'Upgrade', 'upgrade-' || n, $2, now() - interval '1 hour',
                  now() + interval '1 hour'
           FROM generate_series(1, 501) n"#,
    )
    .bind(a)
    .bind(scheduled)
    .execute(&pool)
    .await?;

    let (deps, _cache) = deps(&pool, Vec::new());
    let result = run_job(&deps, TO_ONGOING, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 501);
    let started: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "ScheduledMaintenance" WHERE "currentScheduledMaintenanceStateId" = $1"#,
    )
    .bind(ongoing)
    .fetch_one(&pool)
    .await?;
    assert_eq!(started, 501);
    Ok(())
}

/// An event whose move fails is left for the next run, and the events after it
/// are still moved: the run itself does not fail. (The project's draft, a state of
/// its own, is no state an event waits to start in.)
#[tokio::test]
async fn an_event_that_cannot_be_moved_does_not_stop_the_others() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let a = project(&pool).await?;
    let (scheduled, ongoing) = built_in_states(&pool, a, true).await?;
    let first = event(&pool, a, scheduled, -60, 60).await?;
    let second = event(&pool, a, scheduled, -60, 60).await?;
    let (refused, moved) = if first < second {
        (first, second)
    } else {
        (second, first)
    };
    let hooks = Arc::new(WriteHooks {
        refuse_create: Some(("scheduledMaintenanceId", refused.to_string())),
        ..WriteHooks::default()
    });

    let (deps, _cache) = deps(&pool, vec![("ScheduledMaintenanceStateTimeline", hooks)]);
    let result = run_job(&deps, TO_ONGOING, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 1);
    assert_eq!(current_state(&pool, refused).await?, scheduled);
    assert!(timeline(&pool, refused).await?.is_empty());
    assert_eq!(current_state(&pool, moved).await?, ongoing);
    // The move that failed is counted by the state it was moving to
    // (`ScheduledMaintenanceStateChangeFailures`). The counts are this process's, and nextest
    // runs each test in a process of its own.
    let failed = |to: &str| {
        SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT
            .sum_of(&[("scheduled_maintenance.state_change", to)])
    };
    assert_eq!((failed("ongoing"), failed("ended")), (1.0, 0.0));
    Ok(())
}

/// A run stops between events once its time is up; the next run carries on.
#[tokio::test]
async fn a_run_stops_between_events_when_its_time_is_up() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let a = project(&pool).await?;
    let s = states(&pool, a).await?;
    event(&pool, a, s.scheduled, -60, 60).await?;
    event(&pool, a, s.scheduled, -60, 60).await?;
    event(&pool, a, s.confirmed, -60, 60).await?;
    let deadline = JobDeadline::none();
    let hooks = Arc::new(WriteHooks {
        end_on_create: Some(deadline.clone()),
        ..WriteHooks::default()
    });

    let (deps, _cache) = deps(&pool, vec![("ScheduledMaintenanceStateTimeline", hooks)]);
    let result = run_job(&deps, TO_ONGOING, deadline).await?;
    assert_eq!(result.records_processed, 1);
    let left: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "ScheduledMaintenance" WHERE "currentScheduledMaintenanceStateId" <> $1"#,
    )
    .bind(s.ongoing)
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, 2);
    Ok(())
}

/// A run that cannot read the events fails, with the database's error.
#[tokio::test]
async fn a_run_fails_when_the_events_cannot_be_read() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    pool.close().await;
    let err = run_job_failing(&deps, TO_ENDED).await?;
    assert!(matches!(err, HandlerError::Failed(message) if message.contains("closed")));
    Ok(())
}

/// Simulates a person ending/completing an event while the minute job's timeline create
/// follow-ups are still running: inserts a newer timeline row in `user_state`, closes the job's
/// row at the user's `startsAt`, and moves `ScheduledMaintenance.currentScheduledMaintenanceStateId`.
#[derive(Debug)]
struct ConcurrentUserMoveHook {
    pool: PgPool,
    project_id: Uuid,
    event_id: Uuid,
    user_state: Uuid,
}

#[async_trait]
impl ModelHooks for ConcurrentUserMoveHook {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(job_entry_id) = created
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(created);
        };
        let user_at = Utc::now() + ChronoDuration::milliseconds(500);
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceStateTimeline"
               SET "endsAt" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(job_entry_id)
        .bind(user_at)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStateTimeline"
                 ("_id", version, "projectId", "scheduledMaintenanceId",
                  "scheduledMaintenanceStateId", "startsAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $5, $5)"#,
        )
        .bind(Uuid::now_v7())
        .bind(self.project_id)
        .bind(self.event_id)
        .bind(self.user_state)
        .bind(user_at)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        sqlx::query(
            r#"UPDATE "ScheduledMaintenance"
               SET "currentScheduledMaintenanceStateId" = $2,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(self.event_id)
        .bind(self.user_state)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(created)
    }
}

/// If a person ends or completes an event while the minute job is creating its Ongoing/Ended
/// timeline row, the job must neither overwrite `currentScheduledMaintenanceStateId` back nor
/// stamp the person's newer timeline row with an `endsAt` before its `startsAt` (#21646).
#[tokio::test]
async fn a_person_ending_or_completing_during_the_job_is_not_overwritten() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let a = project(&pool).await?;
    let s = states(&pool, a).await?;

    // Case 1: TO_ONGOING races with a person moving the event to Ended.
    let ev_start = event(&pool, a, s.scheduled, -5, 60).await?;
    let hook = Arc::new(ConcurrentUserMoveHook {
        pool: pool.clone(),
        project_id: a,
        event_id: ev_start,
        user_state: s.ended,
    });
    let (deps_start, _) = deps(&pool, vec![("ScheduledMaintenanceStateTimeline", hook)]);
    run_job(&deps_start, TO_ONGOING, JobDeadline::none()).await?;
    assert_eq!(
        current_state(&pool, ev_start).await?,
        s.ended,
        "TO_ONGOING must not overwrite Ended back to Ongoing"
    );
    type TimelineSpanRow = (Uuid, Option<DateTime<Utc>>, Option<DateTime<Utc>>);
    let rows_start: Vec<TimelineSpanRow> = sqlx::query_as(
        r#"SELECT "scheduledMaintenanceStateId", "startsAt", "endsAt"
           FROM "ScheduledMaintenanceStateTimeline"
           WHERE "scheduledMaintenanceId" = $1 AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC"#,
    )
    .bind(ev_start)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows_start.len(), 2, "{rows_start:?}");
    assert_eq!(rows_start[0].0, s.ongoing);
    assert_eq!(rows_start[1].0, s.ended);
    assert_eq!(
        rows_start[1].2, None,
        "Ended row must stay open instead of getting endsAt < startsAt: {rows_start:?}"
    );

    // Case 2: TO_ENDED races with a person moving the event to Completed.
    let ev_end = event(&pool, a, s.ongoing, -120, -5).await?;
    let hook = Arc::new(ConcurrentUserMoveHook {
        pool: pool.clone(),
        project_id: a,
        event_id: ev_end,
        user_state: s.completed,
    });
    let (deps_end, _) = deps(&pool, vec![("ScheduledMaintenanceStateTimeline", hook)]);
    run_job(&deps_end, TO_ENDED, JobDeadline::none()).await?;
    assert_eq!(
        current_state(&pool, ev_end).await?,
        s.completed,
        "TO_ENDED must not overwrite Completed back to Ended"
    );
    let rows_end: Vec<TimelineSpanRow> = sqlx::query_as(
        r#"SELECT "scheduledMaintenanceStateId", "startsAt", "endsAt"
           FROM "ScheduledMaintenanceStateTimeline"
           WHERE "scheduledMaintenanceId" = $1 AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC"#,
    )
    .bind(ev_end)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows_end.len(), 2, "{rows_end:?}");
    assert_eq!(rows_end[0].0, s.ended);
    assert_eq!(rows_end[1].0, s.completed);
    assert_eq!(
        rows_end[1].2, None,
        "Completed row must stay open instead of getting endsAt < startsAt: {rows_end:?}"
    );
    Ok(())
}

/// Simulates a person postponing one queued event and ending another while the job is still
/// processing an earlier event from the same batch.
#[derive(Debug)]
struct PostponeNextEventHook {
    pool: PgPool,
    trigger_event_id: Uuid,
    postponed_event_id: Uuid,
    ended_event_id: Uuid,
    ended_state: Uuid,
}

#[async_trait]
impl ModelHooks for PostponeNextEventHook {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let is_trigger = created
            .get("scheduledMaintenanceId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            == Some(self.trigger_event_id);
        if !is_trigger {
            return Ok(created);
        }
        sqlx::query(
            r#"UPDATE "ScheduledMaintenance"
               SET "startsAt" = now() + interval '8 days',
                   "endsAt" = now() + interval '9 days',
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(self.postponed_event_id)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        sqlx::query(
            r#"UPDATE "ScheduledMaintenance"
               SET "currentScheduledMaintenanceStateId" = $2,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(self.ended_event_id)
        .bind(self.ended_state)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(created)
    }
}

/// An event postponed or moved out of its phase while the job is processing earlier events in
/// the same batch must be skipped when its turn arrives (#21646).
#[tokio::test]
async fn an_event_postponed_or_ended_before_its_turn_is_left_alone() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let a = project(&pool).await?;
    let s = states(&pool, a).await?;
    let mut ids = [
        event(&pool, a, s.scheduled, -60, 60).await?,
        event(&pool, a, s.scheduled, -60, 60).await?,
        event(&pool, a, s.scheduled, -60, 60).await?,
    ];
    ids.sort();
    let [first, postponed, ended_early] = [ids[0], ids[1], ids[2]];

    let hook = Arc::new(PostponeNextEventHook {
        pool: pool.clone(),
        trigger_event_id: first,
        postponed_event_id: postponed,
        ended_event_id: ended_early,
        ended_state: s.ended,
    });
    let (deps, _) = deps(&pool, vec![("ScheduledMaintenanceStateTimeline", hook)]);
    let result = run_job(&deps, TO_ONGOING, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 1);
    assert_eq!(current_state(&pool, first).await?, s.ongoing);
    assert_eq!(current_state(&pool, postponed).await?, s.scheduled);
    assert!(timeline(&pool, postponed).await?.is_empty());
    assert_eq!(current_state(&pool, ended_early).await?, s.ended);
    assert!(timeline(&pool, ended_early).await?.is_empty());
    Ok(())
}
