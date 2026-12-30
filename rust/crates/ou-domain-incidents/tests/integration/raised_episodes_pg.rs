//! A record that a grouping rule puts in an open episode may make it more severe, and the episode's
//! title or description may say how many it holds. Where a policy of the episode waits for working
//! hours, and a rule pages right away for what the episode is now, it pages at once (#18124).

use crate::failed_reads_pg::outside_working_hours;
use crate::failed_starts_pg::run_sql;
use crate::on_call_world::{
    signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, DAN, PROJECT,
};
use crate::quiet_alerts_pg::worker;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Utc};
use futures::future::try_join_all;
use ou_domain_incidents::policy_runs::run_starter::RunStarterRelay;
use ou_workers::queues::QueueName;
use ou_workers::PgQueueBackend;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;
use uuid::Uuid;

/// What a rule groups into episodes.
const GROUPED: [Kind; 2] = [Kind::Incident, Kind::Alert];

/// The policy pages for an episode of low severity once working hours begin, in two hours.
async fn waits_for_working_hours(w: &OnCallWorld, episodes: Kind, policy: Uuid) -> TestResult {
    let rule = w
        .on_call_rule(episodes, "Low", "Working Hours", Severity::Low, &[policy])
        .await?;
    outside_working_hours(w, episodes, rule).await
}

/// The same policy pages right away for a critical one.
async fn pages_critical_ones(w: &OnCallWorld, episodes: Kind, policy: Uuid) -> TestResult {
    w.on_call_rule(
        episodes,
        "Critical",
        "Right Away",
        Severity::Critical,
        &[policy],
    )
    .await?;
    Ok(())
}

/// A rule that puts everything into one episode, with what else it says.
pub(crate) async fn grouping_rule(w: &OnCallWorld, kind: Kind, more: Value) -> TestResult<Uuid> {
    let mut rule = json!({
        "projectId": PROJECT,
        "name": "All together",
        "priority": 1,
        "isEnabled": true,
    });
    for (column, value) in more.as_object().into_iter().flatten() {
        rule[column] = value.clone();
    }
    w.create_row(&format!("{}GroupingRule", kind.table()), rule)
        .await
}

/// The episode the record is in.
pub(crate) async fn episode_of(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Uuid> {
    let (members, record_column) = kind.membership();
    let (_, episode_column, _) = kind.episode().state_timeline();
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{episode_column}" FROM "{members}"
           WHERE "{record_column}" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?)
}

/// Opens a record that pages nobody itself, and answers the episode it is in.
async fn one_more(w: &OnCallWorld, kind: Kind, severity: Severity) -> TestResult<Uuid> {
    let record = w.open(kind, severity, &[]).await?;
    w.settle().await;
    episode_of(w, kind, record).await
}

/// The episode's one run waits, and nobody was paged.
async fn assert_it_waits(w: &OnCallWorld, episodes: Kind, episode: Uuid) -> TestResult {
    let runs = w.runs(episodes, episode).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].status, "Waiting", "{runs:?}");
    assert!(w.people_notified(episodes, episode).await?.is_empty());
    Ok(())
}

/// The severities that the episode's feed says it was given.
async fn severities_told(
    w: &OnCallWorld,
    episodes: Kind,
    episode: Uuid,
) -> TestResult<Vec<String>> {
    let table = episodes.table();
    let key = format!("{}{}", table[..1].to_lowercase(), &table[1..]);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "feedInfoInMarkdown" FROM "{table}Feed"
           WHERE "{key}Id" = $1 AND "{key}FeedEventType" = 'SeverityChanged'
           ORDER BY "postedAt", "createdAt""#
    )))
    .bind(episode)
    .fetch_all(&w.pool)
    .await?)
}

const NOW_CRITICAL: &str = "Episode severity changed to **Critical**";

/// The episode's severity.
async fn severity_of(w: &OnCallWorld, episodes: Kind, episode: Uuid) -> TestResult<Uuid> {
    let (table, column) = (episodes.table(), episodes.severity_column());
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{column}" FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(episode)
    .fetch_one(&w.pool)
    .await?)
}

/// Has another server's worker run the follow-up jobs that wait.
pub(crate) async fn run_jobs(w: &OnCallWorld) -> TestResult {
    run_sql(
        w,
        r#"UPDATE "ou_jobs" SET "available_at" = now() WHERE "status" = 'queued'"#,
    )
    .await?;
    let run_starter = RunStarterRelay::default();
    run_starter.fill(Arc::clone(&w.starter));
    let queue = Arc::new(PgQueueBackend::new(w.pool.clone()));
    let worker = worker(&w.pool, &w.service, queue, run_starter).await?;
    while worker
        .process_next_job(QueueName::RecordCreatedFollowUp)
        .await
        .map_err(|error| error.to_string())?
        .is_some()
    {}
    w.settle().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_more_severe_record_starts_the_pages_of_its_episode_that_wait_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        waits_for_working_hours(&w, episodes, policy).await?;
        pages_critical_ones(&w, episodes, policy).await?;
        grouping_rule(&w, kind, json!({})).await?;
        let episode = one_more(&w, kind, Severity::Low).await?;
        assert_eq!(one_more(&w, kind, Severity::Low).await?, episode);
        w.run_job(0).await?;
        assert_it_waits(&w, episodes, episode).await?;
        assert!(severities_told(&w, episodes, episode).await?.is_empty());

        assert_eq!(one_more(&w, kind, Severity::Critical).await?, episode);
        let paged = w.wait_for_people(episodes, episode, 1).await?;
        assert_eq!(paged, ["Ada"], "{kind:?}");
        // One that is less severe leaves it as it is.
        assert_eq!(one_more(&w, kind, Severity::Low).await?, episode);
        assert_eq!(
            severity_of(&w, episodes, episode).await?,
            episodes.severity(Severity::Critical)
        );
        assert_eq!(
            severities_told(&w, episodes, episode).await?,
            [NOW_CRITICAL],
            "{kind:?}"
        );
        assert_eq!(w.people_notified(episodes, episode).await?, ["Ada"]);
        assert_eq!(w.runs(episodes, episode).await?.len(), 1, "{kind:?}");
    }
    Ok(())
}

/// The episode was over, and is opened again for a record that is more severe than the ones in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_opened_again_for_a_more_severe_record_pages_right_away_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        waits_for_working_hours(&w, episodes, policy).await?;
        pages_critical_ones(&w, episodes, policy).await?;
        let reopens = json!({ "enableReopenWindow": true, "reopenWindowMinutes": 30 });
        grouping_rule(&w, kind, reopens).await?;
        let episode = one_more(&w, kind, Severity::Low).await?;
        assert_it_waits(&w, episodes, episode).await?;
        w.move_to(episodes, episode, State::Resolved, &signed_in(DAN))
            .await?;
        w.settle().await;

        assert_eq!(one_more(&w, kind, Severity::Critical).await?, episode);
        let paged = w.wait_for_people(episodes, episode, 1).await?;
        assert_eq!(paged, ["Ada"], "{kind:?}");
        let runs = w.runs(episodes, episode).await?;
        let stand: Vec<&str> = runs.iter().map(|run| run.status.as_str()).collect();
        assert_eq!(stand, ["Execution Completed", "Executing"], "{kind:?}");
        assert_eq!(
            severities_told(&w, episodes, episode).await?,
            [NOW_CRITICAL],
            "{kind:?}"
        );
    }
    Ok(())
}

/// How a record comes into an episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    ByRule,
    ByHand,
    SeveralByHand,
}

/// The title of an episode says how many records it holds, and a rule pages right away for the
/// title it has with three.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_title_that_counts_starts_the_pages_that_wait_pg() -> TestResult {
    for way in [Way::ByRule, Way::ByHand, Way::SeveralByHand] {
        let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
        let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
        for (kind, title) in [
            (Kind::Incident, "{{incidentCount}} at once"),
            (Kind::Alert, "{{alertCount}} at once"),
        ] {
            let episodes = kind.episode();
            waits_for_working_hours(&w, episodes, policy).await?;
            let many = w
                .on_call_rule(episodes, "Many", "Right Away", Severity::Low, &[policy])
                .await?;
            run_sql(
                &w,
                &format!(
                    r#"UPDATE "{}OnCallRule" SET "episodeTitlePattern" = '^3 at once$'
                       WHERE "_id" = '{many}'"#,
                    episodes.table()
                ),
            )
            .await?;
            let rule = grouping_rule(&w, kind, json!({ "episodeTitleTemplate": title })).await?;
            let episode = one_more(&w, kind, Severity::Low).await?;
            assert_it_waits(&w, episodes, episode).await?;

            if way == Way::ByRule {
                assert_eq!(one_more(&w, kind, Severity::Low).await?, episode);
                run_jobs(&w).await?;
                assert_it_waits(&w, episodes, episode).await?;
                assert_eq!(one_more(&w, kind, Severity::Low).await?, episode);
            } else {
                let rules = format!("{}GroupingRule", kind.table());
                w.change(&rules, rule, json!({ "isEnabled": false }))
                    .await?;
                let records = [
                    w.open(kind, Severity::Low, &[]).await?,
                    w.open(kind, Severity::Low, &[]).await?,
                ];
                add(&w, kind, episode, &records, way).await?;
            }
            run_jobs(&w).await?;
            let paged = w.wait_for_people(episodes, episode, 1).await?;
            assert_eq!(paged, ["Ada"], "{kind:?}, {way:?}");
            assert_eq!(w.runs(episodes, episode).await?.len(), 1, "{kind:?}");
            assert!(severities_told(&w, episodes, episode).await?.is_empty());
        }
    }
    Ok(())
}

/// An episode counts a record, in its title too, and the record says which episode it is in, from
/// the moment the record is added: also when the server stops right then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_counts_a_record_from_the_moment_it_is_added_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w,
        "CREATE TABLE as_added (records int, title text, names_episode bool)",
    )
    .await?;
    for (kind, title) in [
        (Kind::Incident, "{{incidentCount}} at once"),
        (Kind::Alert, "{{alertCount}} at once"),
    ] {
        let episodes = kind.episode();
        let (members, record_column) = kind.membership();
        let (_, episode_column, _) = episodes.state_timeline();
        // Notes what a transaction that adds a record leaves, once it has written everything.
        run_sql(
            &w,
            &format!(
                r#"CREATE FUNCTION note_{members}() RETURNS trigger LANGUAGE plpgsql AS
                   $$ BEGIN
                       INSERT INTO as_added
                       SELECT episode."{}", episode."title",
                              COALESCE(record."{episode_column}" = episode."_id", FALSE)
                       FROM "{}" episode, "{}" record
                       WHERE episode."_id" = NEW."{episode_column}"
                         AND record."_id" = NEW."{record_column}";
                       RETURN NULL;
                   END $$;
                   CREATE CONSTRAINT TRIGGER note_added AFTER INSERT ON "{members}"
                   DEFERRABLE INITIALLY DEFERRED
                   FOR EACH ROW EXECUTE FUNCTION note_{members}()"#,
                record_column.replace("Id", "Count"),
                episodes.table(),
                kind.table(),
            ),
        )
        .await?;
        for way in [Way::ByHand, Way::SeveralByHand] {
            run_sql(&w, "TRUNCATE as_added").await?;
            let row = json!({
                "projectId": PROJECT,
                "title": "Checkout down",
                "titleTemplate": title,
                episodes.severity_column(): episodes.severity(Severity::Low),
            });
            let episode = w.create_row(episodes.table(), row).await?;
            let records = [
                w.open(kind, Severity::Low, &[]).await?,
                w.open(kind, Severity::Low, &[]).await?,
            ];
            add(&w, kind, episode, &records, way).await?;

            let as_added: Vec<(i32, String, bool)> =
                sqlx::query_as("SELECT * FROM as_added ORDER BY records")
                    .fetch_all(&w.pool)
                    .await?;
            assert_eq!(
                as_added,
                [
                    (1, "1 at once".to_string(), true),
                    (2, "2 at once".to_string(), true)
                ],
                "{kind:?}, {way:?}"
            );
        }
    }
    Ok(())
}

/// Records that are added to an episode at the same moment are all counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn records_added_at_the_same_moment_are_all_counted_pg() -> TestResult {
    const AT_ONCE: usize = 8;
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, count) in [
        (Kind::Incident, "incidentCount"),
        (Kind::Alert, "alertCount"),
    ] {
        let episode = w.open_episode_of(kind, &[], &[]).await?;
        let mut records = Vec::with_capacity(AT_ONCE);
        for _ in 0..AT_ONCE {
            records.push(w.open(kind, Severity::Low, &[]).await?);
        }

        let each = records.chunks(1);
        try_join_all(each.map(|record| add(&w, kind, episode, record, Way::ByHand))).await?;

        let counted: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{count}" FROM "{}" WHERE "_id" = $1"#,
            kind.episode().table()
        )))
        .bind(episode)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(usize::try_from(counted)?, AT_ONCE, "{kind:?}");
    }
    Ok(())
}

/// A person adds a record to an episode just as a rule adds another: both are counted, and the
/// title says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_counts_the_record_that_a_person_adds_at_the_same_moment_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, count) in [
        (Kind::Incident, "incidentCount"),
        (Kind::Alert, "alertCount"),
    ] {
        let by_hand = w.open(kind, Severity::Low, &[]).await?;
        let title = format!("{{{{{count}}}}} at once");
        grouping_rule(&w, kind, json!({ "episodeTitleTemplate": title })).await?;
        let episode = one_more(&w, kind, Severity::Low).await?;
        let (members, record_column) = kind.membership();
        let (_, episode_column, _) = kind.episode().state_timeline();
        let table = kind.episode().table();

        // The person's record is in, and counted, and that is not done yet.
        let mut adding = w.pool.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{members}"
                   ("version", "projectId", "{episode_column}", "{record_column}")
               VALUES (1, '{PROJECT}', '{episode}', '{by_hand}')"#
        )))
        .execute(&mut *adding)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "{count}" = 2 WHERE "_id" = '{episode}'"#
        )))
        .execute(&mut *adding)
        .await?;
        let by_rule = one_more(&w, kind, Severity::Low);
        let done = async {
            for _ in 0..800 {
                if does_one_wait_for_the_episode(&w).await? {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            assert!(
                does_one_wait_for_the_episode(&w).await?,
                "{kind:?}: the rule does not wait"
            );
            adding.commit().await?;
            TestResult::Ok(())
        };
        let (joined, ()) = tokio::try_join!(by_rule, done)?;

        assert_eq!(joined, episode, "{kind:?}");
        let counted: (i32, String) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{count}", "title" FROM "{table}" WHERE "_id" = $1"#
        )))
        .bind(episode)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(counted, (3, "3 at once".to_string()), "{kind:?}");
    }
    Ok(())
}

/// Adds the records to the episode, each by itself or all at once.
pub(crate) async fn add(
    w: &OnCallWorld,
    kind: Kind,
    episode: Uuid,
    records: &[Uuid],
    way: Way,
) -> TestResult {
    let (members, record_column) = kind.membership();
    let (_, episode_column, _) = kind.episode().state_timeline();
    if way == Way::ByHand {
        for record in records {
            let row = json!({
                "projectId": PROJECT, episode_column: episode, record_column: record,
            });
            w.create_row(members, row).await?;
        }
        return Ok(());
    }
    let (path, ids) = match kind {
        Kind::Incident => ("/incident-episode-member/add-incidents", "incidentIds"),
        _ => ("/alert-episode-member/add-alerts", "alertIds"),
    };
    let body = json!({ episode_column: episode, ids: records });
    let (status, answer) = w.send(DAN, Method::POST, path, Some(&body)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// Whether a raise has compared the severities and waits to write its own (`first_waits`).
async fn does_one_wait(w: &OnCallWorld) -> TestResult<bool> {
    Ok(sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM pg_locks
               WHERE NOT granted AND locktype = 'advisory' AND classid = 18124 AND objid = 2
                 AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))"#,
    )
    .fetch_one(&w.pool)
    .await?)
}

/// Whether a raise waits for the episode, which another one is changing.
async fn does_one_wait_for_the_episode(w: &OnCallWorld) -> TestResult<bool> {
    Ok(sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM pg_stat_activity
               WHERE datname = current_database() AND wait_event_type = 'Lock'
                 AND wait_event IN ('transactionid', 'tuple'))"#,
    )
    .fetch_one(&w.pool)
    .await?)
}

/// Two records join an episode at the same moment, and both are more severe than it is. The less
/// severe one has compared when the other changes the episode, and writes after it: the episode
/// keeps the severity of the more severe one all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_raises_at_once_the_more_severe_one_stays_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    // The first write of a severity waits while the test holds the second lock.
    run_sql(
        &w,
        r#"CREATE FUNCTION first_waits() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN
               IF pg_try_advisory_xact_lock(18124, 1) THEN
                   PERFORM pg_advisory_xact_lock(18124, 2);
               END IF;
               RETURN NULL;
           END $$"#,
    )
    .await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        let (column, table) = (kind.severity_column(), episodes.table());
        let severities = format!("{}Severity", kind.table());
        let (low, major) = (kind.severity(Severity::Low), Uuid::new_v4());
        run_sql(
            &w,
            &format!(
                r#"UPDATE "{severities}" SET "order" = 3 WHERE "_id" = '{low}';
                   INSERT INTO "{severities}"
                       ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{major}', 1, '{PROJECT}', 'Major', 'major-{severities}', '#ea580c', 2);
                   CREATE TRIGGER first_waits BEFORE UPDATE OF "{column}" ON "{table}"
                   FOR EACH STATEMENT EXECUTE FUNCTION first_waits()"#
            ),
        )
        .await?;
        let episode = w.open(episodes, Severity::Low, &[]).await?;
        let severe = w.open(kind, Severity::Critical, &[]).await?;
        let less_severe = [w
            .create_row(
                kind.table(),
                json!({ "projectId": PROJECT, "title": "Checkout down", column: major }),
            )
            .await?];

        let mut held_up = w.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(18124, 2)")
            .execute(&mut *held_up)
            .await?;
        let severe = [severe];
        let first = add(&w, kind, episode, &severe, Way::ByHand);
        let second = async {
            for _ in 0..400 {
                if does_one_wait(&w).await? {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            assert!(does_one_wait(&w).await?, "{kind:?}: nobody raises it");
            add(&w, kind, episode, &less_severe, Way::ByHand).await
        };
        let let_go = async {
            for _ in 0..800 {
                if does_one_wait_for_the_episode(&w).await? {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            assert!(
                does_one_wait_for_the_episode(&w).await?,
                "{kind:?}: the second one does not wait"
            );
            held_up.commit().await?;
            TestResult::Ok(())
        };
        tokio::try_join!(first, second, let_go)?;
        w.settle().await;
        assert_eq!(
            severity_of(&w, episodes, episode).await?,
            episodes.severity(Severity::Critical),
            "{kind:?}"
        );
        assert_eq!(
            severities_told(&w, episodes, episode).await?,
            [NOW_CRITICAL],
            "{kind:?}"
        );
    }
    Ok(())
}

/// An episode that cannot be raised pages for less than it holds: the record that is more severe
/// pages for itself, an alert too. The job that follows on the record raises the episode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_that_could_not_be_raised_is_raised_a_moment_later_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w,
        r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN RAISE EXCEPTION 'the connection was lost'; END $$"#,
    )
    .await?;
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let own = w.policy("Checkout", &[(&[BOB], 30)]).await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        waits_for_working_hours(&w, episodes, policy).await?;
        pages_critical_ones(&w, episodes, policy).await?;
        let more = match kind {
            Kind::Alert => json!({ "suppressAlertNotifications": true }),
            _ => json!({}),
        };
        grouping_rule(&w, kind, more).await?;
        let episode = one_more(&w, kind, Severity::Low).await?;
        run_jobs(&w).await?;
        assert_it_waits(&w, episodes, episode).await?;

        let (table, column) = (episodes.table(), episodes.severity_column());
        run_sql(
            &w,
            &format!(
                r#"CREATE TRIGGER refuse BEFORE UPDATE OF "{column}" ON "{table}"
                   FOR EACH STATEMENT EXECUTE FUNCTION refuse()"#
            ),
        )
        .await?;
        let record = w.open(kind, Severity::Critical, &[own]).await?;
        assert_eq!(episode_of(&w, kind, record).await?, episode, "{kind:?}");
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Bob"]);
        w.settle().await;
        assert_it_waits(&w, episodes, episode).await?;

        run_sql(&w, &format!(r#"DROP TRIGGER refuse ON "{table}""#)).await?;
        run_jobs(&w).await?;
        let paged = w.wait_for_people(episodes, episode, 1).await?;
        assert_eq!(paged, ["Ada"], "{kind:?}");
        assert_eq!(
            severities_told(&w, episodes, episode).await?,
            [NOW_CRITICAL],
            "{kind:?}"
        );
        assert_eq!(w.people_notified(kind, record).await?, ["Bob"], "{kind:?}");
    }
    Ok(())
}

/// Whether the feed-insert trigger for #21222 is currently blocked waiting for the test's lock.
async fn does_feed_insert_wait(w: &OnCallWorld) -> TestResult<bool> {
    Ok(sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM pg_locks
               WHERE NOT granted AND locktype = 'advisory' AND classid = 21222 AND objid = 2
                 AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))"#,
    )
    .fetch_one(&w.pool)
    .await?)
}

/// Regression test for #21222 (#13666): when a first severity raise's post-update feed write is
/// held back until an interleaved member-count update and a second, higher severity raise finish
/// and insert their feed entry first, the feed ordered by `postedAt` still reads `Major`, then
/// `Critical` in Postgres commit order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_of_order_severity_raise_hooks_keep_commit_order_in_feed_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w,
        r#"CREATE FUNCTION first_severity_feed_waits() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN
               IF pg_try_advisory_xact_lock(21222, 1) THEN
                   PERFORM pg_advisory_xact_lock(21222, 2);
               END IF;
               NEW."createdAt" := clock_timestamp();
               RETURN NEW;
           END $$"#,
    )
    .await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        let (column, table) = (kind.severity_column(), episodes.table());
        let key = format!("{}{}", table[..1].to_lowercase(), &table[1..]);
        let severities = format!("{}Severity", kind.table());
        let (low, major) = (kind.severity(Severity::Low), Uuid::new_v4());
        run_sql(
            &w,
            &format!(
                r#"UPDATE "{severities}" SET "order" = 3 WHERE "_id" = '{low}';
                   INSERT INTO "{severities}"
                       ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{major}', 1, '{PROJECT}', 'Major', 'major-ord-{severities}', '#ea580c', 2);
                   CREATE TRIGGER first_severity_feed_waits
                   BEFORE INSERT ON "{table}Feed"
                   FOR EACH ROW
                   WHEN (NEW."{key}FeedEventType" = 'SeverityChanged')
                   EXECUTE FUNCTION first_severity_feed_waits()"#
            ),
        )
        .await?;

        let episode = w.open(episodes, Severity::Low, &[]).await?;
        let major_rec = [w
            .create_row(
                kind.table(),
                json!({ "projectId": PROJECT, "title": "Elevated latency", column: major }),
            )
            .await?];
        let low_rec = [w.open(kind, Severity::Low, &[]).await?];
        let critical_rec = [w.open(kind, Severity::Critical, &[]).await?];

        let mut held_up = w.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(21222, 2)")
            .execute(&mut *held_up)
            .await?;

        let first_raise = add(&w, kind, episode, &major_rec, Way::ByHand);
        let second_and_release = async {
            for _ in 0..400 {
                if does_feed_insert_wait(&w).await? {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            assert!(
                does_feed_insert_wait(&w).await?,
                "{kind:?}: first severity feed insert did not block"
            );
            // Interleaved member-count update keeps episode updatedAt monotonic.
            add(&w, kind, episode, &low_rec, Way::ByHand).await?;
            // Critical raise commits and inserts its SeverityChanged feed row first.
            add(&w, kind, episode, &critical_rec, Way::ByHand).await?;
            sleep(Duration::from_millis(25)).await;
            held_up.commit().await?;
            TestResult::Ok(())
        };
        tokio::try_join!(first_raise, second_and_release)?;
        w.settle().await;
        run_sql(
            &w,
            &format!(r#"DROP TRIGGER first_severity_feed_waits ON "{table}Feed""#),
        )
        .await?;

        assert_eq!(
            severity_of(&w, episodes, episode).await?,
            episodes.severity(Severity::Critical),
            "{kind:?}"
        );

        let by_insertion: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown" FROM "{table}Feed"
               WHERE "{key}Id" = $1 AND "{key}FeedEventType" = 'SeverityChanged'
               ORDER BY "createdAt" ASC"#
        )))
        .bind(episode)
        .fetch_all(&w.pool)
        .await?;
        assert_eq!(
            by_insertion,
            [NOW_CRITICAL, "Episode severity changed to **Major**"],
            "{kind:?}: expected Major feed row to be inserted after Critical"
        );

        let by_posted_at: Vec<(String, DateTime<Utc>, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "feedInfoInMarkdown", "postedAt", "displayColor" FROM "{table}Feed"
                   WHERE "{key}Id" = $1 AND "{key}FeedEventType" = 'SeverityChanged'
                   ORDER BY "postedAt" ASC"#
            )))
            .bind(episode)
            .fetch_all(&w.pool)
            .await?;
        assert_eq!(by_posted_at.len(), 2, "{kind:?}: {by_posted_at:?}");
        assert_eq!(by_posted_at[0].0, "Episode severity changed to **Major**");
        assert_eq!(by_posted_at[0].2, "#ea580c");
        assert_eq!(by_posted_at[1].0, NOW_CRITICAL);
        assert!(
            by_posted_at[0].1 < by_posted_at[1].1,
            "{kind:?}: Major postedAt ({}) must precede Critical postedAt ({})",
            by_posted_at[0].1,
            by_posted_at[1].1
        );
    }
    Ok(())
}

/// Regression test for #21222 (#13647, #13666): if the first severity raise's feed write runs
/// after a concurrent title edit and a higher (`Critical`) severity raise have already committed,
/// it still writes `"Episode severity changed to **Major**"` in Major's color at its own commit
/// `postedAt`, rather than duplicating `Critical` or absorbing the concurrent title edit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_severity_raise_keeps_its_own_severity_after_concurrent_overwrite_pg() -> TestResult
{
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w,
        r#"CREATE FUNCTION refuse_severity_feed_once() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN
               RAISE EXCEPTION 'temporary feed outage';
           END $$"#,
    )
    .await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        let (column, table) = (kind.severity_column(), episodes.table());
        let key = format!("{}{}", table[..1].to_lowercase(), &table[1..]);
        let severities = format!("{}Severity", kind.table());
        let (low, major) = (kind.severity(Severity::Low), Uuid::new_v4());
        run_sql(
            &w,
            &format!(
                r#"UPDATE "{severities}" SET "order" = 3 WHERE "_id" = '{low}';
                   INSERT INTO "{severities}"
                       ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{major}', 1, '{PROJECT}', 'Major', 'major-delay-{severities}', '#ea580c', 2);
                   CREATE TRIGGER refuse_severity_feed_once
                   BEFORE INSERT ON "{table}Feed"
                   FOR EACH ROW
                   WHEN (NEW."{key}FeedEventType" = 'SeverityChanged')
                   EXECUTE FUNCTION refuse_severity_feed_once()"#
            ),
        )
        .await?;

        let episode = w.open(episodes, Severity::Low, &[]).await?;
        let major_rec = [w
            .create_row(
                kind.table(),
                json!({ "projectId": PROJECT, "title": "Elevated latency", column: major }),
            )
            .await?];
        let critical_rec = [w.open(kind, Severity::Critical, &[]).await?];

        // First raise commits Major at T1; its immediate feed write fails and leaves the owed job.
        add(&w, kind, episode, &major_rec, Way::ByHand).await?;
        w.settle().await;
        assert!(
            severities_told(&w, episodes, episode).await?.is_empty(),
            "{kind:?}: immediate Major feed insert should have been refused"
        );

        // Drop the outage trigger, edit title concurrently, and raise to Critical at T2 > T1.
        run_sql(
            &w,
            &format!(r#"DROP TRIGGER refuse_severity_feed_once ON "{table}Feed""#),
        )
        .await?;
        w.change(table, episode, json!({ "title": "Retitled concurrently" }))
            .await?;
        add(&w, kind, episode, &critical_rec, Way::ByHand).await?;
        w.settle().await;

        assert_eq!(
            severities_told(&w, episodes, episode).await?,
            [NOW_CRITICAL],
            "{kind:?}: Critical should already be written before Major's owed job runs"
        );

        // Now run Major's delayed owed-line job while Postgres holds Critical and the new title.
        sleep(Duration::from_millis(25)).await;
        run_jobs(&w).await?;

        let by_posted_at: Vec<(String, DateTime<Utc>, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "feedInfoInMarkdown", "postedAt", "displayColor" FROM "{table}Feed"
                   WHERE "{key}Id" = $1 AND "{key}FeedEventType" = 'SeverityChanged'
                   ORDER BY "postedAt" ASC"#
            )))
            .bind(episode)
            .fetch_all(&w.pool)
            .await?;
        assert_eq!(by_posted_at.len(), 2, "{kind:?}: {by_posted_at:?}");
        assert_eq!(by_posted_at[0].0, "Episode severity changed to **Major**");
        assert_eq!(by_posted_at[0].2, "#ea580c");
        assert_eq!(by_posted_at[1].0, NOW_CRITICAL);
        assert!(
            by_posted_at[0].1 < by_posted_at[1].1,
            "{kind:?}: Major postedAt ({}) must precede Critical postedAt ({})",
            by_posted_at[0].1,
            by_posted_at[1].1
        );
    }
    Ok(())
}
