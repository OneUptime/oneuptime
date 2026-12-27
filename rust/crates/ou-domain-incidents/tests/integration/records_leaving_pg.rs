//! An incident or an alert that leaves an episode, taken out of it or deleted, is not counted in it
//! any more, and says which episode it is still in, from the moment it leaves: also when the server
//! stops right then (#19486).

use crate::failed_starts_pg::run_sql;
use crate::on_call_world::{Kind, OnCallWorld, Severity, State, TestResult, PROJECT};
use crate::raised_episodes_pg::{add, Way};
use futures::future::{try_join, try_join_all};
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{find_table, DeleteBy, InteractionProps};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::json;
use uuid::Uuid;

/// What is grouped into episodes, and the column that counts it.
const COUNTED: [(Kind, &str); 2] = [
    (Kind::Incident, "incidentCount"),
    (Kind::Alert, "alertCount"),
];

/// How a record leaves an episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaves {
    TakenOut,
    Deleted,
    /// As the server does with what is older than the project keeps.
    DeletedForGood,
}

async fn leave(
    w: &OnCallWorld,
    kind: Kind,
    episode: Uuid,
    record: Uuid,
    how: Leaves,
) -> TestResult {
    let (members, record_column) = kind.membership();
    let (_, episode_column, _) = kind.episode().state_timeline();
    let (table, query) = match how {
        Leaves::TakenOut => (
            members,
            json!({ episode_column: episode, record_column: record }),
        ),
        Leaves::Deleted | Leaves::DeletedForGood => (kind.table(), json!({ "_id": record })),
    };
    let table = find_table(table).ok_or("no such table")?;
    let query = query.as_object().cloned().unwrap_or_default();
    let delete_by = DeleteBy::new(query, InteractionProps::root());
    let deleted = if how == Leaves::DeletedForGood {
        w.service.hard_delete_by(table, delete_by).await?
    } else {
        w.service.delete_by(table, delete_by).await?
    };
    assert_eq!(deleted, 1, "{kind:?}, {how:?}");
    Ok(())
}

/// How many records the episode says it holds.
async fn count_of(w: &OnCallWorld, kind: Kind, column: &str, episode: Uuid) -> TestResult<i32> {
    let episodes = kind.episode().table();
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{column}" FROM "{episodes}" WHERE "_id" = $1"#
    )))
    .bind(episode)
    .fetch_one(&w.pool)
    .await?)
}

/// The episode's title says how many records it holds, and one of the two is in an older episode,
/// too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_counts_a_record_no_more_from_the_moment_it_leaves_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w,
        "CREATE TABLE as_left (episode uuid, records int, title text, is_in uuid)",
    )
    .await?;
    for (kind, count) in COUNTED {
        let episodes = kind.episode();
        let (members, record_column) = kind.membership();
        let (_, episode_column, _) = episodes.state_timeline();
        // Notes what the transaction that takes a record off an episode has written at its end.
        run_sql(
            &w,
            &format!(
                r#"CREATE FUNCTION note_{members}() RETURNS trigger LANGUAGE plpgsql AS
                   $$ BEGIN
                       INSERT INTO as_left
                       SELECT episode."_id", episode."{count}", episode."title",
                              (SELECT record."{episode_column}" FROM "{}" record
                               WHERE record."_id" = OLD."{record_column}")
                       FROM "{}" episode
                       WHERE episode."_id" = OLD."{episode_column}";
                       RETURN NULL;
                   END $$;
                   CREATE CONSTRAINT TRIGGER note_left AFTER DELETE ON "{members}"
                   DEFERRABLE INITIALLY DEFERRED
                   FOR EACH ROW EXECUTE FUNCTION note_{members}()"#,
                kind.table(),
                episodes.table(),
            ),
        )
        .await?;
        for how in [Leaves::TakenOut, Leaves::Deleted, Leaves::DeletedForGood] {
            let row = json!({
                "projectId": PROJECT,
                "title": "Checkout down",
                "titleTemplate": format!("{{{{{count}}}}} at once"),
                episodes.severity_column(): episodes.severity(Severity::Low),
            });
            let episode = w.create_row(episodes.table(), row).await?;
            let records = [
                w.open(kind, Severity::Low, &[]).await?,
                w.open(kind, Severity::Low, &[]).await?,
            ];
            let older = w.open_episode_of(kind, &records[..1], &[]).await?;
            add(&w, kind, episode, &records, Way::ByHand).await?;

            for record in records {
                leave(&w, kind, episode, record, how).await?;
            }

            let as_left: Vec<(i32, String, Option<Uuid>)> = sqlx::query_as(
                "SELECT records, title, is_in FROM as_left WHERE episode = $1 ORDER BY records DESC",
            )
            .bind(episode)
            .fetch_all(&w.pool)
            .await?;
            let is_there = how == Leaves::TakenOut;
            assert_eq!(
                as_left,
                [
                    (1, "1 at once".to_string(), is_there.then_some(older)),
                    (0, "0 at once".to_string(), None)
                ],
                "{kind:?}, {how:?}"
            );
            let in_older = count_of(&w, kind, count, older).await?;
            assert_eq!(in_older, i32::from(is_there), "{kind:?}, {how:?}");
        }
    }
    Ok(())
}

/// Records that leave an episode at the same moment, in one way or another, are all taken off its
/// count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn records_that_leave_at_the_same_moment_are_all_taken_off_the_count_pg() -> TestResult {
    const EACH_WAY: usize = 4;
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, count) in COUNTED {
        let mut leaving = Vec::with_capacity(2 * EACH_WAY);
        for _ in 0..EACH_WAY {
            for how in [Leaves::TakenOut, Leaves::Deleted] {
                leaving.push((w.open(kind, Severity::Low, &[]).await?, how));
            }
        }
        let records: Vec<Uuid> = leaving.iter().map(|(record, _)| *record).collect();
        let episode = w.open_episode_of(kind, &records, &[]).await?;
        let all = i32::try_from(records.len())?;
        assert_eq!(count_of(&w, kind, count, episode).await?, all, "{kind:?}");

        let leaving = leaving.into_iter();
        try_join_all(leaving.map(|(record, how)| leave(&w, kind, episode, record, how))).await?;

        assert_eq!(count_of(&w, kind, count, episode).await?, 0, "{kind:?}");
    }
    Ok(())
}

/// A record that is taken out of both its episodes at the same moment is in none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_that_leaves_two_episodes_at_the_same_moment_is_in_none_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, count) in COUNTED {
        let record = w.open(kind, Severity::Low, &[]).await?;
        let first = w.open_episode_of(kind, &[record], &[]).await?;
        let second = w.open_episode_of(kind, &[record], &[]).await?;

        try_join(
            leave(&w, kind, first, record, Leaves::TakenOut),
            leave(&w, kind, second, record, Leaves::TakenOut),
        )
        .await?;

        let (_, episode_column, _) = kind.episode().state_timeline();
        let is_in: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{episode_column}" FROM "{}" WHERE "_id" = $1"#,
            kind.table()
        )))
        .bind(record)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(is_in, None, "{kind:?}");
        for episode in [first, second] {
            assert_eq!(count_of(&w, kind, count, episode).await?, 0, "{kind:?}");
        }
    }
    Ok(())
}

/// The record was opened fifty days ago and resolved ten days later.
async fn resolved_long_ago(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    let (timeline, record_column, _) = kind.state_timeline();
    let resolved_at = match kind {
        Kind::Incident | Kind::Alert => "",
        Kind::IncidentEpisode | Kind::AlertEpisode => {
            r#", "resolvedAt" = now() - interval '40 days'"#
        }
    };
    run_sql(
        w,
        &format!(
            r#"UPDATE "{}"
               SET "{}" = '{}', "createdAt" = now() - interval '50 days'{resolved_at}
               WHERE "_id" = '{record}'"#,
            kind.table(),
            kind.state_column(),
            kind.state(State::Resolved),
        ),
    )
    .await?;
    run_sql(
        w,
        &format!(
            r#"UPDATE "{timeline}" SET "startsAt" = now() - interval '40 days'
               WHERE "{record_column}" = '{record}'"#
        ),
    )
    .await
}

/// A project keeps what is resolved for thirty days. The job that deletes what is older leaves the
/// episodes that lose a record counted and named right, which their workflows hear once, and
/// deletes those that nothing is left in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_job_that_deletes_what_is_old_leaves_the_episodes_right_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w,
        r#"UPDATE "Project" SET "incidentRetentionInDays" = 30, "alertRetentionInDays" = 30"#,
    )
    .await?;
    let mut jobs = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut jobs, &w.workers());
    for ((kind, count), job) in COUNTED.into_iter().zip([
        "Incident:DeleteResolvedIncidents",
        "Alert:DeleteResolvedAlerts",
    ]) {
        let episodes = kind.episode();
        // The first record of each episode is old, and so are the first two episodes.
        let mut holding = Vec::new();
        for (held, is_old) in [(2, true), (1, true), (1, false)] {
            let row = json!({
                "projectId": PROJECT,
                "title": "Checkout down",
                "titleTemplate": format!("{{{{{count}}}}} at once"),
                "descriptionTemplate": format!("Holds {{{{{count}}}}}"),
                episodes.severity_column(): episodes.severity(Severity::Low),
            });
            let episode = w.create_row(episodes.table(), row).await?;
            let mut records = Vec::new();
            for _ in 0..held {
                records.push(w.open(kind, Severity::Low, &[]).await?);
            }
            add(&w, kind, episode, &records, Way::ByHand).await?;
            resolved_long_ago(&w, kind, records[0]).await?;
            if is_old {
                resolved_long_ago(&w, episodes, episode).await?;
            }
            holding.push((episode, records));
        }
        let told = ToldWorkflows::install(&w.pool);

        let spec = find_job_spec(job, false).ok_or("no such job")?;
        let run = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
        let deleted = jobs.resolve(spec).execute(spec, &run).await?;

        // Two records, and the episode that held nothing else.
        assert_eq!(deleted.records_processed, 3, "{kind:?}");
        assert!(run.report.into_failure().is_none(), "{kind:?}");
        let left: Vec<(Uuid, i32, String, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "{count}", "title", "description" FROM "{}"
                   ORDER BY "createdAt""#,
                episodes.table()
            )))
            .fetch_all(&w.pool)
            .await?;
        let holds_one = |episode| {
            let (title, description) = ("1 at once".to_string(), "Holds 1".to_string());
            (episode, 1, title, Some(description))
        };
        assert_eq!(
            left,
            [holds_one(holding[0].0), holds_one(holding[2].0)],
            "{kind:?}"
        );
        let told = told.updated(episodes.table()).into_iter();
        let mut heard_of: Vec<String> = told.map(|(episode, _)| episode).collect();
        heard_of.sort_unstable();
        let mut lost_one = [holding[0].0.to_string(), holding[1].0.to_string()];
        lost_one.sort_unstable();
        assert_eq!(heard_of, lost_one, "{kind:?}");
        let in_open_episode = holding[2].1[0];
        assert!(
            w.state_of(kind, in_open_episode).await?.is_some(),
            "{kind:?}"
        );
    }
    Ok(())
}
