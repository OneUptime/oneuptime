//! A change of state whose writes PostgreSQL fails in the middle (#17760), with every hook a record
//! has: the line of the timeline, the end of the line before it and the state on the record are
//! written together or not at all, and what earlier versions left apart is put right. So is a page
//! that somebody escalates.

use crate::answering_a_page_pg::escalate_by_link;
use crate::on_call_world::{
    signed_in, Kind, Line, OnCallWorld, Severity, State, TestResult, ADA, BOB, PROJECT,
};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_domain_incidents::register_executors;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use uuid::Uuid;

pub(crate) const PUT_STATES_RIGHT: &str = "Incident:KeepCurrentStateConsistent";
const START_EVENTS: &str = "ScheduledMaintenance:ChangeStateToOngoing";
const END_EVENTS: &str = "ScheduledMaintenance:ChangeStateToEnded";

/// The states of a maintenance event, in their order.
pub(crate) const SCHEDULED: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6601);
pub(crate) const ONGOING: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6602);
pub(crate) const ENDED: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6603);

/// What has a state, and a timeline of its states.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Record {
    Of(Kind),
    Event,
}

pub(crate) const RECORDS: [Record; 5] = [
    Record::Of(Kind::Incident),
    Record::Of(Kind::Alert),
    Record::Of(Kind::IncidentEpisode),
    Record::Of(Kind::AlertEpisode),
    Record::Event,
];

impl Record {
    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::Of(kind) => kind.table(),
            Self::Event => "ScheduledMaintenance",
        }
    }

    /// The column of the state it is in.
    pub(crate) const fn current(self) -> &'static str {
        match self {
            Self::Of(Kind::Incident | Kind::IncidentEpisode) => "currentIncidentStateId",
            Self::Of(_) => "currentAlertStateId",
            Self::Event => "currentScheduledMaintenanceStateId",
        }
    }

    /// Its timeline, with the columns of the record and of the state.
    pub(crate) const fn timeline(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Of(kind) => kind.state_timeline(),
            Self::Event => (
                "ScheduledMaintenanceStateTimeline",
                "scheduledMaintenanceId",
                "scheduledMaintenanceStateId",
            ),
        }
    }

    /// The state it begins in, and the one the tests move it to.
    const fn states(self) -> (Uuid, Uuid) {
        match self {
            Self::Of(kind) => (kind.state(State::Created), kind.state(State::Resolved)),
            Self::Event => (SCHEDULED, ONGOING),
        }
    }

    /// The writes of a change of its state: the table, the statement, and which row it is. They
    /// are of the line it has from now on, of the end of the one before, and of the record.
    pub(crate) fn writes(self) -> [(&'static str, &'static str, String); 3] {
        let timeline = self.timeline().0;
        let current = self.current();
        [
            (timeline, "INSERT", "TRUE".to_string()),
            (
                timeline,
                "UPDATE",
                r#"OLD."endsAt" IS DISTINCT FROM NEW."endsAt""#.to_string(),
            ),
            (
                self.table(),
                "UPDATE",
                format!(r#"OLD."{current}" IS DISTINCT FROM NEW."{current}""#),
            ),
        ]
    }
}

/// Lets the next write of `table` fail, once, that is of a row such as `which` says.
pub(crate) async fn fail_next(
    pool: &PgPool,
    table: &str,
    operation: &str,
    which: &str,
) -> TestResult {
    let sql = format!(
        r#"DROP FUNCTION IF EXISTS fail_once CASCADE;
           DROP SEQUENCE IF EXISTS failures;
           CREATE SEQUENCE failures;
           CREATE FUNCTION fail_once() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             IF nextval('failures') = 1 THEN RAISE EXCEPTION 'the write failed'; END IF;
             RETURN NEW;
           END $$;
           CREATE TRIGGER fail_once BEFORE {operation} ON "{table}"
             FOR EACH ROW WHEN ({which}) EXECUTE FUNCTION fail_once();"#
    );
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// Whether the write that [`fail_next`] speaks of came and failed.
pub(crate) async fn has_failed(pool: &PgPool) -> TestResult<bool> {
    Ok(sqlx::query_scalar("SELECT is_called FROM failures")
        .fetch_one(pool)
        .await?)
}

/// A line of a timeline: its state, when it starts and when it ends.
pub(crate) type StateLine = (Uuid, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

pub(crate) struct World(pub(crate) OnCallWorld);

impl World {
    pub(crate) async fn new() -> TestResult<Option<Self>> {
        let Some(world) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        sqlx::raw_sql(AssertSqlSafe(format!(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color",
                   "order", "isScheduledState", "isOngoingState", "isEndedState")
               VALUES ('{SCHEDULED}', 1, '{PROJECT}', 'Scheduled', 'scheduled', '#dc2626', 1, TRUE, FALSE, FALSE),
                      ('{ONGOING}', 1, '{PROJECT}', 'Ongoing', 'ongoing', '#dc2626', 2, FALSE, TRUE, FALSE),
                      ('{ENDED}', 1, '{PROJECT}', 'Ended', 'ended', '#dc2626', 3, FALSE, FALSE, TRUE);"#
        )))
        .execute(&world.pool)
        .await?;
        Ok(Some(Self(world)))
    }

    /// Opens a record, which pages the people of `policies` where it can.
    pub(crate) async fn open(&self, of: Record, policies: &[Uuid]) -> TestResult<Uuid> {
        match of {
            Record::Of(kind) => self.0.open(kind, Severity::Critical, policies).await,
            Record::Event => {
                let now = Utc::now();
                let event = json!({
                    "projectId": PROJECT,
                    "title": "New disks",
                    "startsAt": now + Duration::hours(1),
                    "endsAt": now + Duration::hours(2),
                });
                self.0.create_row(of.table(), event).await
            }
        }
    }

    /// Ada moves the record to `state`, as its page does.
    pub(crate) async fn move_to(&self, of: Record, record: Uuid, state: Uuid) -> TestResult {
        let (timeline, record_column, state_column) = of.timeline();
        let line = json!({ "projectId": PROJECT, record_column: record, state_column: state });
        self.0
            .create_row_as(timeline, line, &signed_in(ADA))
            .await?;
        Ok(())
    }

    /// The state of the record, and the lines of its timeline, the first first.
    pub(crate) async fn stands(
        &self,
        of: Record,
        record: Uuid,
    ) -> TestResult<(Uuid, Vec<StateLine>)> {
        let (timeline, record_column, state_column) = of.timeline();
        let (table, current) = (of.table(), of.current());
        let state = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "{current}" FROM "{table}" WHERE "_id" = $1"#
        )));
        let lines = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "{state_column}", "startsAt", "endsAt" FROM "{timeline}"
               WHERE "{record_column}" = $1 AND "deletedAt" IS NULL ORDER BY "startsAt""#
        )));
        Ok((
            state.bind(record).fetch_one(&self.0.pool).await?,
            lines.bind(record).fetch_all(&self.0.pool).await?,
        ))
    }

    /// Since when an episode is resolved.
    pub(crate) async fn resolved_at(
        &self,
        of: Kind,
        episode: Uuid,
    ) -> TestResult<Option<DateTime<Utc>>> {
        let table = of.table();
        let resolved_at = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "resolvedAt" FROM "{table}" WHERE "_id" = $1"#
        )));
        Ok(resolved_at.bind(episode).fetch_one(&self.0.pool).await?)
    }

    /// Asserts that the record went from its first state to `state`, once and whole.
    async fn assert_moved(&self, of: Record, record: Uuid, state: Uuid, what: &str) -> TestResult {
        let (current, lines) = self.stands(of, record).await?;
        assert_eq!(current, state, "{what}: {lines:?}");
        let [first, second] = lines.as_slice() else {
            return Err(format!("{what}: not two lines: {lines:?}").into());
        };
        assert_eq!((first.0, second.0), (of.states().0, state), "{what}");
        assert!(second.1.is_some(), "{what}: {lines:?}");
        assert_eq!((first.2, second.2), (second.1, None), "{what}: {lines:?}");
        if let Record::Of(kind @ (Kind::IncidentEpisode | Kind::AlertEpisode)) = of {
            assert!(self.resolved_at(kind, record).await?.is_some(), "{what}");
        }
        Ok(())
    }

    /// `minutes` go by after everything that was written about the record so far.
    pub(crate) async fn time_passes(&self, of: Record, record: Uuid, minutes: i32) -> TestResult {
        let (timeline, record_column, _) = of.timeline();
        let table = of.table();
        for sql in [
            format!(
                r#"UPDATE "{timeline}" SET "createdAt" = "createdAt" - make_interval(mins => $2),
                       "startsAt" = "startsAt" - make_interval(mins => $2),
                       "endsAt" = "endsAt" - make_interval(mins => $2)
                   WHERE "{record_column}" = $1"#
            ),
            format!(
                r#"UPDATE "{table}" SET "updatedAt" = "updatedAt" - make_interval(mins => $2)
                   WHERE "_id" = $1"#
            ),
        ] {
            sqlx::query(AssertSqlSafe(sql))
                .bind(record)
                .bind(minutes)
                .execute(&self.0.pool)
                .await?;
        }
        Ok(())
    }

    /// The timeline says that the record is in `state`, and the record does not know: what an
    /// earlier version left when PostgreSQL failed after the first write of a change.
    pub(crate) async fn write_line_only(
        &self,
        of: Record,
        record: Uuid,
        state: Uuid,
    ) -> TestResult {
        let (timeline, record_column, state_column) = of.timeline();
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{timeline}" ("version", "projectId", "{record_column}", "{state_column}",
                   "startsAt", "createdByUserId")
               VALUES (1, $1, $2, $3, now(), $4)"#
        )))
        .bind(PROJECT)
        .bind(record)
        .bind(state)
        .bind(ADA)
        .execute(&self.0.pool)
        .await?;
        Ok(())
    }

    /// Runs a job as a server does: how many records it changed.
    pub(crate) async fn run_job(&self, name: &str) -> TestResult<u64> {
        let cache = Arc::clone(&self.0.cache) as Arc<dyn CacheBackend>;
        self.run_job_until(name, cache, JobDeadline::none()).await
    }

    /// The same on a server with that `cache`, until `deadline`.
    pub(crate) async fn run_job_until(
        &self,
        name: &str,
        cache: Arc<dyn CacheBackend>,
        deadline: JobDeadline,
    ) -> TestResult<u64> {
        let deps = ExecutorDeps::new(self.0.pool.clone(), Arc::clone(&self.0.service), cache);
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &deps);
        register_executors(&mut registry, &deps);
        let of_its_own = registry.extra_jobs().iter().copied();
        let job = find_job_spec(name, false)
            .or_else(|| of_its_own.into_iter().find(|job| job.name == name))
            .ok_or_else(|| format!("no job {name}"))?;
        let context = WorkerJobContext::new(name, job.queue, json!({}), deadline);
        let ran = registry.resolve(job).execute(job, &context).await?;
        Ok(ran.records_processed)
    }

    /// The status of the record's only run.
    async fn run_status(&self, kind: Kind, record: Uuid) -> TestResult<String> {
        let runs = self.0.runs(kind, record).await?;
        assert_eq!(runs.len(), 1, "{runs:?}");
        Ok(runs[0].status.clone())
    }
}

/// A line of a timeline moves the one record it names. One that names two, a second one beside the
/// value of its ID, moves neither.
#[tokio::test]
async fn a_line_that_names_two_records_moves_neither() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in RECORDS {
        let (timeline, record_column, state_column) = of.timeline();
        let next = of.states().1;
        let (record, other) = (w.open(of, &[]).await?, w.open(of, &[]).await?);
        let before = (w.stands(of, record).await?, w.stands(of, other).await?);
        for second in ["_id", "id"] {
            let mut line = json!({ "projectId": PROJECT, state_column: next });
            line[record_column] = json!({ "_type": "ObjectID", "value": record, second: other });
            let moved = w.0.create_row_as(timeline, line, &signed_in(ADA)).await;
            assert_eq!(
                (w.stands(of, record).await?, w.stands(of, other).await?),
                before,
                "{of:?}"
            );
            let refused = moved.err().map(|error| error.to_string());
            let expected = format!(
                r#"Invalid ID for "{record_column}" in the data: the ObjectID "{record}", which holds more than its value."#
            );
            assert!(
                refused
                    .as_ref()
                    .is_some_and(|refused| refused.starts_with(&expected)),
                "{of:?}: {refused:?}"
            );
        }
    }
    Ok(())
}

/// Each write of a change fails once. The person hears of it, the record and its timeline are as
/// they were, and the same change goes through when they press again.
#[tokio::test]
async fn a_change_of_state_is_written_whole_or_not_at_all() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in RECORDS {
        let (first, next) = of.states();
        for (table, operation, which) in of.writes() {
            let what = format!("{of:?}: {operation} {table}");
            let record = w.open(of, &[]).await?;
            let before = w.stands(of, record).await?;
            assert_eq!((before.0, before.1.len()), (first, 1), "{what}");

            fail_next(&w.0.pool, table, operation, &which).await?;
            let failed = w.move_to(of, record, next).await;
            let error = failed.err().map(|error| error.to_string());
            let error = error.unwrap_or_default();
            assert!(error.contains("the write failed"), "{what}: {error}");
            assert_eq!(w.stands(of, record).await?, before, "{what}");

            w.move_to(of, record, next).await?;
            w.assert_moved(of, record, next, &what).await?;
        }
    }
    Ok(())
}

/// Records that earlier versions left in another state than their timeline says. The job puts
/// each in that state, and its pages end. It leaves alone what is right, and what may still be on
/// its way.
#[tokio::test]
async fn a_record_apart_from_its_timeline_is_put_right_by_the_job() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let policy = w.0.policy("Payments", &[(&[ADA], 30)]).await?;
    for of in RECORDS {
        let next = of.states().1;
        let record = w.open(of, &[policy]).await?;
        let fine = w.open(of, &[]).await?;
        if let Record::Of(kind) = of {
            w.0.wait_for_people(kind, record, 1).await?;
        }
        w.0.settle().await;
        w.time_passes(of, record, 20).await?;
        w.time_passes(of, fine, 20).await?;
        w.write_line_only(of, record, next).await?;
        let as_left = w.stands(of, record).await?;
        assert_eq!((as_left.0, as_left.1.len()), (of.states().0, 2), "{of:?}");

        assert_eq!(w.run_job(PUT_STATES_RIGHT).await?, 0, "{of:?}: on its way");
        assert_eq!(w.stands(of, record).await?, as_left, "{of:?}");

        w.time_passes(of, record, 10).await?;
        let of_the_other = w.stands(of, fine).await?;
        assert_eq!(w.run_job(PUT_STATES_RIGHT).await?, 1, "{of:?}");
        w.assert_moved(of, record, next, &format!("{of:?}")).await?;
        if let Record::Of(kind) = of {
            w.0.settle().await;
            let status = w.run_status(kind, record).await?;
            assert_eq!(status, "Execution Completed", "{of:?}");
        }
        assert_eq!(w.stands(of, fine).await?, of_the_other, "{of:?}");
        w.time_passes(of, record, 10).await?;
        assert_eq!(w.run_job(PUT_STATES_RIGHT).await?, 0, "{of:?}: once");
    }
    Ok(())
}

/// Records whose state was written by an update that did not come to the line of their timeline.
/// The job writes the line.
#[tokio::test]
async fn a_line_that_is_missing_from_a_timeline_is_written_by_the_job() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in RECORDS {
        let next = of.states().1;
        let record = w.open(of, &[]).await?;
        w.time_passes(of, record, 20).await?;
        let (table, current) = (of.table(), of.current());
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "{current}" = $2, "updatedAt" = now() - interval '10 minutes'
               WHERE "_id" = $1"#
        )))
        .bind(record)
        .bind(next)
        .execute(&w.0.pool)
        .await?;

        assert_eq!(w.run_job(PUT_STATES_RIGHT).await?, 1, "{of:?}");
        w.assert_moved(of, record, next, &format!("{of:?}")).await?;
        w.time_passes(of, record, 10).await?;
        assert_eq!(w.run_job(PUT_STATES_RIGHT).await?, 0, "{of:?}: once");
    }
    Ok(())
}

/// A maintenance event that is due starts and ends at the next run of the job, whichever write
/// failed at the one before, and also when an earlier version left it with a timeline that is
/// ahead of it.
#[tokio::test]
async fn an_event_that_is_due_starts_and_ends_at_the_next_run_of_the_job() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let of = Record::Event;
    for write in of.writes().map(Some).into_iter().chain([None]) {
        let event = w.open(of, &[]).await?;
        for (job, due, state, lines) in [
            (START_EVENTS, "startsAt", ONGOING, 2),
            (END_EVENTS, "endsAt", ENDED, 3),
        ] {
            sqlx::query(AssertSqlSafe(format!(
                r#"UPDATE "ScheduledMaintenance" SET "{due}" = now() - interval '1 minute' WHERE "_id" = $1"#
            )))
            .bind(event)
            .execute(&w.0.pool)
            .await?;
            let what = format!("{job}, {write:?}");
            let before = w.stands(of, event).await?;
            match &write {
                Some((table, operation, which)) => {
                    fail_next(&w.0.pool, table, operation, which).await?;
                    assert_eq!(w.run_job(job).await?, 0, "{what}");
                    assert!(has_failed(&w.0.pool).await?, "{what}");
                    assert_eq!(w.stands(of, event).await?, before, "{what}");
                }
                None => w.write_line_only(of, event, state).await?,
            }
            assert_eq!(w.run_job(job).await?, 1, "{what}");
            let (current, of_event) = w.stands(of, event).await?;
            assert_eq!((current, of_event.len()), (state, lines), "{what}");
            let ends: Vec<_> = of_event[..lines - 1].iter().map(|line| line.2).collect();
            let starts: Vec<_> = of_event[1..].iter().map(|line| line.1).collect();
            assert_eq!(ends, starts, "{what}: {of_event:?}");
            assert_eq!(of_event[lines - 1].2, None, "{what}");
            assert_eq!(w.run_job(job).await?, 0, "{what}: once");
        }
    }
    Ok(())
}

/// How many lines of a run say that somebody escalated their page.
fn escalated(lines: &[Line]) -> usize {
    let is_escalated = |line: &&Line| line.status == "Passed On";
    lines.iter().filter(is_escalated).count()
}

/// Ada, alone on her level, escalates her page by the link of its email while one write of it
/// fails. She hears of it, her page is as it was, and when she presses again the next level is
/// paged.
#[tokio::test]
async fn an_escalated_page_is_written_whole_or_not_at_all() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?).0;
    let policy = w.policy("Payments", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    for table in [
        "OnCallDutyPolicyExecutionLogTimeline",
        "UserOnCallLog",
        "UserOnCallLogTimeline",
    ] {
        for kind in Kind::ALL {
            let what = format!("{kind:?}: {table}");
            let record = w.open(kind, Severity::Critical, &[policy]).await?;
            w.wait_for_people(kind, record, 1).await?;
            w.settle().await;

            fail_next(&w.pool, table, "UPDATE", r#"NEW."status" = 'Passed On'"#).await?;
            let (status, said) = escalate_by_link(&w, kind, record, ADA).await?;
            assert!(status.is_server_error(), "{what}: {status} {said}");
            assert!(has_failed(&w.pool).await?, "{what}");
            assert_eq!(escalated(&w.lines(kind, record).await?), 0, "{what}");
            assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{what}");

            let (status, said) = escalate_by_link(&w, kind, record, ADA).await?;
            assert_eq!(status, StatusCode::OK, "{what}: {said}");
            assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Bob"], "{what}");
            assert_eq!(escalated(&w.lines(kind, record).await?), 1, "{what}");
        }
    }
    Ok(())
}
