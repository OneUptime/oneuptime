//! What OneUptime has received and not stored yet, told to every server (#18654).
//!
//! Until ClickHouse has it, telemetry waits in the write-ahead log of the server that took it in,
//! and what monitors' checks measured waits in the memory of a worker. A check that runs in
//! another process cannot look there, and would take what waits for missing. So each of these
//! places says in `ou_waiting_telemetry` since when its oldest rows wait, once that is longer
//! than [`TOLD_AFTER`], and [`crate::receiving_coverage`] has checks read up to then. Of a log it
//! says at each look up to when all is stored, for what goes on from where it stopped and never
//! reads the time before again ([`crate::stored_telemetry`]).
//!
//! What waits for longer than an hour does not count any more, or a log that cannot be stored
//! would silence the monitors of the whole install for good. One that is stored again after it
//! stood still has an hour to catch up: the rows that came last are stored last.

use crate::receiving_coverage::OPEN_GAP_MAX_TRUST_MS;
use crate::stored_telemetry;
use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use ou_runtime::faults::blocking;
use ou_telemetry::wal_writer::WalBatchWriter;
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// How often a server looks how long its rows wait.
const LOOKED_EVERY: Duration = Duration::from_secs(5);

/// The rows of a healthy server wait for a second or two: there is nothing to tell of these.
const TOLD_AFTER: Duration = Duration::from_secs(10);

/// The longest that what waits counts.
const COUNTS_FOR: Duration = Duration::from_millis(OPEN_GAP_MAX_TRUST_MS.unsigned_abs());

/// How long what is only in memory counts after it was last told of: it is gone with its server.
const IN_MEMORY_COUNTS_FOR: Duration = Duration::from_secs(60);

/// A place of which nothing was stored for this long stood still.
const STOOD_STILL_AFTER: Duration = Duration::from_secs(5 * 60);

/// In ages rather than times, as the clocks of two servers may differ.
const TELL_SQL: &str = r#"
    WITH "gone" AS (
        DELETE FROM "ou_waiting_telemetry"
        WHERE "counts_until" < now() - interval '1 day' AND "holder" <> $1
    )
    INSERT INTO "ou_waiting_telemetry" ("holder", "kind", "waiting_since", "counts_until")
    VALUES ($1, $2, now() - make_interval(secs => $3), now() + make_interval(secs => $4))
    ON CONFLICT ("holder") DO UPDATE SET
        "kind" = excluded."kind",
        "waiting_since" = excluded."waiting_since",
        "counts_until" = excluded."counts_until""#;

const FORGET_SQL: &str = r#"DELETE FROM "ou_waiting_telemetry" WHERE "holder" = ANY($1)"#;

const SINCE_SQL: &str = r#"
    SELECT MIN("waiting_since") FILTER (WHERE "kind" = 'telemetry'),
           MIN("waiting_since") FILTER (WHERE "kind" = 'checks')
    FROM "ou_waiting_telemetry" WHERE "counts_until" > $1"#;

const TELEMETRY: &str = "telemetry";
const CHECKS: &str = "checks";

/// Since when the oldest telemetry waits, and the oldest of what monitors' checks measured.
pub(crate) type WaitingSince = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// Since when what any server has received waits, as of `now`.
pub(crate) async fn waiting_since(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<WaitingSince, sqlx::Error> {
    sqlx::query_as(SINCE_SQL).bind(now).fetch_one(pool).await
}

/// Tells that what monitors' checks measured waits for `waited` in a job named `holder`, until
/// [`stored`] says that it does no longer.
pub async fn waits_in_a_job(
    pool: &PgPool,
    holder: &str,
    waited: Duration,
) -> Result<(), sqlx::Error> {
    let counts_for = COUNTS_FOR.as_secs_f64() - waited.as_secs_f64();
    tell(pool, holder, CHECKS, waited, counts_for).await
}

/// Forgets what was told of `holders`: nothing waits there any more.
pub async fn stored(pool: &PgPool, holders: &[String]) -> Result<(), sqlx::Error> {
    sqlx::query(FORGET_SQL).bind(holders).execute(pool).await?;
    Ok(())
}

async fn tell(
    pool: &PgPool,
    holder: &str,
    kind: &str,
    waited: Duration,
    counts_for: f64,
) -> Result<(), sqlx::Error> {
    sqlx::query(TELL_SQL)
        .bind(holder)
        .bind(kind)
        .bind(waited.as_secs_f64())
        .bind(counts_for)
        .execute(pool)
        .await?;
    Ok(())
}

/// Where rows wait until ClickHouse has them.
#[derive(Debug)]
enum Place {
    /// The write-ahead log of this server: telemetry.
    Log(Arc<WalBatchWriter>),
    /// The memory of this server: the rows of a table written behind the checks that made them.
    Behind(Box<ClickHouseClient>, &'static str),
}

impl Place {
    fn kind(&self) -> &'static str {
        match self {
            Self::Log(_) => TELEMETRY,
            Self::Behind(..) => CHECKS,
        }
    }

    async fn oldest_waits(&self) -> Result<Option<Duration>, String> {
        match self {
            Self::Log(writer) => writer.oldest_waits().await.map_err(|e| e.to_string()),
            Self::Behind(clickhouse, table) => Ok(clickhouse.oldest_behind(table)),
        }
    }
}

/// How the storing of a place went on.
#[derive(Debug, Default)]
struct Progress {
    /// The look that last found rows stored since the one before: when it was, and how long the
    /// oldest had waited then.
    went_on: Option<(Instant, Duration)>,
    /// When rows were stored again after the place had stood still, and first since the server
    /// started.
    resumed_at: Option<Instant>,
    /// Whether rows were stored since the server started.
    has_begun: bool,
}

impl Progress {
    /// Notes that the oldest rows wait for `waits` at `now`. For how long they count from then
    /// on, in seconds: not at all when that is over.
    fn counts_for(&mut self, now: Instant, waits: Option<Duration>) -> f64 {
        let Some(waits) = waits else {
            self.went_on = None;
            self.resumed_at = None;
            self.has_begun = true;
            return 0.0;
        };
        let (at, waited) = *self.went_on.get_or_insert((now, waits));
        let since_then = now.saturating_duration_since(at);
        if waits + Duration::from_secs(1) < waited + since_then {
            if !self.has_begun || since_then >= STOOD_STILL_AFTER {
                self.resumed_at = Some(now);
            }
            self.has_begun = true;
            self.went_on = Some((now, waits));
        }
        let resumed_for = self.resumed_at.map(|at| now.saturating_duration_since(at));
        let counted = resumed_for.map_or(waits, |resumed_for| waits.min(resumed_for));
        COUNTS_FOR.as_secs_f64() - counted.as_secs_f64()
    }
}

/// Tells of one place of this server.
#[derive(Debug)]
struct Teller {
    pool: PgPool,
    place: Place,
    holder: String,
    /// Whether what waits there is gone with this server.
    is_in_memory: bool,
    /// Whether the table may say something of the place. The server before this one may have.
    may_be_told: bool,
    /// The logs whose rows are in this one's now.
    taken_over: Vec<String>,
    progress: Progress,
    has_looked: bool,
    /// Whether the log says already that it could not be told, or that it counts no more.
    is_failure_said: bool,
    is_end_said: bool,
}

impl Teller {
    fn new(pool: PgPool, place: Place, is_in_memory: bool) -> Self {
        Self {
            pool,
            place,
            holder: Uuid::new_v4().to_string(),
            is_in_memory,
            may_be_told: true,
            taken_over: Vec::new(),
            progress: Progress::default(),
            has_looked: false,
            is_failure_said: false,
            is_end_said: false,
        }
    }

    /// Goes by the name the log has, for the server that opens it next to go by it too.
    async fn name_log(&mut self) {
        let Place::Log(writer) = &self.place else {
            return;
        };
        self.taken_over = writer.wal().taken_over_logs().to_vec();
        let (writer, new) = (Arc::clone(writer), self.holder.clone());
        let named = blocking(move || writer.wal().named(&new)).await;
        match named.map_err(std::io::Error::other).and_then(|named| named) {
            Ok(name) => self.holder = name,
            Err(error) => tracing::warn!(
                %error,
                "the telemetry log could not be given a name: what this server leaves in it counts as waiting for up to an hour after the next one stored it"
            ),
        }
    }

    /// Looks how long the oldest rows wait, and tells it. As the server stops (`is_last`) it
    /// tells of all it leaves: nobody does later.
    async fn look(&mut self, is_last: bool) {
        match self.look_and_tell(is_last).await {
            Ok(()) => self.is_failure_said = false,
            Err(error) if !self.is_failure_said => {
                self.is_failure_said = true;
                tracing::warn!(
                    place = self.place.kind(),
                    %error,
                    "the other servers could not be told how long data waits here to be stored: until they are, their monitors may take it for missing"
                );
            }
            Err(_) => {}
        }
    }

    async fn look_and_tell(&mut self, is_last: bool) -> Result<(), Box<dyn Error + Send + Sync>> {
        let looked_at = match self.place {
            Place::Log(_) => Some(stored_telemetry::clock(&self.pool).await?),
            Place::Behind(..) => None,
        };
        let waits = self.place.oldest_waits().await?;
        if let Some(looked_at) = looked_at {
            self.tell_stored(looked_at, waits, is_last).await?;
        }
        self.tell(waits, is_last).await?;
        Ok(())
    }

    /// Tells up to when all is stored that came to this log.
    async fn tell_stored(
        &self,
        looked_at: DateTime<Utc>,
        waits: Option<Duration>,
        is_last: bool,
    ) -> Result<(), sqlx::Error> {
        if is_last && waits.is_none() {
            // What it handed to another server is that one's to tell of.
            return stored_telemetry::leaves_nothing(&self.pool, &self.holder).await;
        }
        let counts_for = self
            .is_in_memory
            .then_some(stored_telemetry::COUNTS_WITHOUT_A_LOG);
        stored_telemetry::tell(&self.pool, &self.holder, looked_at, waits, counts_for).await?;
        if !self.taken_over.is_empty() {
            stored_telemetry::forget(&self.pool, &self.taken_over).await?;
        }
        Ok(())
    }

    async fn tell(&mut self, waits: Option<Duration>, is_last: bool) -> Result<(), sqlx::Error> {
        let mut counts_for = self.progress.counts_for(Instant::now(), waits);
        // At its first look a server does not know whether what the last one left is stored now.
        let counts_no_more = waits.is_some() && counts_for <= 0.0;
        self.say_when_it_counts_no_more(counts_no_more && self.has_looked);
        self.has_looked = true;
        if self.is_in_memory {
            counts_for = counts_for.min(IN_MEMORY_COUNTS_FOR.as_secs_f64());
        }
        match waits.filter(|waits| is_last || *waits > TOLD_AFTER) {
            Some(waits) => {
                let kind = self.place.kind();
                tell(&self.pool, &self.holder, kind, waits, counts_for).await?;
                self.may_be_told = true;
            }
            None if self.may_be_told => {
                stored(&self.pool, std::slice::from_ref(&self.holder)).await?;
                self.may_be_told = false;
            }
            None => {}
        }
        if !self.taken_over.is_empty() {
            stored(&self.pool, &self.taken_over).await?;
            self.taken_over.clear();
        }
        Ok(())
    }

    fn say_when_it_counts_no_more(&mut self, counts_no_more: bool) {
        if counts_no_more && !self.is_end_said {
            tracing::error!(
                place = self.place.kind(),
                "data has waited here for more than an hour to be stored in ClickHouse. Monitors no longer wait for it: they may say that nothing is heard of what it is about"
            );
        }
        self.is_end_said = counts_no_more;
    }

    async fn run(mut self, mut stopping: watch::Receiver<bool>) {
        self.name_log().await;
        loop {
            self.look(false).await;
            tokio::select! {
                () = tokio::time::sleep(LOOKED_EVERY) => {}
                stops = stopping.changed() => {
                    if stops.is_ok() {
                        self.look(true).await;
                    }
                    return;
                }
            }
        }
    }
}

/// Tells the other servers how long the rows of a place of this one wait, for as long as it is
/// kept.
#[derive(Debug)]
pub struct Telling {
    stopping: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Telling {
    /// Of the telemetry in the write-ahead log of `writer`, which is on a disk that outlives this
    /// server unless it `is_in_memory`.
    pub fn of_log(pool: PgPool, writer: Arc<WalBatchWriter>, is_in_memory: bool) -> Self {
        Self::of(Teller::new(pool, Place::Log(writer), is_in_memory))
    }

    /// Of what monitors' checks measured, the rows of `table` that `clickhouse` writes behind
    /// them.
    pub fn of_checks(pool: PgPool, clickhouse: ClickHouseClient, table: &'static str) -> Self {
        let place = Place::Behind(Box::new(clickhouse), table);
        Self::of(Teller::new(pool, place, true))
    }

    fn of(teller: Teller) -> Self {
        let (stopping, stops) = watch::channel(false);
        let task = tokio::spawn(teller.run(stops));
        Self { stopping, task }
    }

    /// Tells of what is left there as the server stops, and ends.
    pub async fn finish(self) {
        self.stopping.send_replace(true);
        if let Err(error) = self.task.await {
            tracing::warn!(%error, "it could not be told what this server leaves to be stored");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stored_telemetry::Storing;
    use chrono::TimeDelta;
    use ou_db_ch::{ClickHouseConfig, WalConfig};
    use ou_db_pg::testing::fresh_pool;
    use ou_telemetry::wal_writer::WalBatcherConfig;
    use ou_testkit::CapturedLog;
    use sqlx::AssertSqlSafe;
    use std::ops::Range;
    use std::path::PathBuf;
    use std::time::SystemTime;

    type TestResult<T = ()> = Result<T, Box<dyn Error>>;

    const MINUTE: Duration = Duration::from_secs(60);

    /// Looks once a minute at a place whose oldest rows wait for `waits` minutes at each: for how
    /// many minutes they count at the last one.
    fn counted(progress: &mut Progress, minutes: Range<u32>, waits: fn(u32) -> u32) -> i64 {
        let started = Instant::now();
        let mut counts_for = 0.0;
        for minute in minutes {
            let waits = Some(MINUTE * waits(minute));
            counts_for = progress.counts_for(started + MINUTE * minute, waits);
        }
        (counts_for / 60.0).round() as i64
    }

    #[test]
    fn what_waits_counts_for_an_hour_and_for_another_once_it_is_stored_again() {
        let mut progress = Progress::default();
        assert_eq!(progress.counts_for(Instant::now(), None), 0.0);
        // ClickHouse takes nothing for three hours.
        let progress = &mut progress;
        assert_eq!(counted(progress, 0..60, |minute| minute), 1);
        assert_eq!(counted(progress, 60..181, |minute| minute), -120);
        // It takes the rows again, those of two minutes in each.
        assert_eq!(counted(progress, 181..182, |minute| 360 - minute), 60);
        assert_eq!(counted(progress, 182..241, |minute| 360 - minute), 1);
        assert_eq!(counted(progress, 241..251, |minute| 360 - minute), -9);
        // What is not an hour old counts as ever.
        assert_eq!(counted(progress, 251..341, |minute| 360 - minute), 40);
    }

    /// A log that never catches up would silence every monitor for good.
    #[test]
    fn a_place_that_is_always_hours_behind_counts_for_an_hour_after_the_server_started() {
        let mut progress = Progress::default();
        assert_eq!(counted(&mut progress, 0..1, |_| 180), -120);
        assert_eq!(counted(&mut progress, 1..2, |_| 180), 60);
        assert_eq!(counted(&mut progress, 2..62, |_| 180), 0);
        assert_eq!(counted(&mut progress, 62..600, |_| 180), -120);
    }

    /// A folder that several servers keep their logs in.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            let name = format!("ou-waiting-telemetry-{}", Uuid::new_v4());
            Self(std::env::temp_dir().join(name))
        }

        fn log(&self) -> TestResult<Arc<WalBatchWriter>> {
            let mut config = WalConfig::new(&self.0);
            config.shared_root = true;
            let writer = WalBatchWriter::open(WalBatcherConfig::new(config))?;
            Ok(Arc::new(writer))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Telemetry comes to `log` that was received `ago`.
    async fn receive(log: &WalBatchWriter, ago: Duration) -> TestResult {
        let rows = vec![("LogItemV3".to_string(), b"{}\n".to_vec(), 1)];
        log.commit_request_batches(rows).await?;
        let received = SystemTime::now().checked_sub(ago).ok_or("no such time")?;
        log.wal().received_since(received).await?;
        log.wal().seal_active_segment();
        Ok(())
    }

    /// ClickHouse has taken all that `log` holds.
    fn store(log: &WalBatchWriter) -> TestResult {
        let last = log.wal().seal_active_segment();
        log.wal().compact_through(last)?;
        Ok(())
    }

    async fn teller_of(pool: &PgPool, log: &Arc<WalBatchWriter>) -> Teller {
        let mut teller = Teller::new(pool.clone(), Place::Log(Arc::clone(log)), false);
        teller.name_log().await;
        teller
    }

    /// For how many minutes telemetry waits, and what checks measured, as any server reads it in
    /// `from_now`.
    async fn waits(pool: &PgPool, from_now: Duration) -> TestResult<(Option<i64>, Option<i64>)> {
        let now = Utc::now() + from_now;
        let (telemetry, checks) = waiting_since(pool, now).await?;
        let minutes = |since: DateTime<Utc>| (now - since).num_minutes();
        Ok((telemetry.map(minutes), checks.map(minutes)))
    }

    async fn rows(pool: &PgPool) -> Result<i64, sqlx::Error> {
        let count = r#"SELECT count(*) FROM "ou_waiting_telemetry""#;
        sqlx::query_scalar(count).fetch_one(pool).await
    }

    /// #18654: a check anywhere knows of the oldest rows that wait in any server's log, until
    /// they are stored.
    #[tokio::test]
    async fn every_server_knows_how_long_the_oldest_telemetry_waits() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        let now = Duration::ZERO;
        let folder = Folder::new();
        let (first, second) = (folder.log()?, folder.log()?);
        let mut of_first = teller_of(&pool, &first).await;
        let mut of_second = teller_of(&pool, &second).await;
        // The rows of a server that keeps up wait for a moment.
        receive(&first, Duration::from_secs(2)).await?;
        of_first.look(false).await;
        assert_eq!(rows(&pool).await?, 0);

        receive(&first, MINUTE * 20).await?;
        of_first.look(false).await;
        assert_eq!(waits(&pool, now).await?, (Some(20), None));
        receive(&second, MINUTE * 40).await?;
        of_second.look(false).await;
        assert_eq!(waits(&pool, now).await?, (Some(40), None));

        store(&second)?;
        of_second.look(false).await;
        assert_eq!(waits(&pool, now).await?, (Some(20), None));
        store(&first)?;
        of_first.look(false).await;
        assert_eq!(rows(&pool).await?, 0);
        Ok(())
    }

    /// A server that stops leaves telemetry on its disk. It counts until the next one has stored
    /// it, or for an hour when none comes.
    #[tokio::test]
    async fn what_a_stopped_server_left_counts_until_it_is_stored() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        let folder = Folder::new();
        let logs = [folder.log()?, folder.log()?];
        for (log, minutes) in logs.iter().zip([30, 10]) {
            receive(log, MINUTE * minutes).await?;
            let telling = Telling::of_log(pool.clone(), Arc::clone(log), false);
            telling.finish().await;
        }
        drop(logs);
        assert_eq!(rows(&pool).await?, 2);
        assert_eq!(waits(&pool, MINUTE * 29).await?, (Some(59), None));
        assert_eq!(waits(&pool, MINUTE * 31).await?, (Some(41), None));
        assert_eq!(waits(&pool, MINUTE * 51).await?, (None, None));

        // The next server has the rows of both in its log.
        let log = folder.log()?;
        let mut teller = teller_of(&pool, &log).await;
        teller.look(false).await;
        assert_eq!(rows(&pool).await?, 1);
        assert_eq!(waits(&pool, Duration::ZERO).await?, (Some(30), None));
        store(&log)?;
        teller.look(false).await;
        assert_eq!(rows(&pool).await?, 0);
        Ok(())
    }

    /// How many minutes behind the clock those are that read what arrived, but for the two they
    /// always are.
    async fn readers_are_behind(pool: &PgPool) -> TestResult<i64> {
        let now = Utc::now();
        let storing = Storing::read(pool).await?;
        Ok((now - storing.clock(now, TimeDelta::minutes(2))).num_minutes())
    }

    /// #18855: what goes on from where it stopped reads no further than the oldest rows of any
    /// server's log, also of one that was killed, until they are stored.
    #[tokio::test]
    async fn readers_stop_before_the_oldest_rows_of_a_log_until_they_are_stored() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        let folder = Folder::new();
        let logs = [folder.log()?, folder.log()?];
        for log in &logs {
            teller_of(&pool, log).await.look(false).await;
        }
        assert_eq!(readers_are_behind(&pool).await?, 0);
        receive(&logs[0], MINUTE * 20).await?;
        teller_of(&pool, &logs[0]).await.look(false).await;
        assert_eq!(readers_are_behind(&pool).await?, 18);

        // Both servers are killed. The next one has their rows in its log.
        drop(logs);
        assert_eq!(readers_are_behind(&pool).await?, 18);
        let log = folder.log()?;
        let mut teller = teller_of(&pool, &log).await;
        teller.look(false).await;
        assert_eq!(readers_are_behind(&pool).await?, 18);
        store(&log)?;
        teller.look(false).await;
        assert_eq!(readers_are_behind(&pool).await?, 0);
        Ok(())
    }

    /// What checks measured is in the memory of a worker: a worker that is killed says nothing
    /// any more, and has lost it.
    #[tokio::test]
    async fn what_is_only_in_memory_counts_for_a_minute_after_it_was_last_told() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        let nowhere = ClickHouseConfig::new("http://127.0.0.1:1".to_string());
        let clickhouse = ClickHouseClient::new(nowhere)?.writing_behind();
        let row = b"{}\n".to_vec();
        clickhouse
            .insert_behind("MonitorLogV4", row.clone())
            .await?;
        let place = Place::Behind(Box::new(clickhouse.clone()), "MetricItemV3");
        let mut teller = Teller::new(pool.clone(), place, true);
        teller.look(true).await;
        assert_eq!(rows(&pool).await?, 0);

        clickhouse.insert_behind("MetricItemV3", row).await?;
        teller.look(true).await;
        let in_50_seconds = waits(&pool, Duration::from_secs(50)).await?;
        assert_eq!(in_50_seconds, (None, Some(0)));
        let in_70_seconds = waits(&pool, Duration::from_secs(70)).await?;
        assert_eq!(in_70_seconds, (None, None));

        // As it stops, its rows go to a job.
        let job = ["a job".to_string()];
        waits_in_a_job(&pool, &job[0], MINUTE * 5).await?;
        clickhouse.take_behind();
        teller.look(true).await;
        assert_eq!(waits(&pool, Duration::ZERO).await?, (None, Some(5)));
        assert_eq!(waits(&pool, MINUTE * 56).await?, (None, None));
        stored(&pool, &job).await?;
        assert_eq!(rows(&pool).await?, 0);
        Ok(())
    }

    /// The server's log says once that monitors no longer wait for what is stored too late.
    #[tokio::test]
    async fn the_log_says_when_monitors_no_longer_wait() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        let folder = Folder::new();
        let log = folder.log()?;
        receive(&log, MINUTE * 120).await?;
        let mut teller = teller_of(&pool, &log).await;
        let captured = CapturedLog::default();
        let listening = captured.listen();
        for _ in 0..3 {
            teller.look(false).await;
        }
        // PostgreSQL is away for some looks.
        for (from, to) in [
            ("ou_waiting_telemetry", "Away"),
            ("Away", "ou_waiting_telemetry"),
        ] {
            let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
            sqlx::query(AssertSqlSafe(sql)).execute(&pool).await?;
            teller.look(false).await;
            teller.look(false).await;
        }
        drop(listening);
        let lines = captured.lines();
        for said in ["Monitors no longer wait for it", "could not be told"] {
            let count = lines.iter().filter(|line| line.contains(said)).count();
            assert_eq!(count, 1, "{lines:?}");
        }
        assert_eq!(waits(&pool, Duration::ZERO).await?, (None, None));
        Ok(())
    }
}
