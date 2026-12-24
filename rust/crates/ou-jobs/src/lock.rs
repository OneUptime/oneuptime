//! Locks that every process of an installation shares (#17260).
//!
//! A lock is a row of `ou_cron_leases` with an owner and a time it ends, renewed while it is held.
//! PostgreSQL's advisory locks belong to a session, and behind a pooler that hands out
//! connections by transaction there is none: such a lock is taken on one connection and given back
//! on another, and stays. This one stays only where a process ends without giving it back, and
//! then for no longer than its lease.

use crate::take_lease;
use sqlx::PgPool;
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

/// What the names of the locks' rows begin with.
const LOCK_PREFIX: &str = "lock:";

/// How long a lock lasts once nobody renews it. Shorter than the lease of any queue's jobs, so a
/// job taken up again after a crash does not find the lock of its own last run.
const LEASE: Duration = Duration::from_secs(30);

/// How often a lock is renewed while it is held.
const RENEW_EVERY: Duration = Duration::from_secs(10);

/// How long PostgreSQL has to answer a renewal. Then it is asked again over another connection,
/// so that a lock does not end because one connection fell silent (#17633).
const RENEWAL_LIMIT: Duration = Duration::from_secs(5);

/// How soon a renewal that failed is tried again.
const RENEW_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// How long the row of a lock, or of a worker, that ended without a word stays, at least.
const KEEP_LAPSED: Duration = Duration::from_secs(24 * 60 * 60);

/// How often a lock that another holds is asked for again.
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(200);

/// A lock this process holds until it is released, or dropped with the work it was taken for.
#[derive(Debug)]
pub struct SharedLock {
    pool: PgPool,
    row: String,
    owner: String,
    renewing: JoinHandle<()>,
    is_free: bool,
}

impl SharedLock {
    /// The lock `name`, or `None` while another holds it.
    pub async fn try_hold(pool: &PgPool, name: &str) -> Result<Option<Self>, sqlx::Error> {
        let row = format!("{LOCK_PREFIX}{name}");
        let owner = Uuid::new_v4().to_string();
        if !take_lease(pool, &row, &owner, LEASE).await? {
            return Ok(None);
        }
        let renewing = tokio::spawn(keep(pool.clone(), row.clone(), owner.clone(), RENEW_EVERY));
        Ok(Some(Self {
            pool: pool.clone(),
            row,
            owner,
            renewing,
            is_free: false,
        }))
    }

    /// The lock `name`, waited for up to `wait`, or `None` when others held it all that time.
    pub async fn wait_for(
        pool: &PgPool,
        name: &str,
        wait: Duration,
    ) -> Result<Option<Self>, sqlx::Error> {
        let give_up_at = Instant::now() + wait;
        loop {
            if let Some(lock) = Self::try_hold(pool, name).await? {
                return Ok(Some(lock));
            }
            if Instant::now() >= give_up_at {
                return Ok(None);
            }
            tokio::time::sleep(ASK_AGAIN_AFTER).await;
        }
    }

    /// Gives the lock back.
    pub async fn release(mut self) {
        self.renewing.abort();
        // One that cannot be given back now is tried once more as it is dropped.
        self.is_free = give_back(&self.pool, &self.row, &self.owner).await.is_ok();
    }
}

impl Drop for SharedLock {
    /// Gives back a lock whose work was given up, as that of a job that ran out of time is.
    fn drop(&mut self) {
        self.renewing.abort();
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        if self.is_free {
            return;
        }
        let pool = self.pool.clone();
        let row = std::mem::take(&mut self.row);
        let owner = std::mem::take(&mut self.owner);
        runtime.spawn(async move {
            if let Err(error) = give_back(&pool, &row, &owner).await {
                tracing::warn!(
                    "Could not give back {row}, which ends on its own within {} seconds: {error}",
                    LEASE.as_secs()
                );
            }
        });
    }
}

/// Renews the lock in `row` as often as `every` says, for as long as `owner` has it.
async fn keep(pool: PgPool, row: String, owner: String, every: Duration) {
    let mut wait = every;
    loop {
        tokio::time::sleep(wait).await;
        // Only what is there is renewed: a lock given back meanwhile is not made again.
        let renewal = sqlx::query(
            r#"UPDATE "ou_cron_leases"
               SET "lease_expires_at" = NOW() + make_interval(secs => $3), "updated_at" = NOW()
               WHERE "job_name" = $1 AND "owner_id" = $2"#,
        )
        .bind(&row)
        .bind(&owner)
        .bind(LEASE.as_secs_f64())
        .execute(&pool);
        let renewed = tokio::time::timeout(RENEWAL_LIMIT, renewal)
            .await
            .unwrap_or_else(|_| Err(sqlx::query_read_timeout()));
        wait = match renewed {
            Ok(done) if done.rows_affected() == 0 => {
                tracing::warn!("Lost {row}: it was not renewed in time");
                return;
            }
            Ok(_) => every,
            Err(error) => {
                tracing::debug!("Could not renew {row}: {error}");
                every.min(RENEW_AGAIN_AFTER)
            }
        };
    }
}

/// Frees the lock in `row` if `owner` still has it, and takes away the rows that ended long ago
/// with their processes: those of locks, and those by which a worker says that it runs.
async fn give_back(pool: &PgPool, row: &str, owner: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"DELETE FROM "ou_cron_leases"
           WHERE ("job_name" = $1 AND "owner_id" = $2)
              OR "lease_expires_at" < NOW() - make_interval(secs => $3)"#,
    )
    .bind(row)
    .bind(owner)
    .bind(KEEP_LAPSED.as_secs_f64())
    .execute(pool)
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PgJobQueue;
    use ou_testkit::{PreparedStatements, SilentRelay, TestPgDatabase, TransactionPooler};
    use sqlx::postgres::PgPoolOptions;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// How many seconds are left of the lock `name`, below 0 once it ended.
    async fn seconds_left(pool: &PgPool, name: &str) -> Result<Option<f64>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXTRACT(EPOCH FROM "lease_expires_at" - NOW())::float8
               FROM "ou_cron_leases" WHERE "job_name" = $1"#,
        )
        .bind(format!("{LOCK_PREFIX}{name}"))
        .fetch_optional(pool)
        .await
    }

    /// Lets the lock `name` have ended `ago` seconds ago, as after a crash of who held it.
    async fn let_it_end(pool: &PgPool, name: &str, ago: f64) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "ou_cron_leases" SET "lease_expires_at" = NOW() - make_interval(secs => $2)
               WHERE "job_name" = $1"#,
        )
        .bind(format!("{LOCK_PREFIX}{name}"))
        .bind(ago)
        .execute(pool)
        .await
        .map(|_| ())
    }

    #[tokio::test]
    async fn a_lock_is_held_by_one_at_a_time_and_is_free_again_when_given_back() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;

        let first = SharedLock::try_hold(&pool, "sweep").await?.ok_or("free")?;
        assert!(SharedLock::try_hold(&pool, "sweep").await?.is_none());
        assert!(SharedLock::try_hold(&pool, "another").await?.is_some());
        let asked_at = Instant::now();
        let wait = Duration::from_millis(500);
        assert!(SharedLock::wait_for(&pool, "sweep", wait).await?.is_none());
        assert!(asked_at.elapsed() >= wait);

        // Whoever waits for it gets it once it is given back.
        let waiting = tokio::spawn({
            let pool = pool.clone();
            async move { SharedLock::wait_for(&pool, "sweep", Duration::from_secs(20)).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!waiting.is_finished());
        first.release().await;
        let second = waiting.await??.ok_or("given back")?;

        // Work that is given up, as a job past its time, gives its lock back as well.
        drop(second);
        let third = SharedLock::wait_for(&pool, "sweep", Duration::from_secs(20)).await?;
        third.ok_or("dropped")?.release().await;
        assert_eq!(seconds_left(&pool, "sweep").await?, None);
        Ok(())
    }

    /// PostgreSQL's machine is gone without closing the connection a lock is renewed over: it is
    /// renewed over another before it ends (#17633).
    #[tokio::test]
    async fn a_lock_is_renewed_over_another_connection_when_one_falls_silent() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let relay = SilentRelay::start(db.url()).await?;
        let through_relay = PgPool::connect(relay.url()).await?;
        let held = SharedLock::try_hold(&through_relay, "sweep")
            .await?
            .ok_or("free")?;
        relay.fall_silent();
        let_it_end(&pool, "sweep", 1.0).await?;
        let renewing = tokio::spawn(keep(
            through_relay,
            held.row.clone(),
            held.owner.clone(),
            Duration::from_millis(50),
        ));
        let give_up_at = Instant::now() + 4 * RENEWAL_LIMIT;
        while seconds_left(&pool, "sweep").await?.ok_or("no row")? < 20.0 {
            assert!(Instant::now() < give_up_at, "not renewed");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        renewing.abort();
        Ok(())
    }

    #[tokio::test]
    async fn a_lock_lasts_while_it_is_renewed_and_ends_with_a_process_that_crashed() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;

        let crashed = SharedLock::try_hold(&pool, "sweep").await?.ok_or("free")?;
        let lasts = seconds_left(&pool, "sweep").await?.ok_or("no row")?;
        assert!((20.0..=30.0).contains(&lasts), "{lasts}");
        let_it_end(&pool, "sweep", 1.0).await?;
        let row = format!("{LOCK_PREFIX}sweep");
        let renewing = tokio::spawn(keep(
            pool.clone(),
            row.clone(),
            crashed.owner.clone(),
            Duration::from_millis(50),
        ));
        let give_up_at = Instant::now() + Duration::from_secs(20);
        while seconds_left(&pool, "sweep").await?.ok_or("no row")? < 20.0 {
            assert!(Instant::now() < give_up_at, "not renewed");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        renewing.abort();
        assert!(renewing.await.is_err_and(|error| error.is_cancelled()));

        // Nobody renews it any more: the next to ask gets it, and the first cannot take it back.
        let_it_end(&pool, "sweep", 1.0).await?;
        let next = SharedLock::try_hold(&pool, "sweep").await?.ok_or("ended")?;
        keep(pool.clone(), row, crashed.owner.clone(), Duration::ZERO).await;
        crashed.release().await;
        assert!(SharedLock::try_hold(&pool, "sweep").await?.is_none());

        // What a crashed process left behind is taken away a day later, its workers' rows too.
        let queue = PgJobQueue::new(pool.clone());
        let beat = |worker| queue.heartbeat_queue_workers(&["Worker"], worker, None, LEASE);
        beat("killed").await?;
        sqlx::query(
            r#"UPDATE "ou_cron_leases" SET "lease_expires_at" = NOW() - INTERVAL '7 days'
               WHERE "job_name" = 'queue-worker:Worker:killed'"#,
        )
        .execute(&pool)
        .await?;
        beat("running").await?;
        std::mem::forget(SharedLock::try_hold(&pool, "last week's").await?);
        std::mem::forget(SharedLock::try_hold(&pool, "a moment ago").await?);
        let_it_end(&pool, "last week's", 7.0 * 24.0 * 3600.0).await?;
        let_it_end(&pool, "a moment ago", 1.0).await?;
        next.release().await;
        assert_eq!(seconds_left(&pool, "last week's").await?, None);
        assert!(seconds_left(&pool, "a moment ago").await?.is_some());
        let workers: Vec<String> = sqlx::query_scalar(
            r#"SELECT "job_name" FROM "ou_cron_leases"
               WHERE starts_with("job_name", 'queue-worker:')"#,
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(workers, ["queue-worker:Worker:running"]);
        Ok(())
    }

    /// Behind a pooler that hands out its connections by transaction, two sweeps one after the
    /// other both get their lock, though another client had the connection meanwhile (#17260).
    #[tokio::test]
    async fn behind_a_pooler_a_lock_given_back_is_free_for_the_next() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let direct = db.connect().await?;
        PgJobQueue::new(direct.clone()).ensure_schema().await?;
        let pooler = TransactionPooler::start(db.url(), PreparedStatements::Kept).await?;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(pooler.url())
            .await?;

        for sweep in 0..2 {
            let lock = SharedLock::try_hold(&pool, "sweep")
                .await?
                .ok_or_else(|| format!("sweep {sweep} found the lock taken"))?;
            // Takes the connection the lock was taken on, so that it is given back on another.
            let mut other = pool.begin().await?;
            sqlx::query("SELECT 1").execute(&mut *other).await?;
            lock.release().await;
            other.commit().await?;
        }
        let left: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks WHERE locktype = 'advisory' AND database = \
                (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(&direct)
        .await?;
        assert_eq!(left, 0);
        Ok(())
    }
}
