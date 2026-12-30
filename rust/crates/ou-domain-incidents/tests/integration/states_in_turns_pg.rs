//! The job that puts the states of records right reads all of them, however many there are: what one
//! run has no time for, the next one reads first (#22200).

use crate::on_call_world::{run_sql, Kind, Severity, State, TestResult, ADA, PROJECT};
use crate::state_moves_pg::{Record, World, PUT_STATES_RIGHT};
use async_trait::async_trait;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_runtime::job_failures::heard;
use ou_runtime::testing::PrintedLog;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::rotation::{cursor_key, CURSOR_TTL};
use parking_lot::Mutex;
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// More pages than any test has.
const ALL: usize = 100;

/// A server's cache, in which a run keeps its place with each page it begins. With the last one it
/// has time for, its time is up.
struct Place {
    kept: LocalCacheBackend,
    run: Mutex<Run>,
}

struct Run {
    deadline: JobDeadline,
    /// How many pages it has time for.
    time_for: usize,
    /// How many it has begun.
    begun: usize,
}

impl Run {
    fn with_time_for(pages: usize) -> Self {
        Self {
            deadline: JobDeadline::none(),
            time_for: pages,
            begun: 0,
        }
    }
}

#[async_trait]
impl CacheBackend for Place {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.kept.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        {
            let mut run = self.run.lock();
            run.begun += 1;
            if run.begun == run.time_for {
                let its_time_is_up = DeadlineReason::Timeout("its time is up".to_string());
                run.deadline.end(its_time_is_up);
            }
        }
        self.kept.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.kept.delete(key).await
    }
}

impl Place {
    fn none_yet() -> Arc<Self> {
        Arc::new(Self {
            kept: LocalCacheBackend::new(8),
            run: Mutex::new(Run::with_time_for(ALL)),
        })
    }

    /// Runs the job, which has time for `pages` pages: how many records it changed.
    async fn run(self: &Arc<Self>, w: &World, pages: usize) -> TestResult<u64> {
        let run = Run::with_time_for(pages);
        let deadline = run.deadline.clone();
        *self.run.lock() = run;
        let cache = Arc::clone(self) as Arc<dyn CacheBackend>;
        w.run_job_until(PUT_STATES_RIGHT, cache, deadline).await
    }

    /// The same, and which records it read, by their numbers: those that say since then who
    /// acknowledged them. They forget it again, for the next run.
    async fn read(self: &Arc<Self>, w: &World, pages: usize) -> TestResult<Vec<String>> {
        self.run(w, pages).await?;
        let mut read = Vec::new();
        for kind in Kind::ALL {
            let table = kind.table();
            let mut records: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET "acknowledgedAt" = NULL, "acknowledgedByUserId" = NULL,
                       "acknowledgedByActorType" = NULL
                   WHERE "acknowledgedAt" IS NOT NULL RETURNING "_id""#
            )))
            .fetch_all(&w.0.pool)
            .await?;
            records.sort_unstable();
            let numbers: Vec<u128> = records.iter().map(|id| id.as_u128() - NUMBER_0).collect();
            for row in numbers.chunk_by(|one, next| one + 1 == *next) {
                if let (Some(first), Some(last)) = (row.first(), row.last()) {
                    read.push(format!("{table} {first}-{last}"));
                }
            }
        }
        Ok(read)
    }
}

/// The ids of the records are in the order of their numbers, and the same for each kind.
const NUMBER_0: u128 = 0x0000_0000_0000_4000_8000_0000_0000_0000;

const fn number(n: u128) -> Uuid {
    Uuid::from_u128(NUMBER_0 + n)
}

/// Writes the records 1 to `last` of a kind, each acknowledged by Ada before a record said so.
async fn write_acknowledged(w: &World, kind: Kind, last: u32) -> TestResult {
    let (timeline, record_column, state_column) = kind.state_timeline();
    let (table, current, severity_column) =
        (kind.table(), kind.state_column(), kind.severity_column());
    let state = kind.state(State::Acknowledged);
    let severity = kind.severity(Severity::Low);
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "title", "{current}", "{severity_column}")
           SELECT ('00000000-0000-4000-8000-' || lpad(to_hex(n), 12, '0'))::uuid, 1, '{PROJECT}',
                  'Disk full', '{state}', '{severity}'
           FROM generate_series(1, {last}) n;
           INSERT INTO "{timeline}" ("version", "projectId", "{record_column}", "{state_column}",
               "startsAt", "createdByUserId")
           SELECT 1, "projectId", "_id", "{current}", now(), '{ADA}' FROM "{table}";"#
    );
    run_sql(&w.0.pool, sql).await
}

/// Each run goes on behind the last record that the one before read, also when that one is gone, and
/// from one kind to the next. Behind the last of all comes the first.
#[tokio::test]
async fn what_a_run_has_no_time_for_the_next_one_reads_first() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    write_acknowledged(&w, Kind::Alert, 4001).await?;
    write_acknowledged(&w, Kind::AlertEpisode, 2001).await?;
    let place = Place::none_yet();

    assert_eq!(place.read(&w, 1).await?, ["Alert 1-2000"]);
    let (it, the_next) = (number(2000), number(2001));
    let gone = format!(
        r#"DELETE FROM "Alert" WHERE "_id" = '{it}';
           UPDATE "Alert" SET "deletedAt" = now() WHERE "_id" = '{the_next}';"#
    );
    run_sql(&w.0.pool, gone).await?;
    assert_eq!(place.read(&w, 1).await?, ["Alert 2002-4001"]);
    // The place among the alerts is none among the episodes.
    assert_eq!(place.read(&w, 1).await?, ["AlertEpisode 1-2000"]);
    assert_eq!(place.read(&w, 1).await?, ["AlertEpisode 2001-2001"]);
    assert_eq!(
        place.read(&w, 1).await?,
        ["Alert 1-1999", "Alert 2002-2002"]
    );

    // One that has the time reads each of them once, from there and round to there.
    let all = ["Alert 1-1999", "Alert 2002-4001", "AlertEpisode 1-2001"];
    assert_eq!(place.read(&w, ALL).await?, all);
    assert_eq!(place.run.lock().begun, 4, "pages");
    assert_eq!(place.read(&w, ALL).await?, all);
    Ok(())
}

/// Text that is no place, as another version may have kept it, is before the first record.
#[tokio::test]
async fn a_run_begins_with_the_first_record_where_no_place_can_be_read() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    write_acknowledged(&w, Kind::Alert, 3).await?;
    let place = Place::none_yet();
    let second = number(2);
    for (kept, read) in [
        (format!("Alert/{second}"), "Alert 3-3"),
        (format!("Nothing/{second}"), "Alert 1-3"),
        ("Alert/second".to_string(), "Alert 1-3"),
        ("Alert".to_string(), "Alert 1-3"),
    ] {
        let key = cursor_key(PUT_STATES_RIGHT);
        place.kept.set(&key, kept.clone(), CURSOR_TTL).await?;
        assert_eq!(place.read(&w, 1).await?, [read], "{kept}");
    }
    Ok(())
}

/// A run that had no time for all records says so, once, and how many of which kind it read.
#[tokio::test]
async fn a_run_that_did_not_come_to_all_records_says_how_many_it_read() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    write_acknowledged(&w, Kind::Alert, 2001).await?;
    write_acknowledged(&w, Kind::AlertEpisode, 2001).await?;
    let place = Place::none_yet();
    let log = PrintedLog::default();
    let listens = log.listen(None);

    place.run(&w, 3).await?;
    let of_it = |line: &String| line.contains("stopped before it had read all records");
    let lines: Vec<String> = log.lines().into_iter().filter(of_it).collect();
    let [line] = lines.as_slice() else {
        return Err(format!("not one line: {:?}", log.lines()).into());
    };
    let said = r#"read={"Alert": 2001, "AlertEpisode": 2000}"#;
    assert!(line.contains(said), "{line}");
    assert!(line.contains(PUT_STATES_RIGHT), "{line}");

    place.run(&w, ALL).await?;
    drop(listens);
    assert_eq!(log.lines().iter().filter(|line| of_it(line)).count(), 1);
    Ok(())
}

/// What is wrong with a record is put right one by one, which takes time: when it is up, the rest
/// waits until a run comes round to it.
#[tokio::test]
async fn a_run_whose_time_is_up_puts_no_more_records_right() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let of = Record::Of(Kind::Alert);
    let alert = w.open(of, &[]).await?;
    w.0.settle().await;
    w.time_passes(of, alert, 20).await?;
    let resolved = Kind::Alert.state(State::Resolved);
    w.write_line_only(of, alert, resolved).await?;
    w.time_passes(of, alert, 10).await?;

    let place = Place::none_yet();
    assert_eq!(place.run(&w, 1).await?, 0);
    assert_ne!(w.stands(of, alert).await?.0, resolved);
    assert_eq!(place.run(&w, ALL).await?, 1);
    assert_eq!(w.stands(of, alert).await?.0, resolved);
    Ok(())
}

/// A page with a record that PostgreSQL does not write keeps no other page from being read. The run
/// fails.
#[tokio::test]
async fn a_page_that_fails_does_not_keep_the_others_from_being_read() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    write_acknowledged(&w, Kind::Alert, 4001).await?;
    let unwritable = number(3000);
    let sql = format!(
        r#"ALTER TABLE "Alert" ADD CONSTRAINT "one_unwritable"
           CHECK ("_id" <> '{unwritable}' OR "acknowledgedAt" IS NULL)"#
    );
    run_sql(&w.0.pool, sql).await?;

    let place = Place::none_yet();
    let (read, failures) = heard(place.read(&w, ALL)).await;
    assert_eq!(read?, ["Alert 1-2000", "Alert 4001-4001"]);
    let failed: Vec<_> = failures.iter().map(|one| (one.what, one.count)).collect();
    assert_eq!(failed, [("pages of records", 1)]);
    Ok(())
}
