//! A lock per record - a record's state timeline, an incident's postmortem, a grouping key -
//! kept only while somebody holds it or waits for it, so the locks of the records a server
//! has touched do not pile up for as long as it runs.
//!
//! A [`RecordLock`] is one that every server of an installation waits for: this process's, and
//! Valkey's under the name Node gives it. It holds no connection to PostgreSQL. A lock kept there
//! (`pg_advisory_xact_lock`) holds one for as long as it is held, and the work under it asks the
//! same pool for more: once as many are held as the pool has connections, none of them can go
//! on, nor can anybody else, until the pool refuses them.

use ou_cache::redis_semaphore::{HeldLock, LockRequest, LostLockError, Semaphore, SemaphoreError};
use ou_db_pg::heap_future::boxed;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// A key's lock, and how many hold it or wait for it.
struct KeyLock {
    lock: Arc<AsyncMutex<()>>,
    users: usize,
}

/// One lock per key: made when first asked for, dropped once nobody holds or waits for it.
#[derive(Default)]
struct RecordLocks(Mutex<HashMap<String, KeyLock>>);

impl RecordLocks {
    /// Waits for `key`'s lock, and holds it until the guard is dropped.
    async fn lock(&self, key: String) -> RecordLockGuard<'_> {
        let lock = {
            let mut locks = self.0.lock();
            let entry = locks.entry(key.clone()).or_insert_with(|| KeyLock {
                lock: Arc::new(AsyncMutex::new(())),
                users: 0,
            });
            entry.users += 1;
            Arc::clone(&entry.lock)
        };
        // Made before the wait: a wait given up on lets go of the key all the same.
        let mut held = RecordLockGuard {
            locks: self,
            key,
            guard: None,
        };
        held.guard = Some(lock.lock_owned().await);
        held
    }
}

/// A key's lock, held (or waited for, until [`RecordLocks::lock`] returns it). Dropping it lets
/// go of the lock, and drops the key's lock once nobody else holds or waits for it.
struct RecordLockGuard<'a> {
    locks: &'a RecordLocks,
    key: String,
    guard: Option<OwnedMutexGuard<()>>,
}

impl fmt::Debug for RecordLockGuard<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordLockGuard")
            .field("is_held", &self.guard.is_some())
            .finish()
    }
}

impl Drop for RecordLockGuard<'_> {
    fn drop(&mut self) {
        self.guard = None;
        let mut locks = self.locks.0.lock();
        // Each holder and waiter was counted under the map's lock as it came: with none left,
        // whoever comes next finds the key gone, and makes its lock afresh.
        let users = locks.get_mut(&self.key).map_or(0, |entry| {
            entry.users -= 1;
            entry.users
        });
        if users == 0 {
            locks.remove(&self.key);
        }
    }
}

/// Where a [`RecordLock`] is taken among the servers of an installation.
static AMONG_SERVERS: OnceLock<Semaphore> = OnceLock::new();

/// When Valkey last failed to answer though its connection was up. It is not asked again for
/// [`LEFT_ALONE`]: the changes that stand in line for one lock would else each wait for it to
/// fail, one after the other.
static FAILED_AT: Mutex<Option<Instant>> = Mutex::new(None);
const LEFT_ALONE: Duration = Duration::from_secs(5);

/// This process's part of every [`RecordLock`], by its name in Valkey.
static IN_THIS_PROCESS: LazyLock<RecordLocks> = LazyLock::new(RecordLocks::default);

/// Takes every [`RecordLock`] in Valkey too from now on, so that the servers of an installation
/// wait for each other. The app says so once, as it starts. A process that is never told has no
/// Valkey: it is its installation's only server, and the locks it keeps itself are enough.
pub fn lock_among_servers(valkey: Semaphore) {
    // Told again (tests build the app more than once): the first Valkey stays.
    let _ = AMONG_SERVERS.set(valkey);
}

/// Which lock of a record: what it is for, and the record, as Node names both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LockName {
    namespace: String,
    key: String,
}

impl LockName {
    /// The lock of `key` for `namespace`: `mutex:<namespace>-<key>` in Valkey.
    pub(crate) fn new(namespace: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            key: key.into(),
        }
    }
}

/// How long a [`RecordLock`] is waited for, and how soon one is free again whose server died.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LockTimes {
    /// How long it lasts in Valkey once nobody renews it. A holder does, for as long as it
    /// works.
    pub(crate) lasts: Duration,
    /// How long another server's is waited for.
    pub(crate) wait: Duration,
}

/// A record's lock in Valkey, held.
#[derive(Debug)]
struct AmongServers {
    valkey: Semaphore,
    lock: HeldLock,
}

impl AmongServers {
    /// Takes it. `None` where this process is the only server, and where it cannot be had -
    /// Valkey does not answer, or another server has held it for longer than `times.wait`: the
    /// work then goes ahead under this process's lock alone, as Node's did without its lock.
    async fn take(name: LockName, times: LockTimes) -> Option<Self> {
        let valkey = AMONG_SERVERS.get()?.clone();
        let failed_lately = FAILED_AT.lock().is_some_and(|at| at.elapsed() < LEFT_ALONE);
        if failed_lately || !valkey.is_connected() {
            return None;
        }
        let request = LockRequest {
            lock_timeout: Some(times.lasts),
            acquire_timeout: Some(times.wait),
            on_lock_lost: Some(Arc::new(|lost: LostLockError| {
                tracing::error!(key = %lost.key, "A record's lock was lost before its work ended");
            })),
            ..LockRequest::new(name.namespace, name.key)
        };
        match boxed(|| valkey.lock(request)).await {
            Ok(lock) => Some(Self { valkey, lock }),
            Err(error) => {
                if !matches!(error, SemaphoreError::Timeout { .. }) {
                    *FAILED_AT.lock() = Some(Instant::now());
                }
                tracing::error!(%error, "Going ahead without a record's lock among the servers");
                None
            }
        }
    }

    /// Gives it back. One that cannot be given back runs out by itself.
    async fn give_back(self) {
        if let Err(error) = boxed(|| self.valkey.release(&self.lock)).await {
            tracing::error!(%error, key = self.lock.key(), "A record's lock was not given back");
        }
    }
}

/// A record's lock among all servers of the installation, held until it is let go of
/// ([`Self::release`]) or dropped.
#[derive(Debug)]
pub(crate) struct RecordLock {
    /// Held while Valkey's is waited for and until that is given back, so the changes of one
    /// server stand in line here, and only one of them asks Valkey.
    here: Option<RecordLockGuard<'static>>,
    among_servers: Option<AmongServers>,
}

impl RecordLock {
    /// Waits for the lock of `name`, and holds it.
    pub(crate) async fn take(name: LockName, times: LockTimes) -> Self {
        let here = IN_THIS_PROCESS
            .lock(format!("{}-{}", name.namespace, name.key))
            .await;
        // Made before the wait: a wait given up on lets go of this process's lock all the same.
        let mut held = Self {
            here: Some(here),
            among_servers: None,
        };
        held.among_servers = AmongServers::take(name, times).await;
        held
    }

    /// Lets go of it: the next in line has it once this returns.
    pub(crate) async fn release(mut self) {
        if let Some(among_servers) = self.among_servers.take() {
            among_servers.give_back().await;
        }
        self.here = None;
    }
}

impl Drop for RecordLock {
    fn drop(&mut self) {
        let Some(among_servers) = self.among_servers.take() else {
            return;
        };
        // Its work failed or was given up on half way. Valkey is told behind it, and who waits
        // in this process waits until it was.
        let here = self.here.take();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                among_servers.give_back().await;
                drop(here);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::TimelineStateLock;
    use crate::rules::{episode_grouping_lock, episode_membership_lock, RuleLocks};
    use tokio::time::timeout;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    /// Long enough for a wait that is let through to end.
    const LET_THROUGH: Duration = Duration::from_secs(5);
    /// Long enough to tell that a wait is held up.
    const HELD_UP: Duration = Duration::from_millis(150);

    const TIMES: LockTimes = LockTimes {
        lasts: Duration::from_secs(5),
        wait: Duration::from_secs(10),
    };

    /// Another server of the installation: this process's locks stand in for Valkey's.
    fn another_server() -> Semaphore {
        lock_among_servers(Semaphore::in_process());
        Semaphore::in_process()
    }

    /// Whether `server` gets the lock at its first try. It keeps none.
    async fn is_free(server: &Semaphore, namespace: &str, key: &str) -> bool {
        let request = LockRequest {
            acquire_attempts_limit: Some(1),
            ..LockRequest::new(namespace, key)
        };
        match server.lock(request).await {
            Ok(lock) => server.release(&lock).await.is_ok(),
            Err(_) => false,
        }
    }

    /// Kept while somebody holds or waits for it and let go of after, the locks of a server do not
    /// pile up for as long as it runs (#13875).
    #[tokio::test]
    async fn a_lock_is_kept_while_held_or_waited_for_and_let_go_after() -> TestResult {
        let locks = RecordLocks::default();
        let kept = || locks.0.lock().len();
        let lock = |key: &str| locks.lock(key.to_string());

        let first = timeout(LET_THROUGH, lock("a")).await?;
        // Nobody else waits for another record's.
        let other = timeout(LET_THROUGH, lock("b")).await?;
        assert_eq!(kept(), 2);
        drop(other);

        let second = lock("a");
        tokio::pin!(second);
        assert!(timeout(HELD_UP, &mut second).await.is_err());
        // The holder lets go; the lock is kept for the one waiting.
        drop(first);
        assert_eq!(kept(), 1);
        let second = timeout(LET_THROUGH, &mut second).await?;
        // A wait given up on leaves nothing behind.
        assert!(timeout(HELD_UP, lock("a")).await.is_err());
        assert_eq!(kept(), 1);
        drop(second);
        assert_eq!(kept(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn the_servers_wait_for_each_other() -> TestResult {
        let other = another_server();
        let theirs = other.lock(LockRequest::new("T.create", "one")).await?;
        let ours = RecordLock::take(LockName::new("T.create", "one"), TIMES);
        tokio::pin!(ours);
        assert!(timeout(HELD_UP, &mut ours).await.is_err());
        other.release(&theirs).await?;
        let ours = timeout(LET_THROUGH, ours).await?;

        assert!(!is_free(&other, "T.create", "one").await);
        assert!(is_free(&other, "T.create", "two").await);
        ours.release().await;
        assert!(is_free(&other, "T.create", "one").await);
        Ok(())
    }

    #[tokio::test]
    async fn work_goes_ahead_when_another_server_keeps_the_lock_too_long() -> TestResult {
        let other = another_server();
        let theirs = other.lock(LockRequest::new("T.create", "slow")).await?;
        let times = LockTimes {
            wait: Duration::from_millis(50),
            ..TIMES
        };
        let ours = timeout(
            LET_THROUGH,
            RecordLock::take(LockName::new("T.create", "slow"), times),
        )
        .await?;
        assert!(ours.among_servers.is_none());
        // It is still theirs, and letting go of ours leaves it so.
        ours.release().await;
        assert!(!is_free(&other, "T.create", "slow").await);
        other.release(&theirs).await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_lock_dropped_half_way_is_given_back() -> TestResult {
        let other = another_server();
        let name = LockName::new("T.create", "dropped");
        drop(RecordLock::take(name.clone(), TIMES).await);
        // The next in this process waits until it was, and has it.
        let next = timeout(LET_THROUGH, RecordLock::take(name, TIMES)).await?;
        assert!(next.among_servers.is_some());
        next.release().await;
        assert!(is_free(&other, "T.create", "dropped").await);
        Ok(())
    }

    /// While an installation is upgraded, servers of both kinds change the same records.
    #[tokio::test]
    async fn the_locks_have_the_names_node_gave_them() -> TestResult {
        let other = another_server();
        let id = Uuid::new_v4();
        let state = TimelineStateLock::acquire(
            "IncidentStateTimeline",
            &id.to_string().to_ascii_uppercase(),
        )
        .await;
        assert!(!is_free(&other, "IncidentStateTimeline.create", &id.to_string()).await);
        state.release().await;

        let (project, rule) = (Uuid::new_v4(), Uuid::new_v4());
        let group = format!("{project}-{rule}-title:disk full");
        for (episode, engine) in [
            (
                "IncidentEpisode",
                "IncidentGroupingEngine.groupIncidentWithRule",
            ),
            ("AlertEpisode", "AlertGroupingEngine.groupAlertWithRule"),
        ] {
            let mut locks = RuleLocks::take([episode_grouping_lock(
                episode,
                project,
                rule,
                "title:disk full",
            )])
            .await;
            locks.take_more(episode_membership_lock(episode, id)).await;
            // Asked for twice, waited for once.
            timeout(
                LET_THROUGH,
                locks.take_more(episode_membership_lock(episode, id)),
            )
            .await?;
            assert!(!is_free(&other, engine, &group).await);
            let members = format!("{episode}.membership");
            assert!(!is_free(&other, &members, &id.to_string()).await);
            locks.release().await;
            assert!(is_free(&other, engine, &group).await);
            assert!(is_free(&other, &members, &id.to_string()).await);
        }
        Ok(())
    }
}
