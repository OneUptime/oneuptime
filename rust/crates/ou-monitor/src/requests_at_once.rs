//! How many large requests are judged at the same time, and how many monitors with large steps. A
//! request to an Incoming Request monitor may be 50 MB, and is held several times while it is
//! judged: as it came, as the monitor and its log keep it, and on its way to the databases. The
//! steps of a monitor may take as much once they are read. So what is large waits until those that
//! are judged leave it enough memory, and stays in the database meanwhile. What is small waits for
//! no other, and however much one project asks for, a quarter of the memory is left to the others.

use crate::evaluator::EvaluationError;
use ou_db_pg::StoredJsonText;
use ou_runtime::job_places::WaitsOutside;
use ou_runtime::turns::out_of_the_way;
use ou_security::http_guards::{count_json_values, RequestBodyLimit};
use ou_telemetry::decode_budget::{DecodeByteLease, TelemetryDecodeByteBudget};
use serde_json::with_ordinary_keys;
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::future::ready;
use std::pin::pin;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::Semaphore;
use uuid::Uuid;

/// The memory for all requests that are judged at the same time. One that needs more is judged
/// alone.
const REQUESTS_BYTES: usize = 256 * 1024 * 1024;
/// The same for the steps of the monitors that are judged, and for those that telemetry is read by,
/// which can take minutes.
const STEPS_BYTES: usize = 128 * 1024 * 1024;
/// What needs no more than this waits for no other.
const SMALL_BYTES: usize = 4 * 1024 * 1024;
/// The longest text that is read before there is room for it, to see how much it needs.
const LOOKED_AT_BYTES: i32 = 1024 * 1024;
/// How many times a request or a monitor's steps are held while they are judged, at most.
const COPIES: usize = 4;
/// How long one waits for the memory that others take, and after how long it comes again.
pub(crate) const ROOM_WITHIN: Duration = Duration::from_secs(10);
/// How many wait for the same memory at a time. Each keeps its place in the queue, which has a
/// hundred of them for the checks of all monitors.
const WAIT_AT_ONCE: usize = 10;

// Each has its own, as who holds one may wait for the next: the steps of a monitor are read once
// more while a request, or the telemetry that they ask for, is judged by them.
static REQUESTS: Budget = Budget::of(REQUESTS_BYTES);
static STEPS: Budget = Budget::of(STEPS_BYTES);
static QUERIES: Budget = Budget::of(STEPS_BYTES);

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

/// Others take the memory that a large request, or a monitor with large steps, needs. It is judged
/// a moment later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Other large checks take the memory that this one needs.")]
pub struct NoRoom;

/// The memory that one request, or the steps of one monitor, may take until this is dropped.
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

    /// For the steps that a monitor is judged by.
    pub(crate) const fn for_steps() -> Self {
        Self::of(&STEPS)
    }

    /// For the steps that say which telemetry to read.
    pub(crate) const fn for_queries() -> Self {
        Self::of(&QUERIES)
    }

    /// The longest text that may be read with this, in bytes.
    pub(crate) fn longest(&self) -> i32 {
        if self.lease.is_some() {
            i32::MAX
        } else {
            LOOKED_AT_BYTES
        }
    }

    /// How much JSON of `length` bytes needs, when that is more than this. `text` is the JSON,
    /// where it was read already.
    pub(crate) async fn needed_by(&self, length: usize, text: Option<&str>) -> Option<usize> {
        let memory = match text {
            Some(text) => {
                let limit = RequestBodyLimit::report();
                // As it is read: with the key that serde_json keeps for itself as any other.
                let count = || count_json_values(&with_ordinary_keys(text.as_bytes()), limit);
                let counted = out_of_the_way(length, count).await;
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

/// What a statement selects of a `"Monitor"`, for [`read_with_steps`]: its steps, when they are no
/// longer than `$2` bytes, and how long they are. [`LENGTH_OF_STEPS`] is one of its joins.
pub(crate) const STEPS_UP_TO: &str =
    r#""stepsLength", CASE WHEN "stepsLength" <= $2 THEN "monitorSteps" END AS "monitorSteps""#;
pub(crate) const LENGTH_OF_STEPS: &str = r#"CROSS JOIN LATERAL (SELECT octet_length("monitorSteps"::text) AS "stepsLength" OFFSET 0) AS "asText""#;

/// The row of a monitor with its steps, and the `room` that they have until it is dropped. `sql`
/// reads it by its id, `$1`, with [`STEPS_UP_TO`] a length, and with its `"projectId"`.
pub(crate) async fn read_with_steps(
    pool: &PgPool,
    mut room: Room,
    sql: &str,
    monitor_id: Uuid,
) -> Result<Option<(PgRow, Room)>, EvaluationError> {
    loop {
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(monitor_id)
            .bind(room.longest())
            .fetch_optional(pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let length: Option<i32> = row.try_get("stepsLength")?;
        let length = usize::try_from(length.unwrap_or(0)).unwrap_or(0);
        let steps: Option<StoredJsonText> = row.try_get("monitorSteps")?;
        let needed = room.needed_by(length, steps.map(|steps| steps.0)).await;
        let Some(needed) = needed else {
            return Ok(Some((row, room)));
        };
        let project: Option<Uuid> = row.try_get("projectId")?;
        drop(row);
        room.become_of(needed, project).await?;
    }
}

/// Takes all memory, or all that one `project` may have, and the places of those that wait, until
/// this is dropped: nothing large, or nothing large of that project, finds room meanwhile.
#[cfg(any(test, feature = "testkit"))]
pub async fn leave_no_room(project: Option<Uuid>) -> Result<impl Send, NoRoom> {
    let project = project.map(|id| id.to_string());
    let project = project.as_deref();
    let mut taken = Vec::new();
    for budget in [&REQUESTS, &STEPS, &QUERIES] {
        let bytes = project.map_or(usize::MAX, |_| budget.bytes / 4 * 3);
        let memory = budget.memory().acquire_of(project, bytes, None).await;
        let places = budget.waiting.acquire_many(WAIT_AT_ONCE as u32).await;
        taken.push((memory.map_err(|_| NoRoom)?, places.map_err(|_| NoRoom)?));
    }
    Ok(taken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_runtime::job_places::JobPlaces;
    use ou_wire::SERDE_JSON_KEY;
    use serde_json::json;
    use std::error::Error;
    use std::sync::Arc;
    use tokio::time::{sleep, Instant};

    type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

    const LARGE: usize = SMALL_BYTES + 1;

    /// Memory that no other test takes.
    fn budget() -> &'static Budget {
        Box::leak(Box::new(Budget::of(REQUESTS_BYTES)))
    }

    /// People may give any name to what they send and save.
    #[tokio::test]
    async fn a_key_that_serde_json_keeps_for_itself_needs_no_more_than_any_other() -> TestResult {
        for key in [SERDE_JSON_KEY, "key"] {
            let text = json!({ key: "[1]", "under_it": { key: 5 } }).to_string();
            let room = Room::of(budget());
            let needed = room.needed_by(text.len(), Some(&text)).await;
            assert_eq!(needed, None, "{key}");
        }
        Ok(())
    }

    /// The checks of other monitors need the queue's places too.
    #[tokio::test(start_paused = true)]
    async fn only_a_few_wait_in_the_places_of_the_queue() -> TestResult {
        let (requests, steps) = (budget(), budget());
        let large = |budget| async move { Room::of(budget).become_of(LARGE, None).await };
        let all_memory = requests.memory().acquire(usize::MAX, None).await?;
        let began = Instant::now();
        let waiting: Vec<_> = (0..WAIT_AT_ONCE)
            .map(|_| tokio::spawn(large(requests)))
            .collect();
        tokio::task::yield_now().await;
        assert_eq!(large(requests).await, Err(NoRoom));
        // They wait for the memory of their kind. Another kind has places of its own.
        large(steps).await?;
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
