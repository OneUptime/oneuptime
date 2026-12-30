//! How many answers of Topology this process reads at a time, and who shares one (Node's
//! `TopologyConcurrencyLimiter.ts` and `TopologyResponseCache.ts`).
//!
//! An answer is reduced from a project's whole inventory, over a connection of the pool that
//! signing in and every other request take theirs from. So only a few are read at a time, and
//! fewer for one project. The rest wait without a connection, and are told to try again once too
//! many wait or one waited too long. A read that has started goes on to its end and keeps its
//! place until then, as the database works on it so long; who goes away while waiting gives the
//! place up.
//!
//! The two maps are the same for everybody who reads a project's whole inventory. What was read of
//! one is kept for a minute, and those who ask for it while it is being read wait for that read.
//! Whether somebody may see it is asked before, on every request: nothing of that is kept here.
//! Somebody whose role reaches some of the items gets a map of those, which is neither kept nor
//! shared ([`TopologyReads::answer`]).

use crate::state::StoreResult;
use crate::PlatformError;
use axum::body::Bytes;
use chrono::{DateTime, Utc};
use futures::future::{BoxFuture, FutureExt as _, Shared, WeakShared};
use moka::future::Cache;
use ou_runtime::keyed_limiter::{KeyedLimiter, KeyedLimits, KeyedSlot};
use ou_runtime::requests;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// How many answers are read at a time, each over a connection of its own: one for so many
/// connections of the pool, and never more than this.
const CONNECTIONS_FOR_EACH_READ: u32 = 10;
const MOST_READ_AT_A_TIME: usize = 4;

/// How many wait for their turn, how many of them for one project, and how long.
const MOST_WAITING: usize = 64;
const MOST_WAITING_OF_A_PROJECT: usize = 16;
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// What a person is told once more wait or one waited longer, and after how many seconds to ask
/// again.
const BUSY: &str = "The topology service is busy. Try again in a moment.";
const ASK_AGAIN_AFTER: u64 = 5;

/// How long a map is kept, and how much of all of them, in bytes.
const KEPT_FOR: Duration = Duration::from_secs(60);
const MOST_KEPT: u64 = 128 * 1024 * 1024;

/// What the store finds, once it is asked.
pub(super) type StoreRead = BoxFuture<'static, StoreResult<Value>>;
/// An answer as it is sent, or why there is none.
pub(super) type Answer = Result<Bytes, PlatformError>;
type Answering = BoxFuture<'static, Answer>;

/// Which of the two maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum TopologyView {
    ServiceMap,
    Infrastructure,
}

/// A map of a project, over a range that starts with a minute.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ProjectMap {
    pub(super) view: TopologyView,
    pub(super) project_id: String,
    pub(super) range_start: DateTime<Utc>,
}

/// The answers of Topology this process reads, and the maps it keeps.
pub(crate) struct TopologyReads {
    places: Arc<KeyedLimiter>,
    kept: Cache<ProjectMap, Bytes>,
    /// The maps being read or waiting for it, each as long as somebody waits for it or it is
    /// being read.
    under_way: Mutex<HashMap<ProjectMap, WeakShared<Answering>>>,
}

impl TopologyReads {
    /// The reads of a process whose requests share the connections of `pool`, if it has one.
    pub(crate) fn over(pool: Option<&PgPool>) -> Arc<Self> {
        let connections = pool.map_or(u32::MAX, |pool| pool.options().get_max_connections());
        Arc::new(Self {
            places: KeyedLimiter::new(places_over(connections)),
            kept: Cache::builder()
                .max_capacity(MOST_KEPT)
                .weigher(|_: &ProjectMap, json: &Bytes| {
                    u32::try_from(json.len()).unwrap_or(u32::MAX)
                })
                .time_to_live(KEPT_FOR)
                .build(),
            under_way: Mutex::default(),
        })
    }

    /// What `read` finds for `project_id`, once its turn has come.
    pub(super) async fn answer(&self, project_id: &str, read: StoreRead) -> Answer {
        let place = self.place(project_id).await?;
        to_its_end(async move {
            let answer = as_sent(read.await);
            drop(place);
            answer
        })
        .await
    }

    /// `map` as it is kept, unless it is asked for `fresh`; else as the read of it under way
    /// finds it, or `read` where there is none.
    pub(super) async fn map(
        self: &Arc<Self>,
        map: ProjectMap,
        fresh: bool,
        read: StoreRead,
    ) -> Answer {
        if !fresh {
            if let Some(kept) = self.kept.get(&map).await {
                return Ok(kept);
            }
        }
        self.join(map, read).await
    }

    /// The read of `map` under way, or one that starts now.
    fn join(self: &Arc<Self>, map: ProjectMap, read: StoreRead) -> Shared<Answering> {
        let mut under_way = self.under_way.lock();
        if let Some(joined) = under_way.get(&map).and_then(WeakShared::upgrade) {
            return joined;
        }
        // Those that have ended, and those nobody waited for any more.
        under_way.retain(|_, read| read.upgrade().is_some());
        let started = Arc::clone(self)
            .read_map(map.clone(), read)
            .boxed()
            .shared();
        under_way.extend(started.downgrade().map(|read| (map, read)));
        started
    }

    /// Reads `map` once its turn has come, and keeps what was read.
    async fn read_map(self: Arc<Self>, map: ProjectMap, read: StoreRead) -> Answer {
        let place = self.place(&map.project_id).await?;
        // Held until the read has ended: who asks for the map before then joins it, also when
        // all who waited for it have gone.
        let joinable = self
            .under_way
            .lock()
            .get(&map)
            .and_then(WeakShared::upgrade);
        to_its_end(async move {
            let answer = as_sent(read.await);
            if let Ok(json) = &answer {
                self.kept.insert(map, json.clone()).await;
            }
            drop((place, joinable));
            answer
        })
        .await
    }

    /// A place for `project_id`, waited for in its turn.
    async fn place(&self, project_id: &str) -> Result<KeyedSlot, PlatformError> {
        let place = self.places.acquire(project_id).await;
        place.map_err(|_| PlatformError::TooManyRequests {
            message: BUSY.to_string(),
            retry_after_secs: ASK_AGAIN_AFTER,
        })
    }
}

/// How many are read at a time in a process whose requests share `connections`: half of them at
/// most for one project.
fn places_over(connections: u32) -> KeyedLimits {
    let share = connections / CONNECTIONS_FOR_EACH_READ;
    let max_running = usize::try_from(share)
        .unwrap_or(usize::MAX)
        .clamp(1, MOST_READ_AT_A_TIME);
    KeyedLimits {
        max_running,
        max_running_per_key: (max_running / 2).max(1),
        max_waiting: MOST_WAITING,
        max_waiting_per_key: MOST_WAITING_OF_A_PROJECT,
        max_wait: LONGEST_WAIT,
    }
}

/// Waits for `answering`, which goes on to its end also when nobody waits for it any more.
async fn to_its_end(answering: impl Future<Output = Answer> + Send + 'static) -> Answer {
    match requests::spawn(answering).await {
        Ok(answer) => answer,
        Err(stopped) => Err(PlatformError::Internal(format!(
            "Reading an answer of Topology stopped: {stopped}"
        ))),
    }
}

/// What was read, as it is sent.
fn as_sent(read: StoreResult<Value>) -> Answer {
    serde_json::to_vec(&read?)
        .map(Bytes::from)
        .map_err(|err| PlatformError::Internal(format!("An answer of Topology is no JSON: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Semaphore;
    use tokio::task::JoinHandle;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Stands for the database: counts the reads as they start, and lets each end once
    /// [`Self::answers`] has a permit for it, with its number.
    #[derive(Clone)]
    struct Database {
        started: Arc<AtomicUsize>,
        answers: Arc<Semaphore>,
    }

    impl Database {
        fn new() -> Self {
            Self {
                started: Arc::default(),
                answers: Arc::new(Semaphore::new(0)),
            }
        }

        fn read(&self) -> StoreRead {
            let database = self.clone();
            async move {
                let number = database.started.fetch_add(1, Ordering::SeqCst) + 1;
                let Ok(permit) = database.answers.acquire().await else {
                    return Err(PlatformError::Internal("The database is away.".to_string()));
                };
                permit.forget();
                Ok(json!(number))
            }
            .boxed()
        }

        fn started(&self) -> usize {
            self.started.load(Ordering::SeqCst)
        }
    }

    fn service_map_of(project_id: &str) -> ProjectMap {
        ProjectMap {
            view: TopologyView::ServiceMap,
            project_id: project_id.to_string(),
            range_start: DateTime::UNIX_EPOCH,
        }
    }

    /// Asks for the service map of `project_id` in a task of its own, which waits for it once
    /// this returns.
    async fn ask(
        reads: &Arc<TopologyReads>,
        database: &Database,
        project_id: &str,
    ) -> JoinHandle<Answer> {
        let (reads, map, read) = (
            Arc::clone(reads),
            service_map_of(project_id),
            database.read(),
        );
        let asked = tokio::spawn(async move { reads.map(map, false, read).await });
        settle().await;
        asked
    }

    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn those_who_ask_for_a_map_share_its_read_and_get_what_is_kept_of_it() -> TestResult {
        let (reads, database) = (TopologyReads::over(None), Database::new());
        let first = ask(&reads, &database, "project-a").await;
        let second = ask(&reads, &database, "project-a").await;
        let other = ask(&reads, &database, "project-b").await;
        assert_eq!(database.started(), 2);
        database.answers.add_permits(2);
        assert_eq!(first.await??, "1");
        assert_eq!(second.await??, "1");
        assert_eq!(other.await??, "2");

        let map = || service_map_of("project-a");
        assert_eq!(reads.map(map(), false, database.read()).await?, "1");
        assert_eq!(database.started(), 2);
        let infrastructure = ProjectMap {
            view: TopologyView::Infrastructure,
            ..map()
        };
        database.answers.add_permits(2);
        let read = database.read();
        assert_eq!(reads.map(infrastructure, false, read).await?, "3");

        // Asked for anew, it is read again, for everybody.
        assert_eq!(reads.map(map(), true, database.read()).await?, "4");
        assert_eq!(reads.map(map(), false, database.read()).await?, "4");
        assert_eq!((database.started(), reads.places.running()), (4, 0));
        Ok(())
    }

    #[tokio::test]
    async fn a_read_that_failed_is_not_kept() -> TestResult {
        let (reads, away, back) = (TopologyReads::over(None), Database::new(), Database::new());
        away.answers.close();
        let map = || service_map_of("project-a");
        assert!(reads.map(map(), false, away.read()).await.is_err());
        back.answers.add_permits(1);
        assert_eq!(reads.map(map(), false, back.read()).await?, "1");
        Ok(())
    }

    #[tokio::test]
    async fn a_map_nobody_waits_for_gives_its_place_up_unless_it_is_being_read() -> TestResult {
        let (reads, database) = (TopologyReads::over(None), Database::new());
        let drawers = [(); 2].map(|()| {
            let (reads, read) = (Arc::clone(&reads), database.read());
            tokio::spawn(async move { reads.answer("project-a", read).await })
        });
        // The project has no place left: its map waits, for as long as somebody waits for it.
        let first = ask(&reads, &database, "project-a").await;
        let second = ask(&reads, &database, "project-a").await;
        assert_eq!((reads.places.running(), reads.places.waiting()), (2, 1));
        first.abort();
        settle().await;
        assert_eq!(reads.places.waiting(), 1);
        second.abort();
        settle().await;
        assert_eq!((database.started(), reads.places.waiting()), (2, 0));

        database.answers.add_permits(2);
        for drawer in drawers {
            drawer.await??;
        }
        // Being read, it is read to its end: who asks for it then waits for the same read.
        let gone = ask(&reads, &database, "project-a").await;
        gone.abort();
        settle().await;
        assert_eq!((database.started(), reads.places.running()), (3, 1));
        let next = ask(&reads, &database, "project-a").await;
        assert_eq!(database.started(), 3);
        database.answers.add_permits(1);
        assert_eq!(next.await??, "3");
        assert_eq!(reads.places.running(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_read_nobody_waits_for_any_more_keeps_its_place_to_its_end() -> TestResult {
        let (reads, database) = (TopologyReads::over(None), Database::new());
        let (asking, read) = (Arc::clone(&reads), database.read());
        let gone = tokio::spawn(async move { asking.answer("project-a", read).await });
        settle().await;
        gone.abort();
        settle().await;
        assert_eq!((database.started(), reads.places.running()), (1, 1));
        database.answers.add_permits(1);
        settle().await;
        assert_eq!(reads.places.running(), 0);
        Ok(())
    }

    #[test]
    fn a_process_reads_over_a_tenth_of_its_connections_at_most() {
        for (connections, at_a_time, for_one_project) in [
            (1, 1, 1),
            (10, 1, 1),
            (20, 2, 1),
            (39, 3, 1),
            (50, 4, 2),
            (300, 4, 2),
        ] {
            let places = places_over(connections);
            assert_eq!(
                (places.max_running, places.max_running_per_key),
                (at_a_time, for_one_project),
                "{connections} connections"
            );
        }
    }
}
