//! Distributed locking for a record's workspace channels without holding a PostgreSQL connection
//! across Slack, Microsoft Teams, Mattermost or Matrix requests (#21687).
//!
//! Each lock takes:
//! 1. A per-project concurrency permit ([`PER_PROJECT_LOCKS_AT_ONCE`]) so one project's slow
//!    workspace cannot consume another project's turns on this server.
//! 2. A server-wide safety permit (from [`super::RecordChannels`]).
//! 3. A PostgreSQL lease row in `ou_cron_leases` ([`SharedLock`]) so two servers never open the
//!    same record's channel at once, while releasing the database connection immediately between
//!    acquire, renewal, and release.

use std::collections::HashMap;
#[cfg(any(test, feature = "testkit"))]
use std::future::Future;
use std::sync::{Arc, LazyLock, Weak};
use std::time::{Duration, Instant};

use ou_jobs::lock::SharedLock;
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How many record channel locks one project may hold concurrently on this server (#21687).
/// Kept well below [`super::LOCKS_AT_ONCE`] so one project's slow workspace cannot starve others.
pub(super) const PER_PROJECT_LOCKS_AT_ONCE: usize = 16;

/// Maximum lease name length before hashing so `lock:<name>` always fits `ou_cron_leases.job_name`
/// (`VARCHAR(200)`).
const MAX_LEASE_NAME_BYTES: usize = 190;

static PROJECT_SEMAPHORES: LazyLock<Mutex<HashMap<String, Weak<Semaphore>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(any(test, feature = "testkit"))]
tokio::task_local! {
    static TEST_LOCK_WAIT: Duration;
}

/// Runs `future` with a shorter record-channel lock wait for deterministic timeout tests (#21687).
#[cfg(any(test, feature = "testkit"))]
pub async fn with_lock_wait<F: Future>(wait: Duration, future: F) -> F::Output {
    TEST_LOCK_WAIT.scope(wait, future).await
}

/// The `ou_cron_leases` lock name (without `lock:` prefix) for `key` (#21687).
pub(crate) fn lease_name(key: &str) -> String {
    let candidate = format!("workspace-record-channels:{key}");
    if candidate.len() <= MAX_LEASE_NAME_BYTES {
        candidate
    } else {
        let digest = Sha256::digest(key.as_bytes());
        format!("workspace-record-channels:sha256:{digest:x}")
    }
}

/// Test helper returning [`lease_name`] so integration tests can hold a competing [`SharedLock`].
#[cfg(any(test, feature = "testkit"))]
pub fn test_lease_name(key: &str) -> String {
    lease_name(key)
}

/// A record-channel lock held across processes without pinning a PostgreSQL connection.
pub(super) struct HeldLock {
    _shared: SharedLock,
    _project_permit: Option<OwnedSemaphorePermit>,
    _server_permit: OwnedSemaphorePermit,
}

fn project_semaphore(project_id: &str) -> Arc<Semaphore> {
    let mut map = PROJECT_SEMAPHORES.lock();
    if let Some(existing) = map.get(project_id).and_then(Weak::upgrade) {
        return existing;
    }
    map.retain(|_, weak| weak.strong_count() > 0);
    let sem = Arc::new(Semaphore::new(PER_PROJECT_LOCKS_AT_ONCE));
    map.insert(project_id.to_owned(), Arc::downgrade(&sem));
    sem
}

pub(super) fn effective_wait(default: Duration) -> Duration {
    #[cfg(any(test, feature = "testkit"))]
    {
        TEST_LOCK_WAIT.try_with(|wait| *wait).unwrap_or(default)
    }
    #[cfg(not(any(test, feature = "testkit")))]
    {
        default
    }
}

/// Acquires the per-project concurrency slot and the distributed [`SharedLock`] for `key`,
/// logging a warning whenever the wait times out or PostgreSQL fails (#21687).
pub(super) async fn acquire(
    pool: &PgPool,
    server_permit: OwnedSemaphorePermit,
    project_id: Option<&str>,
    wait: Duration,
    key: &str,
) -> Option<HeldLock> {
    let deadline = Instant::now() + wait;
    let project_permit = match project_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(project_id) => {
            let sem = project_semaphore(project_id);
            let permit = match Arc::clone(&sem).try_acquire_owned() {
                Ok(permit) => Some(permit),
                Err(_) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    tokio::time::timeout(remaining, sem.acquire_owned())
                        .outside()
                        .await
                        .ok()
                        .and_then(Result::ok)
                }
            };
            if permit.is_none() {
                tracing::warn!(
                    project_id,
                    key,
                    wait_ms = wait.as_millis(),
                    "record channel lock waited too long for a per-project slot"
                );
                return None;
            }
            permit
        }
        None => None,
    };

    let remaining = deadline.saturating_duration_since(Instant::now());
    let name = lease_name(key);
    match SharedLock::wait_for(pool, &name, remaining).outside().await {
        Ok(Some(shared)) => Some(HeldLock {
            _shared: shared,
            _project_permit: project_permit,
            _server_permit: server_permit,
        }),
        Ok(None) => {
            tracing::warn!(
                project_id,
                key,
                wait_ms = wait.as_millis(),
                "another change held a record's channel lock for too long"
            );
            None
        }
        Err(error) => {
            tracing::warn!(
                project_id,
                key,
                %error,
                "a record's channel lock could not be acquired"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_name_stays_within_cron_leases_column_limit() {
        let short = lease_name("abc-123");
        assert_eq!(short, "workspace-record-channels:abc-123");
        assert!(short.len() <= MAX_LEASE_NAME_BYTES);

        let long_key = "x".repeat(300);
        let hashed = lease_name(&long_key);
        assert!(hashed.starts_with("workspace-record-channels:sha256:"));
        assert!(hashed.len() <= MAX_LEASE_NAME_BYTES);
        assert_eq!(hashed, lease_name(&long_key));
    }
}
