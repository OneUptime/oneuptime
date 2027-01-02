//! Recurring maintenance templates over a real PostgreSQL (#18591): each event of a schedule is
//! created once, together with the time its template waits for next, and one that cannot be
//! created is tried again for as long as its work is not over. A new template begins with its
//! first event, so that one has to be ahead (#20593). One job creates the events of every
//! project's templates: what one of them asks for stops none of the others.

use super::monitor_holds_pg::World;
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, SubsecRound, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_domain_incidents::domain_jobs::schedule_recurring_maintenance_events;
use ou_runtime::job_failures::heard;
use ou_testkit::or_skip;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{Postgres, Transaction};
use std::sync::Arc;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEMPLATE: &str = "ScheduledMaintenanceTemplate";

/// A project whose maintenance is planned by templates.
struct Planned {
    world: World,
    now: DateTime<Utc>,
}

/// How far from now a template's first event is created, starts and ends.
type First = [Duration; 3];

/// Created an hour ago, for work that begins in two hours.
fn today() -> First {
    [Duration::hours(-1), Duration::hours(2), Duration::hours(3)]
}

fn every(unit: &str) -> Value {
    json!({ "_type": "Recurring", "value": { "intervalType": unit, "intervalCount": 1 } })
}

impl Planned {
    async fn start() -> TestResult<Option<Self>> {
        let Some(world) = World::start().await? else {
            return Ok(None);
        };
        let now = Utc::now().trunc_subsecs(0);
        Ok(Some(Self { world, now }))
    }

    /// A template with an event every `unit`, which waits for the one that is created `due` from
    /// now.
    async fn template(&self, unit: &str, first: First, due: Duration) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        self.template_of(self.world.project, id, every(unit), first, due)
            .await?;
        Ok(id)
    }

    async fn template_of(
        &self,
        project: Uuid,
        id: Uuid,
        recurs: Value,
        first: First,
        due: Duration,
    ) -> TestResult {
        let [created, starts, ends] = first.map(|from_now| self.now + from_now);
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceTemplate"
                   ("_id", "version", "projectId", "templateName", "title", "slug", "timezone",
                    "isRecurringEvent", "recurringInterval", "firstEventScheduledAt",
                    "firstEventStartsAt", "firstEventEndsAt", "scheduleNextEventAt")
               VALUES ($1, 1, $2, 'Patches', 'Patches', $3, 'UTC', TRUE, $4, $5, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(project)
        .bind(format!("t-{}", id.simple()))
        .bind(recurs)
        .bind(created)
        .bind(starts)
        .bind(ends)
        .bind(self.now + due)
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    /// Another project of this server, whose maintenance goes through the same states.
    async fn another_project(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Another', $2)"#,
        )
        .bind(id)
        .bind(format!("another-{}", id.simple()))
        .execute(&self.world.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState"
                   ("version", "projectId", "name", "slug", "color", "order", "isScheduledState",
                    "isOngoingState", "isEndedState", "isResolvedState")
               SELECT 1, $1, "name", "slug" || '-another', "color", "order", "isScheduledState",
                      "isOngoingState", "isEndedState", "isResolvedState"
               FROM "ScheduledMaintenanceState" WHERE "projectId" = $2"#,
        )
        .bind(id)
        .bind(self.world.project)
        .execute(&self.world.pool)
        .await?;
        Ok(id)
    }

    /// How many events a project has.
    async fn events_of(&self, project: Uuid) -> TestResult<i64> {
        let events = r#"SELECT count(*) FROM "ScheduledMaintenance" WHERE "projectId" = $1"#;
        Ok(sqlx::query_scalar(events)
            .bind(project)
            .fetch_one(&self.world.pool)
            .await?)
    }

    fn deps(&self) -> ExecutorDeps {
        let cache = Arc::new(LocalCacheBackend::new(100));
        ExecutorDeps::new(self.world.pool.clone(), self.world.service.clone(), cache)
    }

    /// A server that runs the job.
    fn server(&self) -> JoinHandle<Result<u64, String>> {
        let deps = self.deps();
        tokio::spawn(async move {
            schedule_recurring_maintenance_events(&deps, &JobDeadline::none())
                .await
                .map_err(|error| error.to_string())
        })
    }

    /// Runs the job: how many events it created.
    async fn run(&self) -> TestResult<u64> {
        Ok(self.server().await??)
    }

    /// How far from now the template creates its next event.
    async fn waits_for(&self, template: Uuid) -> TestResult<Option<Duration>> {
        let at: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "scheduleNextEventAt" FROM "ScheduledMaintenanceTemplate" WHERE "_id" = $1"#,
        )
        .bind(template)
        .fetch_one(&self.world.pool)
        .await?;
        Ok(at.map(|at| at - self.now))
    }

    /// The project's events, by their title and how far from now they start.
    async fn events(&self) -> TestResult<Vec<(String, Duration)>> {
        let events: Vec<(String, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "title", "startsAt" FROM "ScheduledMaintenance"
               WHERE "projectId" = $1 ORDER BY "startsAt""#,
        )
        .bind(self.world.project)
        .fetch_all(&self.world.pool)
        .await?;
        Ok(events
            .into_iter()
            .map(|(title, at)| (title, at - self.now))
            .collect())
    }

    async fn sql(&self, sql: &'static str) -> TestResult {
        sqlx::raw_sql(sql).execute(&self.world.pool).await?;
        Ok(())
    }

    /// Writes a template's first event, so far from now, past the server.
    async fn move_first_event(&self, template: Uuid, first: First) -> TestResult {
        let [created, starts, ends] = first.map(|from_now| self.now + from_now);
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceTemplate"
               SET "firstEventScheduledAt" = $2, "firstEventStartsAt" = $3, "firstEventEndsAt" = $4
               WHERE "_id" = $1"#,
        )
        .bind(template)
        .bind(created)
        .bind(starts)
        .bind(ends)
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    /// Until this is over, events can be read and not written.
    async fn no_event_is_written(&self) -> TestResult<Transaction<'static, Postgres>> {
        let mut held_up = self.world.pool.begin().await?;
        sqlx::raw_sql(r#"LOCK TABLE "ScheduledMaintenance" IN EXCLUSIVE MODE"#)
            .execute(&mut *held_up)
            .await?;
        Ok(held_up)
    }

    /// Waits until this many servers are held up in the middle of a create.
    async fn until_held_up(&self, servers: i64) -> TestResult {
        for _ in 0..1_500 {
            let held_up: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM pg_locks
                   WHERE NOT granted
                     AND database = (SELECT oid FROM pg_database WHERE datname = current_database())"#,
            )
            .fetch_one(&self.world.pool)
            .await?;
            if held_up >= servers {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Err("the job did not come to write its event".into())
    }
}

fn patches(starts: Duration) -> (String, Duration) {
    ("Patches".to_string(), starts)
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// Refused before it is written, and as it is written. The run that could not create it ends as
/// failed (#12930).
#[tokio::test]
async fn an_event_that_could_not_be_created_is_created_by_the_next_run() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let due = Duration::hours(-1);
    let template = p.template("Week", today(), due).await?;
    for (spoil, mend) in [
        (
            r#"UPDATE "ScheduledMaintenanceState" SET "deletedAt" = NOW() WHERE "isScheduledState""#,
            r#"UPDATE "ScheduledMaintenanceState" SET "deletedAt" = NULL WHERE "isScheduledState""#,
        ),
        (
            r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'the connection was lost'; END $$;
               CREATE TRIGGER refuse BEFORE INSERT ON "ScheduledMaintenance"
               FOR EACH ROW EXECUTE FUNCTION refuse()"#,
            r#"DROP TRIGGER refuse ON "ScheduledMaintenance""#,
        ),
    ] {
        p.sql(spoil).await?;
        let deps = p.deps();
        let endless = JobDeadline::none();
        let (created, failed) = heard(schedule_recurring_maintenance_events(&deps, &endless)).await;
        assert_eq!(created?, 0);
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(failed[0].count, 1);
        assert!(p.events().await?.is_empty());
        assert_eq!(p.waits_for(template).await?, Some(due), "{spoil}");
        p.sql(mend).await?;
    }

    let next_week = Some(due + Duration::days(7));
    for created in [1, 0] {
        assert_eq!(p.run().await?, created);
        assert_eq!(p.events().await?, [patches(Duration::hours(2))]);
        assert_eq!(p.waits_for(template).await?, next_week);
    }
    Ok(())
}

/// The template the job comes to first, in another project than every other.
const FIRST_BY_ID: Uuid = Uuid::from_u128(1);

/// More than a year of work, again in the last year a date can have: the next start is a date, and
/// its end is none.
#[tokio::test]
async fn a_recurrence_that_leaves_the_calendar_stops_no_other_project() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let another = p.another_project().await?;
    let due = Duration::hours(-1);
    let long = [due, Duration::hours(2), Duration::days(400)];
    let years = DateTime::<Utc>::MAX_UTC.year() - (p.now + long[1]).year();
    let far_off = json!({
        "_type": "Recurring",
        "value": { "intervalType": "Year", "intervalCount": years },
    });
    p.template_of(another, FIRST_BY_ID, far_off, long, due)
        .await?;
    let template = p.template("Week", today(), due).await?;

    assert_eq!(p.run().await?, 2);
    assert_eq!(p.events().await?, [patches(Duration::hours(2))]);
    let next_week = Some(due + Duration::days(7));
    assert_eq!(p.waits_for(template).await?, next_week);
    // It had one event, and no other comes before the calendar ends.
    assert_eq!(p.events_of(another).await?, 1);
    assert_eq!(p.waits_for(FIRST_BY_ID).await?, None);
    Ok(())
}

/// Ends the create of every event of a project on an error in OneUptime's own code.
struct PanicsIn(Uuid);

#[async_trait]
impl ModelHooks for PanicsIn {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project = create_by.data.get("projectId").and_then(Value::as_str);
        assert_ne!(project, Some(self.0.to_string().as_str()), "no such sum");
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn a_template_that_ends_on_a_panic_stops_no_other_project() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let another = p.another_project().await?;
    let due = Duration::hours(-1);
    p.template_of(another, FIRST_BY_ID, every("Week"), today(), due)
        .await?;
    let template = p.template("Week", today(), due).await?;

    let mut hooks = p.world.service.hooks().clone();
    hooks.register_additional("ScheduledMaintenance", Arc::new(PanicsIn(another)))?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let mut deps = p.deps();
    deps.service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(p.world.pool.clone(), None)),
        config,
    ));
    let endless = JobDeadline::none();
    let (created, failed) = heard(schedule_recurring_maintenance_events(&deps, &endless)).await;
    assert_eq!(created?, 1);
    assert_eq!(p.events().await?, [patches(Duration::hours(2))]);
    let next_week = Some(due + Duration::days(7));
    assert_eq!(p.waits_for(template).await?, next_week);

    // The run says so, and the next one tries the event again.
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].count, 1);
    assert!(failed[0].first_error.contains("no such sum"), "{failed:?}");
    assert_eq!(p.events_of(another).await?, 0);
    assert_eq!(p.waits_for(FIRST_BY_ID).await?, Some(due));
    assert_eq!(p.run().await?, 1);
    assert_eq!(p.events_of(another).await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_server_that_stops_while_it_creates_an_event_leaves_it_to_the_next_run() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let due = Duration::hours(-1);
    let template = p.template("Week", today(), due).await?;

    let held_up = p.no_event_is_written().await?;
    let server = p.server();
    p.until_held_up(1).await?;
    server.abort();
    assert!(server.await.is_err_and(|stopped| stopped.is_cancelled()));
    held_up.rollback().await?;

    assert_eq!(p.run().await?, 1);
    assert_eq!(p.events().await?, [patches(Duration::hours(2))]);
    let next_week = Some(due + Duration::days(7));
    assert_eq!(p.waits_for(template).await?, next_week);
    Ok(())
}

#[tokio::test]
async fn two_servers_create_an_event_once() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let due = Duration::hours(-1);
    let template = p.template("Week", today(), due).await?;

    let held_up = p.no_event_is_written().await?;
    let servers = [p.server(), p.server()];
    p.until_held_up(2).await?;
    held_up.rollback().await?;
    let mut created = 0;
    for server in servers {
        created += server.await??;
    }

    assert_eq!(created, 1);
    assert_eq!(p.events().await?, [patches(Duration::hours(2))]);
    let next_week = Some(due + Duration::days(7));
    assert_eq!(p.waits_for(template).await?, next_week);
    Ok(())
}

/// No job ran for five days. The template plans three days ahead, so some of the events it was
/// due for are over, one is in progress and the others are still to come.
#[tokio::test]
async fn after_a_time_off_each_event_whose_work_is_not_over_is_created() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let hour = Duration::hours(1);
    let due = -Duration::days(5) - hour;
    let first = [due, due + Duration::days(3), -Duration::days(2) + hour];
    let daily = p.template("Day", first, due).await?;
    // Yesterday's work is over, and the next is in six days.
    let due = -Duration::days(15);
    let weekly = p
        .template("Week", [due, due + hour, due + hour * 2], due)
        .await?;

    assert_eq!(p.run().await?, 4);
    let starts = [-hour, hour * 23, hour * 47, hour * 71];
    assert_eq!(p.events().await?, starts.map(patches));
    assert_eq!(p.waits_for(daily).await?, Some(hour * 23));
    assert_eq!(p.waits_for(weekly).await?, Some(Duration::days(6)));
    assert_eq!(p.run().await?, 0);
    Ok(())
}

/// The page sends the whole schedule with every change of a template.
#[tokio::test]
async fn a_change_of_a_template_keeps_the_event_it_still_has_to_create() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let due = Duration::hours(-1);
    let (corrected, moved) = (
        p.template("Week", today(), due).await?,
        p.template("Week", today(), due).await?,
    );
    let yesterday = [
        Duration::hours(-24),
        Duration::hours(-22),
        Duration::hours(-21),
    ];
    let on_time = p.template("Week", yesterday, Duration::days(6)).await?;

    let [created, starts, ends] = today().map(|from_now| (p.now + from_now).to_rfc3339());
    let as_the_page_sends_it = json!({
        "title": "Security patches",
        "isRecurringEvent": true,
        "recurringInterval": every("Week"),
        "timezone": "UTC",
        "firstEventScheduledAt": created,
        "firstEventStartsAt": starts,
        "firstEventEndsAt": ends,
    });
    p.world
        .update(TEMPLATE, corrected, as_the_page_sends_it)
        .await?;
    assert_eq!(p.waits_for(corrected).await?, Some(due));

    // A new schedule begins with its next event after now.
    let half_an_hour_earlier = p.now + Duration::minutes(90);
    let earlier = json!({ "firstEventStartsAt": half_an_hour_earlier.to_rfc3339() });
    p.world.update(TEMPLATE, moved, earlier).await?;
    let next_week = Some(due + Duration::days(7));
    assert_eq!(p.waits_for(moved).await?, next_week);

    // In one write, each keeps a time of its own.
    let all = UpdateBy::new(
        object(json!({ "projectId": p.world.project })),
        object(json!({ "timezone": "UTC" })),
        p.world.owner(),
    );
    let templates = find_table(TEMPLATE).ok_or("no templates")?;
    p.world.service.update_by(templates, all).await?;
    assert_eq!(p.waits_for(corrected).await?, Some(due));
    assert_eq!(p.waits_for(moved).await?, next_week);
    assert_eq!(p.waits_for(on_time).await?, Some(Duration::days(6)));

    // The next time follows from the schedule, whatever is sent for it.
    let any_time = json!({ "scheduleNextEventAt": (p.now + Duration::days(2)).to_rfc3339() });
    p.world.update(TEMPLATE, on_time, any_time).await?;
    assert_eq!(p.waits_for(on_time).await?, Some(Duration::days(6)));

    assert_eq!(p.run().await?, 1);
    let event = ("Security patches".to_string(), Duration::hours(2));
    assert_eq!(p.events().await?, [event]);
    Ok(())
}

/// The job may move a template's next time on while somebody saves the template: a save writes the
/// time only where it moves it, to each template of one write its own.
#[tokio::test]
async fn a_change_writes_the_next_time_of_a_template_only_where_it_moves() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let due = Duration::hours(-1);
    let (daily, weekly) = (
        p.template("Day", today(), due).await?,
        p.template("Week", today(), due).await?,
    );
    let templates = find_table(TEMPLATE).ok_or("no templates")?;
    let of_all = |change: Value| {
        let project = object(json!({ "projectId": p.world.project }));
        UpdateBy::new(project, object(change), p.world.owner())
    };

    let every_day = of_all(json!({ "recurringInterval": every("Day") }));
    p.world.service.update_by(templates, every_day).await?;
    assert_eq!(p.waits_for(daily).await?, Some(due));
    let tomorrow = Some(due + Duration::days(1));
    assert_eq!(p.waits_for(weekly).await?, tomorrow);

    p.sql(
        r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN RAISE EXCEPTION 'the time was written'; END $$;
           CREATE TRIGGER refuse BEFORE UPDATE OF "scheduleNextEventAt"
           ON "ScheduledMaintenanceTemplate" FOR EACH ROW EXECUTE FUNCTION refuse()"#,
    )
    .await?;
    let same_time_zone = of_all(json!({ "timezone": "UTC" }));
    p.world.service.update_by(templates, same_time_zone).await?;
    Ok(())
}

/// A new template as the page sends it, with its first event so far from now.
fn new_template(p: &Planned, first: First, recurs: bool) -> Map<String, Value> {
    let [created, starts, ends] = first.map(|from_now| (p.now + from_now).to_rfc3339());
    object(json!({
        "projectId": p.world.project,
        "templateName": format!("Patches {}", Uuid::new_v4()),
        "title": "Patches",
        "isRecurringEvent": recurs,
        "recurringInterval": every("Week"),
        "timezone": "UTC",
        "firstEventScheduledAt": created,
        "firstEventStartsAt": starts,
        "firstEventEndsAt": ends,
    }))
}

#[tokio::test]
async fn a_new_template_that_recurs_begins_with_a_first_event_that_is_ahead() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let templates = find_table(TEMPLATE).ok_or("no templates")?;
    let minutes = |first: [i64; 3]| first.map(Duration::minutes);
    let year = 365 * 24 * 60;
    let (scheduled, start) = (
        "Scheduled time should be in the future.",
        "Start date should be in the future.",
    );
    let passed = [
        // The minute it is as the form is filled in, for work that starts tonight.
        (minutes([0, 120, 180]), scheduled),
        (minutes([-60, 120, 180]), scheduled),
        (minutes([-60, -30, 60]), start),
        // Another year in one of the pickers, and in all.
        (minutes([60, 120 - year, 180]), start),
        (minutes([60 - year, 120 - year, 180 - year]), start),
    ];
    let writers = [p.world.owner(), InteractionProps::root()];
    for (first, said) in passed {
        for writer in &writers {
            let create = CreateBy::new(new_template(&p, first, true), writer.clone());
            let refusal = p.world.service.create_with(templates, create).await;
            assert!(
                matches!(&refusal, Err(DbError::BadData(words)) if words == said),
                "{first:?}: {:?}",
                refusal.map(|created| created.record)
            );
        }
        // One that does not recur is kept with any times: it plans nothing by them.
        let create = CreateBy::new(new_template(&p, first, false), p.world.owner());
        let created = p.world.service.create_with(templates, create).await?;
        let next = created.record.get("scheduleNextEventAt");
        assert!(next.is_none_or(Value::is_null), "{first:?}: {next:?}");
    }
    // Over before it starts is what the times say of each other.
    let create = CreateBy::new(
        new_template(&p, minutes([60, 120, 180 - year]), true),
        p.world.owner(),
    );
    let refusal = p.world.service.create_with(templates, create).await;
    assert!(
        matches!(&refusal, Err(DbError::BadData(words)) if words.contains("End")),
        "{:?}",
        refusal.map(|created| created.record)
    );

    let ahead = minutes([60, 120, 180]);
    let create = CreateBy::new(new_template(&p, ahead, true), p.world.owner());
    let created = p.world.service.create_with(templates, create).await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    let template = Uuid::parse_str(id.ok_or("no ID")?)?;
    assert_eq!(p.waits_for(template).await?, Some(ahead[0]));

    // Once its first event is over, a change goes through, and the schedule goes on.
    let nine_days_ago = today().map(|from_now| from_now - Duration::days(9));
    p.move_first_event(template, nine_days_ago).await?;
    let renamed = json!({ "title": "Security patches", "isRecurringEvent": true });
    p.world.update(TEMPLATE, template, renamed).await?;
    let next = nine_days_ago[0] + Duration::days(14);
    assert_eq!(p.waits_for(template).await?, Some(next));
    Ok(())
}

/// A job counts on from the dates a template holds, so those the calendar does not hold are
/// refused as they are saved, in words that name the field.
#[tokio::test]
async fn a_date_past_the_calendar_is_refused_as_it_is_saved() -> TestResult {
    let p = or_skip!(Planned::start().await?);
    let templates = find_table(TEMPLATE).ok_or("no templates")?;
    let tomorrow = [25, 26, 27].map(Duration::hours);
    let new = |changes: &[(&str, &str)]| {
        let mut template = new_template(&p, tomorrow, true);
        template.extend(
            changes
                .iter()
                .map(|(column, date)| ((*column).to_string(), json!(date))),
        );
        template
    };
    // 31 December 9999, 23:59 in New York: what the Dashboard sends for "for ever".
    let for_ever = ("firstEventEndsAt", "+010000-01-01T04:59:00.000Z");
    let create = CreateBy::new(new(&[for_ever]), p.world.owner());
    let kept = p.world.service.create_with(templates, create).await?;
    let kept = Uuid::parse_str(kept.record["_id"].as_str().ok_or("no ID")?)?;

    let (start, end) = ("firstEventStartsAt", "firstEventEndsAt");
    for dates in [
        vec![(end, "+262142-12-31T00:00:00Z")],
        vec![(end, "+010000-01-03T00:00:00.000Z")],
        vec![
            (start, "+262142-04-20T10:00:00Z"),
            (end, "+262142-05-05T10:00:00Z"),
        ],
    ] {
        let is_named = |refusal: &Result<(), DbError>| {
            dates.iter().any(|(column, _)| {
                let said = format!("{column} must be a date from the year 1 to the year 9999.");
                matches!(refusal, Err(DbError::BadData(words)) if *words == said)
            })
        };
        for writer in [p.world.owner(), InteractionProps::root()] {
            let create = CreateBy::new(new(&dates), writer);
            let refusal = p.world.service.create_with(templates, create).await;
            let refusal = refusal.map(|_| ());
            assert!(is_named(&refusal), "{dates:?}: {refusal:?}");
        }
        let change = dates.iter().map(|(column, date)| (*column, json!(date)));
        let refusal = p.world.update(TEMPLATE, kept, change.collect()).await;
        assert!(is_named(&refusal), "{dates:?}: {refusal:?}");
    }
    Ok(())
}
