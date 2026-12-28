//! The records that an episode takes along when somebody acknowledges or resolves it, and the
//! alerts that an incident takes along (#18561). They move together, and nobody is paged about them
//! any more, before anything else is done. What else their moves set off comes behind the request,
//! and those that cannot move then do so a little later.

use crate::alert_incident_rules_pg::refuse_rows;
use crate::failed_starts_pg::run_sql;
use crate::on_call_world::{
    signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, CAT, PROJECT,
};
use crate::rules_on_change_pg::{object, run_follow_up_jobs, worker_with_service};
use ou_db_pg::{find_table, CreateBy, InteractionProps};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio::time::{sleep, timeout, Instant};
use uuid::Uuid;

/// Longer than anything here takes that nobody holds up.
const SOON: Duration = Duration::from_secs(60);

/// How a record stands whose people are being paged.
const PAGED: &str = "Created until now, is Created, run goes on, page goes on, told 0";

/// How a record stands that moved to `state`, once its feed said so `told` times.
fn moved_to(state: &str, told: usize) -> String {
    format!("Created, {state} until now, is {state}, run is over, page is over, told {told}")
}

/// A project whose alerts follow the incidents they are linked to.
struct World {
    w: OnCallWorld,
    /// Pages Ada at once, and again after ten minutes.
    policy: Uuid,
    /// Connections that nothing of the server's waits for.
    aside: PgPool,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some(w) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        w.notify(ADA, 10).await?;
        let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
        run_sql(
            &w,
            r#"UPDATE "Project" SET "acknowledgeLinkedAlertsWhenIncidentAcknowledged" = true,
                   "resolveLinkedAlertsWhenIncidentResolved" = true;
               CREATE FUNCTION id_of_copy(id uuid, number int) RETURNS uuid LANGUAGE sql AS
               $$ SELECT md5(number || id::text)::uuid $$"#,
        )
        .await?;
        let options = w.pool.connect_options().as_ref().clone();
        let aside = PgPoolOptions::new()
            .max_connections(3)
            .connect_with(options)
            .await?;
        Ok(Some(Self { w, policy, aside }))
    }

    /// Opens a record about which Ada is paged.
    async fn open(&self, kind: Kind) -> TestResult<Uuid> {
        let critical = Severity::Critical;
        let record = self.w.open(kind, critical, &[self.policy]).await?;
        assert_eq!(self.w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        Ok(record)
    }

    /// Links an alert about which Ada is paged to `incident`.
    async fn linked_to(&self, incident: Uuid) -> TestResult<Uuid> {
        let alert = self.open(Kind::Alert).await?;
        let link = json!({ "projectId": PROJECT, "incidentId": incident, "alertId": alert });
        self.w.create_row("IncidentAlert", link).await?;
        Ok(alert)
    }

    /// Adds `count` copies of the rows of `table` whose `column` is `id`. The columns `other` name
    /// the copies of the rows that they named.
    async fn copy_rows(
        &self,
        table: &str,
        (column, id): (&str, Uuid),
        other: &[&str],
        count: usize,
    ) -> TestResult {
        let mut other: Vec<String> = (other.iter())
            .map(|column| format!(r#"'{column}', id_of_copy(one."{column}", number)"#))
            .collect();
        if table == "Incident" {
            // No two have the same.
            other.push(r#"'slug', id_of_copy(one."_id", number)"#.to_string());
        }
        let sql = format!(
            r#"INSERT INTO "{table}"
               SELECT other.* FROM "{table}" one, generate_series(1, {count}) number,
                   jsonb_populate_record(one, jsonb_build_object({})) other
               WHERE one."{column}" = '{id}'"#,
            other.join(", ")
        );
        run_sql(&self.w, &sql).await
    }

    /// `record` and others like it, `count` in all: each was opened as it was, is in the same
    /// episode, and has a run and a page of its own.
    async fn and_others_like(
        &self,
        kind: Kind,
        record: Uuid,
        count: usize,
    ) -> TestResult<Vec<Uuid>> {
        // What its opening left to do or told is none of these tests'.
        self.w.settle().await;
        let (timeline, record_column, _) = kind.state_timeline();
        let feed = format!(
            r#"DELETE FROM "ou_jobs"; DELETE FROM "{}Feed" WHERE "{record_column}" = '{record}'"#,
            kind.table()
        );
        run_sql(&self.w, &feed).await?;
        let (memberships, member_column) = kind.membership();
        let paged_about = kind.triggered_by();
        for (table, column, other) in [
            (kind.table(), "_id", None),
            (timeline, record_column, None),
            (memberships, member_column, None),
            ("OnCallDutyPolicyExecutionLog", paged_about, None),
            (
                "UserOnCallLog",
                paged_about,
                Some("onCallDutyPolicyExecutionLogId"),
            ),
        ] {
            let other: Vec<&str> = ["_id", column].into_iter().chain(other).collect();
            self.copy_rows(table, (column, record), &other, count - 1)
                .await?;
        }
        let others: Vec<Uuid> =
            sqlx::query_scalar("SELECT id_of_copy($1, number) FROM generate_series(1, $2) number")
                .bind(record)
                .bind(i32::try_from(count - 1)?)
                .fetch_all(&self.aside)
                .await?;
        Ok([record].into_iter().chain(others).collect())
    }

    /// An episode of `count` alerts, and these.
    async fn episode_of_alerts(&self, count: usize) -> TestResult<(Uuid, Vec<Uuid>)> {
        let alert = self.open(Kind::Alert).await?;
        let episode = self.w.open_episode_of(Kind::Alert, &[alert], &[]).await?;
        let alerts = self.and_others_like(Kind::Alert, alert, count).await?;
        Ok((episode, alerts))
    }

    /// Keeps `tables` from being written until the answer is dropped.
    async fn hold_up(&self, tables: &[&str]) -> TestResult<Transaction<'static, Postgres>> {
        let mut somebody = self.aside.begin().await?;
        for table in tables {
            let lock = format!(r#"LOCK TABLE "{table}" IN SHARE MODE"#);
            sqlx::query(AssertSqlSafe(lock))
                .execute(&mut *somebody)
                .await?;
        }
        Ok(somebody)
    }

    /// Cat moves a record to `state`, and has her answer soon.
    async fn move_to(&self, kind: Kind, record: Uuid, state: State) -> TestResult {
        let by_cat = signed_in(CAT);
        timeout(SOON, self.w.move_to(kind, record, state, &by_cat)).await?
    }

    /// Opens an episode again, as a grouping rule does when another alert comes.
    async fn open_again(&self, episode: Uuid) -> TestResult {
        let kind = Kind::AlertEpisode;
        let (timeline, record_column, state_column) = kind.state_timeline();
        let line = json!({ "projectId": PROJECT, record_column: episode,
            state_column: kind.state(State::Created) });
        let mut create_by = CreateBy::new(object(line), InteractionProps::root());
        create_by.misc_data_props = object(json!({ "isGroupingRuleReopen": true }));
        let timeline = find_table(timeline).ok_or("no such table")?;
        self.w.service.create_with(timeline, create_by).await?;
        self.w.settle().await;
        Ok(())
    }

    /// How the records stand, and how many of them so, most of them first: the states they were in,
    /// the one they are in, whether they still page, and how often their feed says that they moved,
    /// or others with them.
    async fn standing(&self, kind: Kind, records: &[Uuid]) -> TestResult<Vec<(String, i64)>> {
        let table = kind.table();
        let (timeline, record_column, state_column) = kind.state_timeline();
        let (paged_about, current) = (kind.triggered_by(), kind.state_column());
        let states = if kind.is_of_alerts() {
            "AlertState"
        } else {
            "IncidentState"
        };
        let event = format!("{}{}FeedEventType", table[..1].to_lowercase(), &table[1..]);
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "stands", count(*) FROM (
                   SELECT concat_ws(', ',
                       (SELECT string_agg(was."name" || CASE WHEN line."endsAt" IS NULL
                                   THEN ' until now' ELSE '' END, ', ' ORDER BY line."startsAt")
                        FROM "{timeline}" line JOIN "{states}" was ON was."_id" = line."{state_column}"
                        WHERE line."{record_column}" = record."_id" AND line."deletedAt" IS NULL),
                       'is ' || state."name",
                       'run ' || CASE WHEN run."status" = 'Execution Completed'
                           THEN 'is over' ELSE 'goes on' END,
                       'page ' || CASE WHEN page."status" = 'Completed'
                           THEN 'is over' ELSE 'goes on' END,
                       'told ' || (SELECT count(*) FROM "{table}Feed" entry
                                   WHERE entry."{record_column}" = record."_id"
                                     AND entry."{event}" = '{table}StateChanged')) AS "stands"
                   FROM "{table}" record
                   JOIN "{states}" state ON state."_id" = record."{current}"
                   JOIN "OnCallDutyPolicyExecutionLog" run ON run."{paged_about}" = record."_id"
                   JOIN "UserOnCallLog" page ON page."{paged_about}" = record."_id"
                   WHERE record."_id" = ANY($1)) each
               GROUP BY "stands" ORDER BY count(*) DESC, "stands""#
        )))
        .bind(records)
        .fetch_all(&self.aside)
        .await?)
    }

    /// Waits until all of the records stand so.
    async fn wait_until(&self, kind: Kind, records: &[Uuid], stands: String) -> TestResult {
        let all = [(stands, i64::try_from(records.len())?)];
        let deadline = Instant::now() + SOON;
        loop {
            let now = self.standing(kind, records).await?;
            if now == all {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("{now:?}, and not {all:?}").into());
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    /// What the episode's feed says of its moves.
    async fn told_of_episode(&self, episode: Uuid) -> TestResult<Vec<String>> {
        let told = r#"SELECT "feedInfoInMarkdown" FROM "AlertEpisodeFeed"
                      WHERE "alertEpisodeId" = $1
                        AND "alertEpisodeFeedEventType" = 'EpisodeStateChanged'
                      ORDER BY "postedAt", "createdAt""#;
        Ok(sqlx::query_scalar(told)
            .bind(episode)
            .fetch_all(&self.aside)
            .await?)
    }

    async fn jobs_left(&self) -> TestResult<i64> {
        let sql = r#"SELECT count(*) FROM "ou_jobs" WHERE "status" IN ('queued', 'running')"#;
        Ok(sqlx::query_scalar(sql).fetch_one(&self.aside).await?)
    }
}

/// The feeds of the alerts are held up, and somebody is changing one of the alerts: Cat has her
/// answer all the same, and by then nobody is paged about the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_episode_ends_the_pages_about_its_alerts_before_all_else_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let kind = Kind::Alert;
    let (episode, alerts) = world.episode_of_alerts(500).await?;
    assert_eq!(
        world.standing(kind, &alerts).await?,
        [(PAGED.to_string(), 500)]
    );

    let mut somebody = world.hold_up(&["AlertFeed"]).await?;
    sqlx::query(r#"SELECT 1 FROM "Alert" WHERE "_id" = $1 FOR UPDATE"#)
        .bind(alerts[250])
        .execute(&mut *somebody)
        .await?;
    world
        .move_to(Kind::AlertEpisode, episode, State::Acknowledged)
        .await?;
    assert_eq!(
        world.standing(kind, &alerts).await?,
        [(moved_to("Acknowledged", 0), 499), (PAGED.to_string(), 1),]
    );

    somebody.rollback().await?;
    world.w.settle().await;
    assert_eq!(
        world.standing(kind, &alerts).await?,
        [(moved_to("Acknowledged", 1), 500)]
    );
    assert_eq!(world.jobs_left().await?, 0);
    Ok(())
}

/// The incidents of an episode take the alerts linked to them along, as an incident does by itself.
/// All of them have moved before the first feed says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn linked_alerts_move_before_a_feed_tells_of_any_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.w;
    let count = 60;
    let resolved = |told| moved_to("Resolved", told);

    // Each incident of the episode has one alert.
    let incident = world.open(Kind::Incident).await?;
    let alert = world.linked_to(incident).await?;
    let (kind, records) = (Kind::Incident, [incident]);
    let episode = w.open_episode_of(kind, &records, &[]).await?;
    let incidents = world.and_others_like(kind, incident, count).await?;
    let alerts = world.and_others_like(Kind::Alert, alert, count).await?;
    let ends = ["_id", "incidentId", "alertId"];
    world
        .copy_rows("IncidentAlert", ("alertId", alert), &ends, count - 1)
        .await?;
    let somebody = world.hold_up(&["IncidentFeed", "AlertFeed"]).await?;
    world
        .move_to(Kind::IncidentEpisode, episode, State::Resolved)
        .await?;
    assert_eq!(
        world.standing(Kind::Incident, &incidents).await?,
        [(resolved(0), 60)]
    );
    world.wait_until(Kind::Alert, &alerts, resolved(0)).await?;
    somebody.rollback().await?;
    w.settle().await;
    // An incident says that it moved, and that its alert did.
    for (kind, records, told) in [(Kind::Incident, &incidents, 2), (Kind::Alert, &alerts, 1)] {
        let standing = world.standing(kind, records).await?;
        assert_eq!(standing, [(resolved(told), 60)], "{kind:?}");
    }

    // This one has many.
    let incident = world.open(Kind::Incident).await?;
    let alert = world.linked_to(incident).await?;
    let alerts = world.and_others_like(Kind::Alert, alert, count).await?;
    let ends = ["_id", "alertId"];
    world
        .copy_rows("IncidentAlert", ("alertId", alert), &ends, count - 1)
        .await?;
    let somebody = world.hold_up(&["AlertFeed"]).await?;
    world
        .move_to(Kind::Incident, incident, State::Resolved)
        .await?;
    world.wait_until(Kind::Alert, &alerts, resolved(0)).await?;
    somebody.rollback().await?;
    w.settle().await;
    let standing = world.standing(Kind::Alert, &alerts).await?;
    assert_eq!(standing, [(resolved(1), 60)]);
    assert_eq!(world.jobs_left().await?, 0);
    Ok(())
}

/// The database refuses to move some alerts of an episode. The others move at once, and these with
/// the job of the episode's change, unless somebody opened the episode again by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn alerts_that_cannot_move_with_their_episode_follow_it_later_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.w;
    let kind = Kind::Alert;
    let worker = worker_with_service(w, &w.service).await?;
    for is_open_again in [false, true] {
        let (episode, alerts) = world.episode_of_alerts(40).await?;
        let refused: Vec<String> = [0, 17, 18, 39]
            .map(|at: usize| format!("'{}'", alerts[at]))
            .to_vec();
        let only = format!(r#"NEW."alertId" IN ({})"#, refused.join(", "));
        refuse_rows(&w.pool, "AlertStateTimeline", &only).await?;
        world
            .move_to(Kind::AlertEpisode, episode, State::Acknowledged)
            .await?;
        w.settle().await;
        let but_four = [(moved_to("Acknowledged", 1), 36), (PAGED.to_string(), 4)];
        assert_eq!(world.standing(kind, &alerts).await?, but_four);
        let told = world.told_of_episode(episode).await?;
        assert!(told.concat().contains("**40 alerts** in it"), "{told:?}");
        assert_eq!(world.jobs_left().await?, 1);

        run_sql(w, r#"DROP TRIGGER is_busy ON "AlertStateTimeline""#).await?;
        if is_open_again {
            world.open_again(episode).await?;
        }
        let told = world.told_of_episode(episode).await?;
        assert_eq!(run_follow_up_jobs(w, &worker).await?, [true]);
        w.settle().await;
        if is_open_again {
            assert_eq!(world.standing(kind, &alerts).await?, but_four);
        } else {
            let all = [(moved_to("Acknowledged", 1), 40)];
            assert_eq!(world.standing(kind, &alerts).await?, all);
        }
        assert_eq!(world.told_of_episode(episode).await?, told);
        assert_eq!(world.jobs_left().await?, 0);
    }
    Ok(())
}
