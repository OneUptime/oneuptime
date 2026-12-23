//! The places a server's jobs hold while they may use the database.
//!
//! The jobs of the queues share the connections to PostgreSQL with the requests the server
//! answers, so only so many of them may use the database at once
//! (`DATABASE_MAX_QUEUE_JOB_CONNECTIONS`). A job holds one of those places while it runs, and
//! gives it up while it waits for something else ([`WaitsOutside::outside`]): an answer over
//! HTTP, a mail server, ClickHouse, a script. Jobs that wait a minute for an address that hangs
//! then keep no other job from starting. Node bounded the connections its jobs held at one time,
//! not the jobs (`QueueJobConnections.ts`), which comes to the same.
//!
//! The queues that page people have places of their own, which no other queue's jobs take.

use crate::app_metrics::database::{observe_queue_job_connections, QueueJobConnectionsSnapshot};
use parking_lot::Mutex;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How long a job waits to have a place again once what it waited for came. It goes on without
/// one then: it may hold a connection, which the jobs that have the places may be waiting for.
const TAKEN_AGAIN_WITHIN: Duration = Duration::from_secs(5);

/// Of how many places each queue that comes first has one to itself.
const ONE_KEPT_IN: usize = 10;

tokio::task_local! {
    /// The place of the job this task runs.
    static HELD: Arc<JobPlace>;
}

/// The places of a process's jobs.
pub struct JobPlaces {
    all: usize,
    /// Those any queue's job takes.
    shared: Arc<Semaphore>,
    /// Those kept for a queue that comes first, by its name.
    kept: Vec<(&'static str, Arc<Semaphore>)>,
    /// How many jobs wait for one.
    waiting: AtomicUsize,
}

impl fmt::Debug for JobPlaces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let free = |places: &Semaphore| places.available_permits();
        let kept = self
            .kept
            .iter()
            .map(|(queue, places)| (queue, free(places)));
        f.debug_struct("JobPlaces")
            .field("all", &self.all)
            .field("shared_free", &free(&self.shared))
            .field("kept_free", &kept.collect::<Vec<_>>())
            .field("waiting", &self.waiting.load(Ordering::Acquire))
            .finish()
    }
}

impl JobPlaces {
    /// `all` places (at least one), of which each queue of `first` has a tenth to itself, and at
    /// least one, in that order for as long as half of the places are left to every queue.
    pub fn new(all: usize, first: &[&'static str]) -> Self {
        let all = all.max(1);
        let each = (all / ONE_KEPT_IN).max(1);
        let mut shared = all;
        let mut kept = Vec::new();
        for queue in first {
            if shared - each < all.div_ceil(2) {
                break;
            }
            shared -= each;
            kept.push((*queue, Arc::new(Semaphore::new(each))));
        }
        Self {
            all,
            shared: Arc::new(Semaphore::new(shared)),
            kept,
            waiting: AtomicUsize::new(0),
        }
    }

    /// Those a job of `queue` may take: the queue's own first.
    fn of(&self, queue: &str) -> impl Iterator<Item = &Arc<Semaphore>> {
        let own = self.kept.iter().find(|(kept_for, _)| *kept_for == queue);
        own.map(|(_, places)| places)
            .into_iter()
            .chain([&self.shared])
    }

    /// One of them that is free now.
    fn free(&self, queue: &str) -> Option<OwnedSemaphorePermit> {
        self.of(queue)
            .find_map(|places| Arc::clone(places).try_acquire_owned().ok())
    }

    /// The first of them to be free.
    async fn next(&self, queue: &str) -> Option<OwnedSemaphorePermit> {
        if let Some(permit) = self.free(queue) {
            return Some(permit);
        }
        let _waiting = Waiting::start(&self.waiting);
        let mut of_queue = self.of(queue).map(Arc::clone).map(Semaphore::acquire_owned);
        match (of_queue.next(), of_queue.next()) {
            (Some(own), Some(shared)) => tokio::select! {
                permit = own => permit.ok(),
                permit = shared => permit.ok(),
            },
            (Some(shared), None) => shared.await.ok(),
            (None, _) => None,
        }
    }

    /// Waits for a place for a job of `queue`.
    pub async fn take(self: &Arc<Self>, queue: &'static str) -> JobPlace {
        JobPlace {
            permit: Mutex::new(Held {
                permit: self.next(queue).await,
                outside: 0,
            }),
            places: Arc::clone(self),
            queue,
        }
    }

    /// How many jobs have a place, and how many wait for one.
    pub fn snapshot(&self) -> QueueJobConnectionsSnapshot {
        let kept = self.kept.iter().map(|(_, places)| places);
        let free: usize = kept
            .chain([&self.shared])
            .map(|places| places.available_permits())
            .sum();
        let count = |jobs: usize| u64::try_from(jobs).unwrap_or(u64::MAX);
        QueueJobConnectionsSnapshot {
            running: count(self.all.saturating_sub(free)),
            waiting: count(self.waiting.load(Ordering::Acquire)),
        }
    }

    /// Has the server's own metrics tell [`Self::snapshot`] for as long as these places are used.
    pub fn observe(self: &Arc<Self>) {
        let places = Arc::downgrade(self);
        observe_queue_job_connections(move || places.upgrade().map(|places| places.snapshot()));
    }
}

/// A job counted among those that wait for a place, until it stops waiting.
struct Waiting<'a>(&'a AtomicUsize);

impl<'a> Waiting<'a> {
    fn start(waiting: &'a AtomicUsize) -> Self {
        waiting.fetch_add(1, Ordering::AcqRel);
        Self(waiting)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What a job has of its place now.
struct Held {
    /// `None` while the job waits outside, and when it went on without one.
    permit: Option<OwnedSemaphorePermit>,
    /// How many of the things the job does at once wait outside.
    outside: usize,
}

/// A job's place, held until it is dropped.
pub struct JobPlace {
    permit: Mutex<Held>,
    places: Arc<JobPlaces>,
    queue: &'static str,
}

impl fmt::Debug for JobPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let held = self.permit.lock();
        f.debug_struct("JobPlace")
            .field("queue", &self.queue)
            .field("is_held", &held.permit.is_some())
            .field("outside", &held.outside)
            .finish_non_exhaustive()
    }
}

impl JobPlace {
    /// Runs `job` in this place, which it gives up while it waits outside.
    pub async fn hold_while<F: Future>(self, job: F) -> F::Output {
        HELD.scope(Arc::new(self), job).await
    }

    fn keep(&self, permit: Option<OwnedSemaphorePermit>) {
        let mut held = self.permit.lock();
        if held.outside == 0 && held.permit.is_none() {
            held.permit = permit;
        }
    }

    /// Whether the job is back from everything it waited for, and has no place.
    fn needs_one(&self) -> bool {
        let held = self.permit.lock();
        held.outside == 0 && held.permit.is_none()
    }

    /// Waits for a place again, but no longer than [`TAKEN_AGAIN_WITHIN`].
    async fn take_again(&self) {
        if self.needs_one() {
            let next = self.places.next(self.queue);
            let next = tokio::time::timeout(TAKEN_AGAIN_WITHIN, next).await;
            self.keep(next.ok().flatten());
        }
    }
}

/// A job's wait outside, from its start until it ends or is given up.
struct Away {
    place: Arc<JobPlace>,
    /// Whether what the job waited for came, or was given up on.
    is_over: bool,
    /// Whether the job has its place again, or goes on without one.
    is_back: bool,
}

impl Away {
    fn start(place: Arc<JobPlace>) -> Self {
        let mut held = place.permit.lock();
        held.outside += 1;
        let given_up = held.permit.take();
        drop(held);
        drop(given_up);
        Self {
            place,
            is_over: false,
            is_back: false,
        }
    }

    fn end(&mut self) {
        if !self.is_over {
            self.is_over = true;
            self.place.permit.lock().outside -= 1;
        }
    }

    async fn come_back(mut self) {
        self.end();
        self.place.take_again().await;
        self.is_back = true;
    }
}

impl Drop for Away {
    /// Given up on half way, at a time limit say: the job goes on, and has a place again as soon
    /// as there is one.
    fn drop(&mut self) {
        if self.is_back {
            return;
        }
        self.end();
        if !self.place.needs_one() {
            return;
        }
        let free = self.place.places.free(self.place.queue);
        if free.is_some() {
            self.place.keep(free);
        } else if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(take_again_behind(Arc::downgrade(&self.place)));
        }
    }
}

/// Has the job of `place` a place again as soon as there is one, unless it ends first.
async fn take_again_behind(place: Weak<JobPlace>) {
    let Some((places, queue)) = place
        .upgrade()
        .map(|place| (Arc::clone(&place.places), place.queue))
    else {
        return;
    };
    let next = tokio::time::timeout(TAKEN_AGAIN_WITHIN, places.next(queue)).await;
    if let Some(place) = place.upgrade() {
        place.keep(next.ok().flatten());
    }
}

/// What a job may wait for without its place.
pub trait WaitsOutside: Future + Sized {
    /// Waits for this, which is not the database: a job gives its place up until it came
    /// ([`JobPlaces`]). Outside a job it is only waited for.
    fn outside(self) -> impl Future<Output = Self::Output> + Send
    where
        Self: Send,
        Self::Output: Send,
    {
        async move {
            let Ok(place) = HELD.try_with(Arc::clone) else {
                return self.await;
            };
            let away = Away::start(place);
            let came = self.await;
            away.come_back().await;
            came
        }
    }
}

impl<F: Future> WaitsOutside for F {}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::{oneshot, Notify};
    use tokio::task::JoinSet;
    use tokio::time::{sleep, timeout, Instant};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const CRITICAL: &str = "WorkerCritical";
    const WORKFLOW: &str = "Workflow";

    fn places(all: usize) -> Arc<JobPlaces> {
        Arc::new(JobPlaces::new(all, &[CRITICAL, "WorkerNotifications"]))
    }

    fn free(places: &JobPlaces) -> (usize, Vec<usize>) {
        let of = |places: &Arc<Semaphore>| places.available_permits();
        (
            of(&places.shared),
            places.kept.iter().map(|(_, kept)| of(kept)).collect(),
        )
    }

    #[test]
    fn the_queues_that_come_first_have_places_of_their_own() {
        let first = [CRITICAL, "WorkerNotifications", "MonitorIngest"];
        let kept = |all| free(&JobPlaces::new(all, &first));
        assert_eq!(kept(26), (20, vec![2, 2, 2]));
        assert_eq!(kept(6), (3, vec![1, 1, 1]));
        // Half of them at least are everybody's.
        assert_eq!(kept(4), (2, vec![1, 1]));
        assert_eq!(kept(3), (2, vec![1]));
        assert_eq!(kept(2), (1, vec![1]));
        assert_eq!(kept(1), (1, vec![]));
        assert_eq!(kept(0), (1, vec![]));
    }

    #[tokio::test]
    async fn no_other_queue_takes_the_places_kept_for_one() -> TestResult {
        let places = places(4);
        let mut others = Vec::new();
        for _ in 0..2 {
            others.push(places.take(WORKFLOW).await);
        }
        let mut third = Box::pin(places.take(WORKFLOW));
        assert!(timeout(Duration::from_millis(50), &mut third)
            .await
            .is_err());
        assert_eq!(places.snapshot().waiting, 1);

        // The queue that comes first has its own, then those of everybody.
        let page = timeout(Duration::from_secs(1), places.take(CRITICAL)).await?;
        assert_eq!(places.snapshot().running, 3);
        let mut next_page = Box::pin(places.take(CRITICAL));
        assert!(timeout(Duration::from_millis(50), &mut next_page)
            .await
            .is_err());
        others.pop();
        timeout(Duration::from_secs(1), &mut third).await?;
        others.pop();
        timeout(Duration::from_secs(1), next_page).await?;
        drop(page);
        Ok(())
    }

    /// More jobs than there are places wait outside at the same time, and only as many as there
    /// are places do anything else.
    #[tokio::test(start_paused = true)]
    async fn jobs_that_wait_outside_keep_no_place() -> TestResult {
        let places = places(2);
        let at_work = Arc::new(AtomicUsize::new(0));
        let mut jobs = JoinSet::new();
        for _ in 0..50 {
            let place = places.take(WORKFLOW).await;
            let (places, at_work) = (Arc::clone(&places), Arc::clone(&at_work));
            jobs.spawn(place.hold_while(async move {
                sleep(Duration::from_secs(60)).outside().await;
                let working = at_work.fetch_add(1, Ordering::SeqCst) + 1;
                sleep(Duration::from_millis(1)).await;
                at_work.fetch_sub(1, Ordering::SeqCst);
                (working, places.snapshot().running)
            }));
        }
        let started = Instant::now();
        while let Some(job) = jobs.join_next().await {
            let (working, running) = job?;
            assert_eq!((working, running), (1, 1));
        }
        assert!(started.elapsed() < Duration::from_secs(62));
        assert_eq!(free(&places), (1, vec![1]));
        Ok(())
    }

    #[tokio::test]
    async fn a_job_is_back_in_its_place_once_all_it_waits_for_came() -> TestResult {
        let places = places(1);
        let (first, is_first) = oneshot::channel::<()>();
        let (second, is_second) = oneshot::channel::<()>();
        let job = places.take(WORKFLOW).await.hold_while(async {
            let _ = tokio::join!(is_first.outside(), async {
                // One wait within another gives nothing up twice.
                async { is_second.outside().await }.outside().await
            });
            places.snapshot().running
        });
        let watched = async {
            tokio::task::yield_now().await;
            let _ = first.send(());
            tokio::task::yield_now().await;
            // The other wait goes on: somebody else has the place meanwhile.
            let other = places.take(WORKFLOW).await;
            let _ = second.send(());
            drop(other);
        };
        let (running, ()) =
            timeout(Duration::from_secs(5), async { tokio::join!(job, watched) }).await?;
        assert_eq!(running, 1);
        assert_eq!(places.snapshot().running, 0);
        Ok(())
    }

    /// Who holds a connection as it comes back must not wait for jobs that wait for connections.
    #[tokio::test(start_paused = true)]
    async fn a_job_that_finds_no_place_again_goes_on_without() {
        let places = places(1);
        let taken = Arc::new(Notify::new());
        let job = places.take(WORKFLOW).await.hold_while(async {
            taken.notified().outside().await;
            places.snapshot().running
        });
        let other = async {
            let other = places.take(WORKFLOW).await;
            taken.notify_one();
            sleep(Duration::from_secs(60)).await;
            drop(other);
        };
        let started = Instant::now();
        let (running, ()) = tokio::join!(job, other);
        assert_eq!(running, 1);
        assert_eq!(started.elapsed().as_secs(), 60);
        assert_eq!(places.snapshot().running, 0);
    }

    #[tokio::test]
    async fn a_wait_given_up_on_takes_the_place_again() -> TestResult {
        let places = places(1);
        let limit = Duration::from_millis(10);
        // The place is free as the time limit passes.
        let job = places.take(WORKFLOW).await.hold_while(async {
            let gave_up = timeout(limit, std::future::pending::<()>().outside()).await;
            (gave_up.is_err(), places.snapshot().running)
        });
        assert_eq!(job.await, (true, 1));

        // Another job has it then: this one goes on, and has it once the other ended.
        let place = places.take(WORKFLOW).await;
        let free_again = Arc::new(Notify::new());
        let job = place.hold_while(async {
            let gave_up = timeout(limit, std::future::pending::<()>().outside()).await;
            free_again.notify_one();
            while HELD.with(|place| place.permit.lock().permit.is_none()) {
                sleep(Duration::from_millis(1)).await;
            }
            gave_up.is_err()
        });
        let other = async {
            let other = places.take(WORKFLOW).await;
            free_again.notified().await;
            drop(other);
        };
        let both = async { tokio::join!(job, other) };
        let (gave_up, ()) = timeout(Duration::from_secs(5), both).await?;
        assert!(gave_up);
        assert_eq!(places.snapshot().running, 0);

        // Given up on as it waits for a place again, what it waited for having come.
        let place = places.take(WORKFLOW).await;
        let job = place.hold_while(async {
            let came = async { sleep(Duration::from_millis(1)).await }.outside();
            let gave_up = timeout(limit, came).await.is_err();
            free_again.notify_one();
            while HELD.with(|place| place.permit.lock().permit.is_none()) {
                sleep(Duration::from_millis(1)).await;
            }
            gave_up
        });
        let both = async {
            tokio::join!(job, async {
                let other = places.take(WORKFLOW).await;
                free_again.notified().await;
                drop(other);
            })
        };
        let (gave_up, ()) = timeout(Duration::from_secs(5), both).await?;
        assert!(gave_up);
        assert_eq!(places.snapshot().running, 0);
        Ok(())
    }

    #[tokio::test]
    async fn outside_a_job_there_is_nothing_to_give_up() {
        assert_eq!(async { 7 }.outside().await, 7);
        assert_eq!(
            format!("{:?}", places(26)),
            "JobPlaces { all: 26, shared_free: 22, kept_free: [(\"WorkerCritical\", 2), \
             (\"WorkerNotifications\", 2)], waiting: 0 }"
        );
        let place = places(1).take(WORKFLOW).await;
        assert_eq!(
            format!("{place:?}"),
            "JobPlace { queue: \"Workflow\", is_held: true, outside: 0, .. }"
        );
    }
}
