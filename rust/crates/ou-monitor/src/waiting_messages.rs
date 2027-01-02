//! The messages that wait to be judged again (#17754). A request or an email is sent to a monitor
//! once. One that cannot be judged for now - PostgreSQL was away for a moment, or somebody else
//! was changing the monitor - waits here until it was judged, or is given up. So do those of its
//! monitor that come after it: "down" is judged before the "up" that followed it. Each monitor's
//! wait in a list of their own ([`ou_jobs::ListItems`]), and one job at a time works through it,
//! on whichever server.
//!
//! SNMP traps wait in such lists from the start ([`crate::snmp_trap_queue`]).

use crate::ingest_jobs::{IngestError, IngestJob};
use crate::requests_at_once::{Room, ROOM_WITHIN};
use crate::tries::wait_for_next_try;
use async_trait::async_trait;
use ou_crypto::hmac_sha256_hex;
use ou_jobs::{list_job, list_of_job, FirstInList, JobError, ListItem, ListItems, PgJobQueue};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// The queue of the jobs that work through the monitors' lists.
const WAITING_MESSAGES_QUEUE: &str = "monitor-waiting-message";

/// The most of a monitor's messages that wait.
const MOST_WAITING: u32 = 10_000;

/// The most messages a job works through before it queues again behind the other monitors'.
const MAX_MESSAGES_PER_JOB: usize = 500;

/// How long a job goes on before it queues again. A server that stops gives its jobs longer.
const JOB_WORKS_FOR: Duration = Duration::from_secs(20);

/// How often a message is begun that is never finished: its server ended each time.
const MOST_UNFINISHED_TRIES: i32 = 3;

/// A message in its monitor's list.
#[derive(Serialize, Deserialize)]
struct WaitingMessage {
    /// The project it is for, where that is known. Its text begins with this one, which is read
    /// before there is memory for all of it ([`project_in_start`]).
    #[serde(default)]
    belongs_to: Option<Uuid>,
    /// The name of the job that judges it.
    job: String,
    /// What tells it from every other that its monitor gets.
    id: String,
    /// It, as it was queued for its job.
    data: Value,
    /// How often it could not be judged.
    failures: u64,
}

/// How many letters of a message's text tell its project.
const START: i32 = 64;

/// The project that the `start` of a message's text names.
fn project_in_start(start: &str) -> Option<Uuid> {
    let named = start.strip_prefix(r#"{"belongs_to":""#)?;
    named.split('"').next().and_then(|id| id.parse().ok())
}

/// What tells a message to `address`, the key or the address of a monitor, from every other: all
/// it says.
pub(crate) fn id_of_message(address: &str, data: &Value) -> String {
    hmac_sha256_hex(address.as_bytes(), data.to_string().as_bytes())
}

/// Where a message waits when it cannot be judged for now.
#[derive(Debug, Clone)]
pub struct MessagePlace {
    queue: PgJobQueue,
    /// The list of its monitor's messages.
    list: String,
    /// The job that judges it.
    job: &'static str,
    /// What tells it from every other of them.
    id: String,
}

impl MessagePlace {
    /// The place in `queue` of the message `id` that the job `job` judges and that was sent to
    /// `address`: the key or the address of a monitor.
    pub(crate) fn new(queue: &PgJobQueue, job: &'static str, address: &str, id: String) -> Self {
        let monitor = hmac_sha256_hex(address.as_bytes(), job.as_bytes());
        Self {
            queue: queue.clone(),
            list: format!("{job}/{monitor}"),
            job,
            id,
        }
    }

    /// Whether messages of the monitor that came earlier still wait.
    pub(crate) async fn is_behind_others(&self) -> Result<bool, JobError> {
        self.queue
            .has_items_in_list(WAITING_MESSAGES_QUEUE, &self.list)
            .await
    }

    /// Has the message, which is for `project` and could not be judged `failures` times, wait as
    /// the last of its monitor's.
    pub(crate) async fn keep(
        &self,
        data: &Value,
        project: Option<Uuid>,
        failures: u64,
    ) -> Result<(), JobError> {
        let message = WaitingMessage {
            belongs_to: project,
            job: self.job.to_string(),
            id: self.id.clone(),
            data: data.clone(),
            failures,
        };
        let item = ListItems {
            list: self.list.clone(),
            items: vec![json!(message)],
        };
        let dropped = self
            .queue
            .push_to_lists(WAITING_MESSAGES_QUEUE, &[item], MOST_WAITING)
            .await?;
        for (_, count) in dropped {
            tracing::error!(
                "{}: more than {MOST_WAITING} messages of a monitor wait to be judged, so the oldest {count} are dropped.",
                self.job
            );
        }
        Ok(())
    }
}

/// Judges the messages that wait.
#[derive(Debug, Clone)]
pub struct WaitingMessages {
    queue: PgJobQueue,
    jobs: Vec<Arc<dyn IngestJob>>,
}

impl WaitingMessages {
    /// `jobs` are those whose messages wait ([`IngestJob::waits_in`]).
    pub fn new(pool: PgPool, jobs: Vec<Arc<dyn IngestJob>>) -> Self {
        Self {
            queue: PgJobQueue::new(pool),
            jobs,
        }
    }

    /// Has `runtime` judge them.
    pub fn register(self, runtime: &WorkerRuntime) {
        let name = WAITING_MESSAGES_QUEUE;
        // The time any job has: a list is worked at for JOB_WORKS_FOR, then queued again.
        runtime
            .dictionary()
            .register_handler(name, None, Arc::new(self));
        runtime.also_work_raw_queue(name, QueueName::MonitorIngest, name);
    }

    /// Works through the messages of `list`, the oldest first. Its job is queued again when some
    /// are left: at once when it worked long enough, or when the first of them is to be tried
    /// again.
    async fn work(&self, list: &str) -> Result<(), JobError> {
        let until = Instant::now() + JOB_WORKS_FOR;
        let mut wait = Duration::ZERO;
        for _ in 0..MAX_MESSAGES_PER_JOB {
            let next = self
                .queue
                .look_at_first_in_list(WAITING_MESSAGES_QUEUE, list, START);
            let (length, start) = next.await?.unwrap_or_default();
            let mut room = Room::for_request();
            if let Some(needed) = room.needed_by(length, None).await {
                let found = room.become_of(needed, project_in_start(&start)).await;
                if found.is_err() {
                    wait = ROOM_WITHIN;
                    break;
                }
            }
            let first = self
                .queue
                .take_first_in_list(WAITING_MESSAGES_QUEUE, list)
                .await?;
            let not_for = match first {
                FirstInList::Nothing => return Ok(()),
                FirstInList::NotYet(not_for) => Some(not_for),
                FirstInList::Taken(item) => self.judge(item).await?,
            };
            if let Some(not_for) = not_for {
                wait = not_for;
                break;
            }
            if Instant::now() >= until {
                break;
            }
        }
        let next = list_job(WAITING_MESSAGES_QUEUE, list, wait);
        self.queue.enqueue(&next).await?;
        Ok(())
    }

    /// Judges the first message of a list: None when it is done with, else for how long it, and so
    /// its monitor's others, wait.
    async fn judge(&self, item: ListItem) -> Result<Option<Duration>, JobError> {
        let read: Result<WaitingMessage, serde_json::Error> = serde_json::from_value(item.payload);
        let of_job = read.as_ref().ok().and_then(|message| {
            let mut jobs = self.jobs.iter();
            jobs.find(|job| job.job_name() == message.job)
        });
        let (Ok(mut message), Some(job)) = (read, of_job) else {
            tracing::error!(
                "A message that waited to be judged is none this server reads. It is dropped."
            );
            return self.done(item.id).await;
        };
        if item.attempts > MOST_UNFINISHED_TRIES {
            let error = format!("It was begun {MOST_UNFINISHED_TRIES} times and never finished.");
            job.give_up(&message.data, &error).await?;
            return self.done(item.id).await;
        }
        let (error, may_pass) = match job.judge_again(&message.data, &message.id).await {
            Ok(_) => return self.done(item.id).await,
            Err(IngestError::Dropped(reason)) => {
                tracing::debug!(
                    job = message.job,
                    "{reason} The message that waited is dropped."
                );
                return self.done(item.id).await;
            }
            Err(IngestError::Retry(error)) => (error, false),
            Err(IngestError::Passing(error)) => (error, true),
            Err(IngestError::NotItsTurn(_)) => {
                // Others take the memory that it needs: it did not fail.
                self.try_again(item.id, &message, ROOM_WITHIN).await?;
                return Ok(Some(ROOM_WITHIN));
            }
        };
        message.failures += 1;
        let Some(wait) = wait_for_next_try(message.failures, may_pass) else {
            job.give_up(&message.data, &error).await?;
            return self.done(item.id).await;
        };
        tracing::warn!(
            job = message.job,
            failures = message.failures,
            "{error} The message is judged again in {wait:?}."
        );
        self.try_again(item.id, &message, wait).await?;
        Ok(Some(wait))
    }

    async fn try_again(
        &self,
        item_id: i64,
        message: &WaitingMessage,
        wait: Duration,
    ) -> Result<(), JobError> {
        self.queue
            .try_again_in_list(item_id, &json!(message), 0, wait)
            .await
    }

    async fn done(&self, item_id: i64) -> Result<Option<Duration>, JobError> {
        self.queue.remove_from_list(item_id).await?;
        Ok(None)
    }
}

#[async_trait]
impl WorkerJobHandler for WaitingMessages {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let Some(list) = list_of_job(&ctx.payload) else {
            return Ok(());
        };
        let worked = self.work(list).await;
        worked.map_err(|error| HandlerError::caused_by(&error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_messages_text_begins_with_its_project() {
        let project = Uuid::new_v4();
        let start_of = |belongs_to| -> String {
            let message = WaitingMessage {
                belongs_to,
                job: "incoming-email-ingest".to_string(),
                id: "1".to_string(),
                data: json!({ "attachments": [], "secretKey": "key" }),
                failures: 0,
            };
            let text = json!(message).to_string();
            text.chars().take(START as usize).collect()
        };
        for known in [Some(project), None] {
            assert_eq!(project_in_start(&start_of(known)), known);
        }
        // One that an earlier release kept.
        assert_eq!(project_in_start(r#"{"data":{"attachments":[]"#), None);
    }
}
