//! Session advisory locks that OneUptime processes take turns at, the way the
//! Node release does (`Utils/Database/PostgresAdvisoryLock.ts`).
//!
//! The lock is tried (`pg_try_advisory_lock`) every poll interval instead of
//! waited for in `pg_advisory_lock`: such a wait runs into `lock_timeout`
//! every few seconds and logs an error in Postgres's log each time, while a
//! try never waits. The session that holds the lock is set never to end for
//! being idle, and to notice within about a minute a client that vanished
//! with its machine. Postgres releases the lock with the session when a
//! process crashes.
//!
//! The Node release and this one use the same keys, so a Node migrate job
//! and a Rust one never run the same migrations at the same time.

use sqlx::{Executor, PgConnection};
use std::time::{Duration, Instant};

/// How long a process waits for its turn, how often it tries the lock while
/// it waits, and how often it says that it still waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdvisoryLockPolicy {
    /// Gives up after this long (Node: `DATABASE_MIGRATION_WAIT_TIMEOUT_MS`, 15 minutes).
    pub wait_timeout: Duration,
    /// Tries the lock this often (1 s).
    pub poll_interval: Duration,
    /// Says it still waits this often (30 s).
    pub log_interval: Duration,
}

impl AdvisoryLockPolicy {
    /// The migrations' policy: 15 minutes, tried every second.
    pub const fn migrations() -> Self {
        Self {
            wait_timeout: Duration::from_secs(15 * 60),
            poll_interval: Duration::from_secs(1),
            log_interval: Duration::from_secs(30),
        }
    }
}

impl Default for AdvisoryLockPolicy {
    fn default() -> Self {
        Self::migrations()
    }
}

/// How `pg_locks` lists an advisory lock on a bigint key: its high 32 bits as
/// `classid` and its low 32 bits as `objid` (with `objsubid` 1), unsigned.
pub fn advisory_lock_parts(lock_id: i64) -> (u32, u32) {
    let key = u64::from_be_bytes(lock_id.to_be_bytes());
    let [a, b, c, d, e, f, g, h] = key.to_be_bytes();
    (
        u32::from_be_bytes([a, b, c, d]),
        u32::from_be_bytes([e, f, g, h]),
    )
}

/// The lock was still held by another session when the wait ran out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvisoryLockTimeout {
    /// The lock's key.
    pub lock_id: i64,
    /// How long this process waited.
    pub waited: Duration,
    /// The session that held it, as far as Postgres says (`Postgres session 123 from 10.0.0.5`).
    pub holder: Option<String>,
}

impl std::fmt::Display for AdvisoryLockTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (class_id, obj_id) = advisory_lock_parts(self.lock_id);
        write!(
            f,
            "gave up after {} s waiting for another OneUptime process to finish: it still holds advisory lock {}{}. pg_locks lists it as an advisory lock with classid {class_id} and objid {obj_id}; look at that process's log. Started again, this process waits again.",
            self.waited.as_secs(),
            self.lock_id,
            self.holder
                .as_deref()
                .map(|holder| format!(" ({holder})"))
                .unwrap_or_default(),
        )
    }
}

/// Why the lock could not be taken.
#[derive(Debug, thiserror::Error)]
pub enum AdvisoryLockError {
    /// Another session held it for the whole wait.
    #[error("{0}")]
    Timeout(AdvisoryLockTimeout),
    /// Postgres refused a statement.
    #[error("postgres error: {0}")]
    Sqlx(#[from] sqlx::Error),
}

/// Takes the session advisory lock `lock_id` on `conn`, trying it every poll
/// interval until it is free or the wait runs out. Returns how long it
/// waited: zero when it was free.
pub async fn acquire_advisory_lock(
    conn: &mut PgConnection,
    lock_id: i64,
    policy: AdvisoryLockPolicy,
) -> Result<Duration, AdvisoryLockError> {
    prepare_lock_session(conn).await;
    let started = Instant::now();
    let mut said_at: Option<Instant> = None;
    loop {
        if try_lock(conn, lock_id).await? {
            return Ok(match said_at {
                None => Duration::ZERO,
                Some(_) => started.elapsed().max(Duration::from_millis(1)),
            });
        }
        let waited = started.elapsed();
        if waited >= policy.wait_timeout {
            return Err(AdvisoryLockError::Timeout(AdvisoryLockTimeout {
                lock_id,
                waited,
                holder: describe_holder(conn, lock_id).await,
            }));
        }
        match said_at {
            None => {
                let holder = describe_holder(conn, lock_id).await;
                tracing::info!(
                    operator_notice = true,
                    lock_id,
                    holder = holder.as_deref().unwrap_or("unknown"),
                    wait_timeout_s = policy.wait_timeout.as_secs(),
                    "another OneUptime process holds the lock; waiting for its turn"
                );
                said_at = Some(Instant::now());
            }
            Some(at) if at.elapsed() >= policy.log_interval => {
                tracing::info!(
                    operator_notice = true,
                    lock_id,
                    waited_s = waited.as_secs(),
                    wait_timeout_s = policy.wait_timeout.as_secs(),
                    "still waiting for the lock"
                );
                said_at = Some(Instant::now());
            }
            Some(_) => {}
        }
        let left = policy.wait_timeout.saturating_sub(waited);
        tokio::time::sleep(policy.poll_interval.min(left)).await;
    }
}

/// Releases the lock; a failure is ignored, as closing the session releases it too.
pub async fn release_advisory_lock(conn: &mut PgConnection, lock_id: i64) {
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_id)
        .execute(conn)
        .await;
}

async fn try_lock(conn: &mut PgConnection, lock_id: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(lock_id)
        .fetch_one(conn)
        .await
}

/// Best effort: a failure costs the session's settings, never the work.
async fn prepare_lock_session(conn: &mut PgConnection) {
    let _ = conn
        .execute(
            "SELECT set_config('tcp_keepalives_idle', '30', false), \
                set_config('tcp_keepalives_interval', '10', false), \
                set_config('tcp_keepalives_count', '3', false), \
                CASE WHEN current_setting('idle_session_timeout', true) IS NULL THEN NULL \
                     ELSE set_config('idle_session_timeout', '0', false) END",
        )
        .await;
}

async fn describe_holder(conn: &mut PgConnection, lock_id: i64) -> Option<String> {
    let (class_id, obj_id) = advisory_lock_parts(lock_id);
    sqlx::query_scalar::<_, String>(
        "SELECT 'Postgres session ' || l.pid || COALESCE(' from ' || host(a.client_addr), '') \
           FROM pg_locks l \
           LEFT JOIN pg_stat_activity a ON a.pid = l.pid \
          WHERE l.locktype = 'advisory' AND l.granted \
            AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
            AND l.classid = $1::bigint::oid AND l.objid = $2::bigint::oid AND l.objsubid = 1 \
          LIMIT 1",
    )
    .bind(i64::from(class_id))
    .bind(i64::from(obj_id))
    .fetch_optional(conn)
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection;

    #[test]
    fn lock_parts_match_the_node_release() {
        // SchemaMigrationRunnerLock.ts: classid 1869505762, objid 2493087747.
        assert_eq!(
            advisory_lock_parts(8_029_466_109_966_647_299),
            (1_869_505_762, 2_493_087_747)
        );
        assert_eq!(advisory_lock_parts(-1), (u32::MAX, u32::MAX));
        assert_eq!(advisory_lock_parts(0), (0, 0));
    }

    #[test]
    fn the_default_policy_is_the_migrations_one() {
        let policy = AdvisoryLockPolicy::default();
        assert_eq!(policy, AdvisoryLockPolicy::migrations());
        assert_eq!(policy.wait_timeout, Duration::from_secs(900));
        assert_eq!(policy.poll_interval, Duration::from_secs(1));
    }

    #[test]
    fn lock_errors_say_what_happened() {
        let timeout = AdvisoryLockTimeout {
            lock_id: 1,
            waited: Duration::from_secs(2),
            holder: None,
        };
        assert!(AdvisoryLockError::Timeout(timeout)
            .to_string()
            .starts_with("gave up after 2 s"));
        assert_eq!(
            AdvisoryLockError::from(sqlx::Error::PoolClosed).to_string(),
            format!("postgres error: {}", sqlx::Error::PoolClosed)
        );
    }

    #[tokio::test]
    async fn the_holder_is_named_while_there_is_one() -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let mut holder = PgConnection::connect(db.url()).await?;
        let mut waiter = PgConnection::connect(db.url()).await?;
        let lock_id = 4_242_424_242_i64;
        assert_eq!(describe_holder(&mut waiter, lock_id).await, None);
        acquire_advisory_lock(&mut holder, lock_id, AdvisoryLockPolicy::default()).await?;
        let named = describe_holder(&mut waiter, lock_id).await;
        assert!(named.is_some_and(|n| n.starts_with("Postgres session ") && n.contains(" from ")));
        release_advisory_lock(&mut holder, lock_id).await;
        assert_eq!(describe_holder(&mut waiter, lock_id).await, None);
        holder.close().await?;
        waiter.close().await?;
        Ok(())
    }

    #[test]
    fn a_timeout_names_the_holder_and_the_lock() {
        let timeout = AdvisoryLockTimeout {
            lock_id: 8_029_466_109_966_647_299,
            waited: Duration::from_secs(900),
            holder: Some("Postgres session 7 from 10.0.0.5".to_string()),
        };
        let text = timeout.to_string();
        assert!(text.contains("900 s"));
        assert!(text.contains("(Postgres session 7 from 10.0.0.5)"));
        assert!(text.contains("classid 1869505762 and objid 2493087747"));
        let anonymous = AdvisoryLockTimeout {
            holder: None,
            ..timeout
        };
        assert!(anonymous.to_string().contains("lock 8029466109966647299."));
    }
}
