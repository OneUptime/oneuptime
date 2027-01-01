//! How many large requests are judged at the same time. A request to an Incoming Request monitor
//! may be 50 MB, and is held several times while it is judged: as it came, as the monitor and its
//! log keep it, and on its way to the databases. So a large one waits until those that are judged
//! leave it enough memory, and stays in the database meanwhile. A small one waits for no other, and
//! however much one project asks for, a quarter of the memory is left to the others.

use ou_runtime::job_places::WaitsOutside;
use ou_runtime::turns::out_of_the_way;
use ou_security::http_guards::{count_json_values, RequestBodyLimit};
use ou_telemetry::decode_budget::{DecodeByteLease, TelemetryDecodeByteBudget};
use std::future::ready;
use std::pin::pin;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::Semaphore;
use uuid::Uuid;

/// The memory for all requests that are judged at the same time. One that needs more is judged
/// alone.
const REQUESTS_BYTES: usize = 256 * 1024 * 1024;
/// A request that needs no more than this waits for no other.
const SMALL_BYTES: usize = 4 * 1024 * 1024;
/// The longest request that is read before there is room for it, to see how much it needs.
const LOOKED_AT_BYTES: i32 = 1024 * 1024;
/// How many times a request is held while it is judged, at most.
const COPIES: usize = 4;
/// How long a request waits for the memory that others take, and after how long it comes again.
pub(crate) const ROOM_WITHIN: Duration = Duration::from_secs(10);
/// How many wait for the same memory at a time. Each keeps its place in the queue, which has a
/// hundred of them for the checks of all monitors.
const WAIT_AT_ONCE: usize = 10;

static REQUESTS: Budget = Budget::of(REQUESTS_BYTES);

/// The memory that the checks of this server share, and the places of those that wait for it.
#[derive(Debug)]
struct Budget {
    bytes: usize,
    memory: OnceLock<TelemetryDecodeByteBudget>,
    waiting: Semaphore,
}

impl Budget {
    const fn of(bytes: usize) -> Self {
        Self {
            bytes,
            memory: OnceLock::new(),
            waiting: Semaphore::const_new(WAIT_AT_ONCE),
        }
    }

    fn memory(&self) -> &TelemetryDecodeByteBudget {
        let of_all = || TelemetryDecodeByteBudget::new(self.bytes);
        self.memory.get_or_init(of_all)
    }
}

/// Others take the memory that a large request needs. It is judged a moment later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Other large requests take the memory that this one needs.")]
pub struct NoRoom;

/// The memory that one request may take, until this is dropped.
#[derive(Debug)]
pub(crate) struct Room {
    budget: &'static Budget,
    lease: Option<DecodeByteLease>,
}

impl Room {
    const fn of(budget: &'static Budget) -> Self {
        Self {
            budget,
            lease: None,
        }
    }

    pub(crate) const fn for_request() -> Self {
        Self::of(&REQUESTS)
    }

    /// The longest request that may be read with this, in bytes.
    pub(crate) fn longest(&self) -> i32 {
        if self.lease.is_some() {
            i32::MAX
        } else {
            LOOKED_AT_BYTES
        }
    }

    /// How much a request of `length` bytes needs, when that is more than this. `text` is the
    /// request, where it was read already.
    pub(crate) async fn needed_by(&self, length: usize, text: Option<&str>) -> Option<usize> {
        let memory = match text {
            Some(text) => {
                let limit = RequestBodyLimit::report();
                let counted = out_of_the_way(length, || count_json_values(text.as_bytes(), limit));
                let counted = counted.await;
                counted.map_or(usize::MAX, |values| values.memory(length))
            }
            // As long as it has few values, which only its text tells.
            None => length.saturating_mul(3),
        };
        let needed = memory.saturating_mul(COPIES);
        let room = self.lease.as_ref();
        let room = room.map_or(SMALL_BYTES, DecodeByteLease::bytes);
        (needed > room).then_some(needed)
    }

    /// Waits until this is `bytes` for a monitor of `project`, if not many others do. What was read
    /// with it before is dropped by then: who waits takes nothing that others wait for.
    pub(crate) async fn become_of(
        &mut self,
        bytes: usize,
        project: Option<Uuid>,
    ) -> Result<(), NoRoom> {
        self.lease = None;
        let Budget { waiting, .. } = self.budget;
        // What is for a project that nobody knows counts as if it all were for one.
        let project = project.unwrap_or_default().to_string();
        let memory = self.budget.memory();
        let mut lease = pin!(memory.acquire_of(Some(&project), bytes, Some(ROOM_WITHIN)));
        let free = tokio::select! {
            biased;
            lease = &mut lease => Some(lease),
            () = ready(()) => None,
        };
        let lease = match free {
            Some(lease) => lease,
            None => {
                let place = waiting.try_acquire().map_err(|_| NoRoom)?;
                let waited = async {
                    let lease = lease.await;
                    // The job may wait for its own place now, and needs this one no more.
                    drop(place);
                    lease
                };
                waited.outside().await
            }
        };
        self.lease = Some(lease.map_err(|_| NoRoom)?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_runtime::job_places::JobPlaces;
    use std::error::Error;
    use std::sync::Arc;
    use tokio::time::{sleep, Instant};

    type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

    const LARGE: usize = SMALL_BYTES + 1;

    /// Memory that no other test takes.
    fn budget() -> &'static Budget {
        Box::leak(Box::new(Budget::of(REQUESTS_BYTES)))
    }

    /// The checks of other monitors need the queue's places too.
    #[tokio::test(start_paused = true)]
    async fn only_a_few_wait_in_the_places_of_the_queue() -> TestResult {
        let requests = budget();
        let large = |budget| async move { Room::of(budget).become_of(LARGE, None).await };
        let all_memory = requests.memory().acquire(usize::MAX, None).await?;
        let began = Instant::now();
        let waiting: Vec<_> = (0..WAIT_AT_ONCE)
            .map(|_| tokio::spawn(large(requests)))
            .collect();
        tokio::task::yield_now().await;
        assert_eq!(large(requests).await, Err(NoRoom));
        assert_eq!(began.elapsed(), Duration::ZERO);

        drop(all_memory);
        for request in waiting {
            request.await??;
        }
        large(requests).await?;
        Ok(())
    }

    /// Who comes back from its wait may find all places for jobs taken, on a server that is busy.
    #[tokio::test(start_paused = true)]
    async fn who_has_its_memory_keeps_no_place_of_those_that_wait_for_it() -> TestResult {
        let budget = budget();
        let places = Arc::new(JobPlaces::new(WAIT_AT_ONCE, &[]));
        let all_memory = budget.memory().acquire(usize::MAX, None).await?;
        let mut checks = Vec::new();
        for _ in 0..WAIT_AT_ONCE {
            let place = places.take("MonitorIngest").await;
            let check = async { Room::of(budget).become_of(LARGE, None).await };
            checks.push(tokio::spawn(place.hold_while(check)));
        }
        let mut other_jobs = Vec::new();
        for _ in 0..WAIT_AT_ONCE {
            other_jobs.push(places.take("MonitorIngest").await);
        }
        drop(all_memory);
        sleep(Duration::from_millis(1)).await;
        // It needs the memory that they have, and waits for it.
        Room::of(budget).become_of(usize::MAX, None).await?;
        for check in checks {
            check.await??;
        }
        Ok(())
    }

    /// However many large requests one project has, or how many come that nobody knows the project
    /// of.
    #[tokio::test(start_paused = true)]
    async fn one_project_leaves_memory_to_the_others() -> TestResult {
        for busy in [Some(Uuid::new_v4()), None] {
            let budget = budget();
            let quarter = budget.bytes / 4;
            let mut judged = Vec::new();
            for _ in 0..3 {
                let mut room = Room::of(budget);
                room.become_of(quarter, busy).await?;
                judged.push(room);
            }
            let waiting: Vec<_> = (0..WAIT_AT_ONCE)
                .map(|_| async move { Room::of(budget).become_of(quarter, busy).await })
                .map(tokio::spawn)
                .collect();
            tokio::task::yield_now().await;
            assert_eq!(
                Room::of(budget).become_of(quarter, busy).await,
                Err(NoRoom),
                "{busy:?}"
            );
            let began = Instant::now();
            let other = Some(Uuid::new_v4());
            Room::of(budget).become_of(quarter, other).await?;
            assert_eq!(began.elapsed(), Duration::ZERO, "{busy:?}");
            drop(judged);
            for request in waiting {
                request.await??;
            }
        }
        Ok(())
    }
}
