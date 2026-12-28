//! What a server does about the work a Node.js release of OneUptime left behind when it stopped.
//!
//! Node.js releases kept queued work in Valkey, in the queues of BullMQ. This server queues its own
//! in PostgreSQL. For [`LOOKED_AT_FOR`] after its start on a database that a Node.js release used
//! ([`finish_node_work`]) it looks once a minute, as such a release may still run beside it:
//!
//! - It takes over the jobs that wait in [`TAKEN_OVER`], where it is connected to that Valkey, and
//!   says what the other queues hold.
//! - It takes over the schedules there, with the runs that nobody made for a time that has passed
//!   ([`schedules`]).
//! - It queues what incidents, alerts, episodes and maintenance events of the last day lack, which
//!   PostgreSQL tells by itself. Workflow runs that nobody is left to run are ended with their
//!   reason by `Workflow:TimeoutJobs`.
//!
//! Where it does not find the queues, it says so and what to do, here and in OneUptime Health.
//! While servers of that release still run, the scheduled jobs and the workflow runs that sleep are
//! theirs ([`NodeWorkers`]).

#[cfg(test)]
mod handover_tests;
mod jobs;
pub(crate) mod kept_creates;
mod node_workers;
mod schedules;
mod taking;
mod unfinished;

use crate::cron::HandlerError;
use crate::executors::data_migration_markers::record_marker;
use crate::executors::support::{failed, ExecutorDeps};
use crate::queue_backends::WorkerQueueBackend;
use crate::queues::QueueName;
use chrono::{DateTime, Utc};
use fred::clients::Client;
use fred::interfaces::LuaInterface;
use jobs::{carry, Carried};
pub use node_workers::NodeWorkers;
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::node_takeover::{queues_unread_since, taken_over_at, NODE_QUEUES_READ};
use ou_jobs::EnqueueJob;
pub use schedules::{Schedules, WorkflowSchedules};
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use taking::{NodeQueue, Place, BULLMQ_PREFIX};
use tracing::{debug, error, info, warn};
use uuid::Uuid;

/// The queues whose jobs are taken over: records' follow-ups first, as they page people,
/// plus `AuditLogWrite` (including failed entries kept until retried, `#21809`).
const TAKEN_OVER: [QueueName; 4] = [
    QueueName::RecordCreatedFollowUp,
    QueueName::Workflow,
    QueueName::Telemetry,
    QueueName::AuditLogWrite,
];

/// The other queues of a Node.js release (`#14396`): what they hold is made up for by the next run
/// of a schedule or the next report of a probe, or is lost.
const LEFT_BEHIND: [&str; 9] = [
    "Worker",
    "WorkerCritical",
    "WorkerNotifications",
    "Runbook",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "SessionReplay",
    "MarketingEvent",
    "AIInvestigation",
];

/// How often, and how often in all, a server looks for work left behind: longer than a rolling
/// update keeps the servers before it, and than BullMQ waits before it runs a failed job again.
const LOOKED_AT_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
const LOOKED_AT_TIMES: usize = 30;

/// Does what a Node.js release that used this database left undone, until `stopped`. Its schedules
/// go to `schedules`; none does where that is `None`.
pub async fn finish_node_work(
    deps: ExecutorDeps,
    queue: Arc<dyn WorkerQueueBackend>,
    schedules: Option<Schedules>,
    stopped: impl Future<Output = ()>,
) {
    let look = async {
        match taken_over_at(&deps.pool).await {
            Ok(Some(_)) => {
                Cutover::new(deps, queue, schedules)
                    .look_for_a_while()
                    .await;
            }
            // This server made the database.
            Ok(None) => {}
            Err(error) => error!(
                %error,
                "whether a Node.js release of OneUptime used this database could not be read"
            ),
        }
    };
    tokio::select! {
        () = look => {}
        () = stopped => {}
    }
}

/// What a server does about the work a Node.js release left behind.
struct Cutover {
    deps: ExecutorDeps,
    queue: Arc<dyn WorkerQueueBackend>,
    schedules: Option<Schedules>,
    /// What the release's keys in Valkey begin with.
    prefix: String,
    /// The records whose creates it has seen to.
    seen: HashSet<Uuid>,
    /// Whether the log has what it does not take over.
    has_told: bool,
}

impl Cutover {
    fn new(
        deps: ExecutorDeps,
        queue: Arc<dyn WorkerQueueBackend>,
        schedules: Option<Schedules>,
    ) -> Self {
        Self {
            deps,
            queue,
            schedules,
            prefix: BULLMQ_PREFIX.to_string(),
            seen: HashSet::new(),
            has_told: false,
        }
    }

    /// The Valkey that the release's queues may be in.
    fn valkey(&self) -> Option<&ValkeyCacheBackend> {
        self.deps.valkey.as_deref()
    }

    async fn look_for_a_while(mut self) {
        for look in 0..LOOKED_AT_TIMES {
            if look > 0 {
                tokio::time::sleep(LOOKED_AT_EVERY).await;
            }
            let Err(error) = self.look().await else {
                continue;
            };
            if self.has_told && self.valkey().is_some_and(|valkey| valkey.is_away()) {
                // It was read whole, and may be turned off since.
                debug!(%error, "the queues of a Node.js release cannot be looked at again");
            } else {
                error!(%error, "work that a Node.js release left behind could not be taken over yet");
            }
        }
    }

    async fn look(&mut self) -> Result<(), HandlerError> {
        // Neither keeps the other back.
        let jobs = self.look_for_jobs().await;
        let schedules = self.take_over_schedules().await;
        jobs.and(schedules)
    }

    async fn look_for_jobs(&mut self) -> Result<(), HandlerError> {
        let client = self.valkey().map(|valkey| valkey.client().clone());
        let mut node_queues = Vec::new();
        for name in TAKEN_OVER {
            if let Some(client) = &client {
                let queue = NodeQueue {
                    client,
                    prefix: &self.prefix,
                    name: name.as_str(),
                };
                if queue.is_known().await.map_err(failed)? {
                    node_queues.push((name, queue));
                }
            }
        }
        for (name, node_queue) in &node_queues {
            let taken = self.take_over(*name, *node_queue).await?;
            if taken > 0 {
                info!(
                    queue = name.as_str(),
                    taken, "took over jobs that a Node.js release left"
                );
            }
        }
        let follow_ups = node_queues.iter().find_map(|(name, queue)| {
            (*name == QueueName::RecordCreatedFollowUp).then_some(*queue)
        });
        let finished =
            unfinished::finish_creates(&self.deps, self.queue.as_ref(), follow_ups, &mut self.seen);
        let finished = finished.await?;
        if finished > 0 {
            info!(
                finished,
                "incidents, alerts, episodes and maintenance events whose creates a Node.js release came to no end with are gone on with"
            );
        }
        if !self.has_told {
            let are_found = !node_queues.is_empty();
            if let Some(message) = self.what_is_left(client.as_ref(), are_found).await? {
                warn!("{message}");
            }
            self.has_told = true;
        }
        Ok(())
    }

    /// Takes over the jobs of `node_queue`: how many.
    async fn take_over(
        &self,
        name: QueueName,
        node_queue: NodeQueue<'_>,
    ) -> Result<usize, HandlerError> {
        let mut taken = 0;
        for place in places_of(name) {
            let mut passed = 0;
            loop {
                let (ids, left, is_more) = node_queue
                    .take(*place, passed, Utc::now())
                    .await
                    .map_err(failed)?;
                taken += self.carry_over(name, node_queue, ids).await?;
                passed += left;
                if !is_more {
                    break;
                }
            }
        }
        Ok(taken)
    }

    /// Puts the jobs `ids`, which this server took, into PostgreSQL's queue: how many.
    async fn carry_over(
        &self,
        name: QueueName,
        node_queue: NodeQueue<'_>,
        ids: Vec<String>,
    ) -> Result<usize, HandlerError> {
        let mut carried: Vec<(String, EnqueueJob)> = Vec::new();
        for id in ids {
            let what_becomes = match node_queue.read(&id).await.map_err(failed)? {
                Some(Ok(job)) => carry(&self.deps, name, job).await?,
                Some(Err(_)) => Carried::Left("its data is not JSON"),
                None => Carried::Over,
            };
            match what_becomes {
                Carried::On(job) => carried.push((id, job)),
                Carried::Over => node_queue.forget(&id).await.map_err(failed)?,
                Carried::Left(reason) => {
                    warn!(
                        queue = name.as_str(),
                        job = %id,
                        reason,
                        "a job that a Node.js release left is not run, and stays in Valkey"
                    );
                    node_queue.give_up(&id).await.map_err(failed)?;
                }
            }
        }
        let jobs: Vec<EnqueueJob> = carried.iter().map(|(_, job)| job.clone()).collect();
        // One that PostgreSQL refuses keeps no other back.
        let are_queued = self.queue.enqueue_all(&jobs).await.is_ok();
        let mut taken = 0;
        for (id, job) in carried {
            if !are_queued {
                if let Err(error) = self.queue.enqueue(&job).await {
                    error!(
                        queue = name.as_str(),
                        job = %id,
                        %error,
                        "a job that a Node.js release left could not be queued yet"
                    );
                    continue;
                }
            }
            node_queue.forget(&id).await.map_err(failed)?;
            taken += 1;
        }
        Ok(taken)
    }

    /// What the log says once: what the queues hold that are not taken over, or, where none of the
    /// release's queues was found, what to do. It notes that they were found.
    async fn what_is_left(
        &self,
        client: Option<&Client>,
        are_found: bool,
    ) -> Result<Option<String>, HandlerError> {
        let unread_since = queues_unread_since(&self.deps.pool).await.map_err(failed)?;
        let Some(client) = client.filter(|_| are_found) else {
            return Ok(
                unread_since.map(|since| not_read_message(since, self.deps.valkey.is_some()))
            );
        };
        if unread_since.is_some() {
            record_marker(&self.deps.pool, NODE_QUEUES_READ, Utc::now())
                .await
                .map_err(failed)?;
        }
        let report = inspect_bullmq_queues_with_prefix(client, &self.prefix, &LEFT_BEHIND).await;
        Ok(report.warning_message())
    }
}

/// Where BullMQ keeps the jobs of a queue that are taken over. A workflow run that a worker began
/// is not run again, and one that sleeps is woken up from PostgreSQL. `AuditLogWrite` also keeps
/// failed entries in BullMQ's `failed` set until retried (`#21809`).
fn places_of(name: QueueName) -> &'static [Place] {
    const ALL: [Place; 6] = [
        Place::Taken,
        Place::Waiting,
        Place::Paused,
        Place::Prioritized,
        Place::Due,
        Place::Abandoned,
    ];
    const WITH_FAILED: [Place; 7] = [
        Place::Taken,
        Place::Waiting,
        Place::Paused,
        Place::Prioritized,
        Place::Due,
        Place::Abandoned,
        Place::Failed,
    ];
    match name {
        QueueName::Workflow => &ALL[..4],
        QueueName::AuditLogWrite => &WITH_FAILED,
        _ => &ALL,
    }
}

/// What a server says that does not find the queues of the Node.js release it took over from
/// `since`.
fn not_read_message(since: DateTime<Utc>, is_connected: bool) -> String {
    let why = if is_connected {
        "they are not in the Valkey it is connected to"
    } else {
        "VALKEY_HOST is empty"
    };
    format!(
        "OneUptime was updated at {} from a release that kept its queued jobs in Valkey, and this \
         server has not read them: {why}. Workflow runs, telemetry and messages that were still \
         queued then are missing; the incidents, alerts, episodes and maintenance events of the \
         day before the update are gone on with. If the update said that no queued jobs were left \
         to do, nothing is missing. Otherwise, if that Valkey still runs, set VALKEY_HOST to it \
         and start OneUptime again: it goes on with the workflow runs and telemetry it finds \
         there. With Docker Compose, add ha to COMPOSE_PROFILES and set VALKEY_HOST=valkey.",
        since.format("%Y-%m-%d %H:%M UTC")
    )
}

/// Single-key O(1) list length script (Valkey Cluster safe, ignores non-list keys).
const LIST_LEN_SCRIPT: &str = r#"
if redis.call('TYPE', KEYS[1]).ok == 'list' then
  return redis.call('LLEN', KEYS[1])
end
return 0
"#;

/// Single-key O(1) sorted-set cardinality script (Valkey Cluster safe, ignores non-zset keys).
const ZSET_CARD_SCRIPT: &str = r#"
if redis.call('TYPE', KEYS[1]).ok == 'zset' then
  return redis.call('ZCARD', KEYS[1])
end
return 0
"#;

/// BullMQ counts observed for a single legacy queue in Valkey.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BullMqQueueBacklog {
    /// Legacy queue name (e.g. `"Worker"`).
    queue_name: String,
    /// `LLEN bull:{queue}:wait` + `LLEN bull:{queue}:paused`.
    waiting: u64,
    /// `LLEN bull:{queue}:active`.
    active: u64,
    /// `ZCARD bull:{queue}:delayed` + `ZCARD bull:{queue}:prioritized`.
    delayed: u64,
}

impl BullMqQueueBacklog {
    /// Total queued or active legacy jobs on this queue.
    fn total(&self) -> u64 {
        self.waiting
            .saturating_add(self.active)
            .saturating_add(self.delayed)
    }
}

/// Aggregated result of inspecting legacy BullMQ keys in Valkey.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BullMqCutoverReport {
    /// Queues with at least one waiting, active, or delayed legacy BullMQ job.
    queues: Vec<BullMqQueueBacklog>,
    /// Total waiting + delayed jobs across all inspected queues.
    total_pending: u64,
    /// Total active jobs currently being processed by legacy Node workers.
    total_active: u64,
}

impl BullMqCutoverReport {
    /// Returns `true` when any legacy BullMQ queue still has pending or active work.
    fn has_legacy_work(&self) -> bool {
        self.total_pending > 0 || self.total_active > 0
    }

    /// What the log says of them.
    fn warning_message(&self) -> Option<String> {
        if !self.has_legacy_work() {
            return None;
        }
        let breakdown: Vec<String> = self
            .queues
            .iter()
            .map(|q| {
                format!(
                    "{}(wait={}, active={}, delayed={})",
                    q.queue_name, q.waiting, q.active, q.delayed
                )
            })
            .collect();
        Some(format!(
            "Valkey still holds jobs of a Node.js release of OneUptime that this server does not \
             take over (pending={}, active={}: {}). The next run of a schedule or the next result \
             of a probe makes up for most of them. If servers of that release still run, stop \
             them, so that no scheduled job runs twice.",
            self.total_pending,
            self.total_active,
            breakdown.join(", ")
        ))
    }
}

/// Inspects `queue_names` under `prefix` (normally `"bull"`) using O(1) `LLEN`/`ZCARD` calls.
/// Errors are ignored per key so startup is never blocked by Valkey hiccups or key type mismatches.
async fn inspect_bullmq_queues_with_prefix(
    client: &Client,
    prefix: &str,
    queue_names: &[&str],
) -> BullMqCutoverReport {
    let mut report = BullMqCutoverReport::default();

    for &queue in queue_names {
        let wait_key = format!("{prefix}:{queue}:wait");
        let paused_key = format!("{prefix}:{queue}:paused");
        let active_key = format!("{prefix}:{queue}:active");
        let delayed_key = format!("{prefix}:{queue}:delayed");
        let repeat_key = format!("{prefix}:{queue}:repeat");
        let prioritized_key = format!("{prefix}:{queue}:prioritized");

        let (wait_len, paused_len, active_len, delayed_len, repeat_len, prioritized_len) = tokio::join!(
            list_len(client, &wait_key),
            list_len(client, &paused_key),
            list_len(client, &active_key),
            zset_card(client, &delayed_key),
            // Subtract parked BullMQ repeatable/cron scheduler placeholders ONLY from
            // `delayed` (matching Node `Queue.ts:2044-2094`, `#14396`) so idle cron
            // registrations never produce permanent false-positive cutover warnings.
            zset_card(client, &repeat_key),
            zset_card(client, &prioritized_key),
        );
        let effective_delayed = delayed_len.saturating_sub(repeat_len);

        let entry = BullMqQueueBacklog {
            queue_name: queue.to_string(),
            waiting: wait_len.saturating_add(paused_len),
            active: active_len,
            delayed: effective_delayed.saturating_add(prioritized_len),
        };
        if entry.total() > 0 {
            report.total_pending = report
                .total_pending
                .saturating_add(entry.waiting)
                .saturating_add(entry.delayed);
            report.total_active = report.total_active.saturating_add(entry.active);
            report.queues.push(entry);
        }
    }

    report
}

async fn list_len(client: &Client, key: &str) -> u64 {
    match client
        .eval::<i64, _, _, _>(LIST_LEN_SCRIPT, vec![key], Vec::<String>::new())
        .await
    {
        Ok(v) => u64::try_from(v).unwrap_or(0),
        Err(err) => {
            debug!(key, error = %err, "BullMQ cutover LLEN check failed");
            0
        }
    }
}

async fn zset_card(client: &Client, key: &str) -> u64 {
    match client
        .eval::<i64, _, _, _>(ZSET_CARD_SCRIPT, vec![key], Vec::<String>::new())
        .await
    {
        Ok(v) => u64::try_from(v).unwrap_or(0),
        Err(err) => {
            debug!(key, error = %err, "BullMQ cutover ZCARD check failed");
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fred::interfaces::KeysInterface;
    use ou_cache::ValkeyCacheBackend;

    #[test]
    fn audit_log_write_is_taken_over_with_failed_entries() {
        assert!(TAKEN_OVER.contains(&QueueName::AuditLogWrite));
        assert!(!LEFT_BEHIND.contains(&"AuditLogWrite"));
        assert!(places_of(QueueName::AuditLogWrite).contains(&Place::Failed));
        assert!(!places_of(QueueName::Workflow).contains(&Place::Failed));
        assert!(!places_of(QueueName::Telemetry).contains(&Place::Failed));
    }

    #[test]
    fn report_formats_clear_cutover_warning_only_when_work_exists() {
        let empty = BullMqCutoverReport::default();
        assert!(!empty.has_legacy_work());
        assert!(empty.warning_message().is_none());

        let populated = BullMqCutoverReport {
            queues: vec![BullMqQueueBacklog {
                queue_name: "Worker".to_string(),
                waiting: 3,
                active: 1,
                delayed: 2,
            }],
            total_pending: 5,
            total_active: 1,
        };
        assert!(populated.has_legacy_work());
        let msg = populated.warning_message().unwrap_or_default();
        assert!(msg.contains("pending=5, active=1"));
        assert!(msg.contains("Worker(wait=3, active=1, delayed=2)"));
        assert!(msg.contains("stop them"));
    }

    #[tokio::test]
    async fn inspect_bullmq_queues_detects_wait_active_and_delayed_keys_in_live_valkey(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
            return Ok(());
        };
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        let client = valkey.client();
        let prefix = format!("test-bullmq-cutover-{}", Uuid::new_v4().simple());

        let wait_key = format!("{prefix}:Worker:wait");
        let active_key = format!("{prefix}:Worker:active");
        let delayed_key = format!("{prefix}:WorkerCritical:delayed");

        let _: i64 = client
            .eval(
                "return redis.call('RPUSH', KEYS[1], ARGV[1], ARGV[2])",
                vec![wait_key.as_str()],
                vec!["job-1", "job-2"],
            )
            .await?;
        let _: i64 = client
            .eval(
                "return redis.call('RPUSH', KEYS[1], ARGV[1])",
                vec![active_key.as_str()],
                vec!["job-active"],
            )
            .await?;
        let _: i64 = client
            .eval(
                "return redis.call('ZADD', KEYS[1], ARGV[1], ARGV[2])",
                vec![delayed_key.as_str()],
                vec!["1000", "job-del"],
            )
            .await?;

        let report = inspect_bullmq_queues_with_prefix(
            client,
            &prefix,
            &["Worker", "WorkerCritical", "Workflow"],
        )
        .await;

        // Clean up our unique prefix keys before asserting.
        let _: i64 = client.del(vec![wait_key, active_key, delayed_key]).await?;

        assert!(report.has_legacy_work());
        assert_eq!(report.total_pending, 3);
        assert_eq!(report.total_active, 1);
        assert_eq!(report.queues.len(), 2);
        assert_eq!(report.queues[0].queue_name, "Worker");
        assert_eq!(report.queues[0].waiting, 2);
        assert_eq!(report.queues[0].active, 1);
        assert_eq!(report.queues[1].queue_name, "WorkerCritical");
        assert_eq!(report.queues[1].delayed, 1);

        // Verify repeat/cron scheduler placeholders are subtracted from `delayed`
        // (and not from `wait`), and that `Telemetry` + `MonitorIngest` are covered (#14396).
        assert!(TAKEN_OVER.contains(&QueueName::Telemetry));
        assert!(LEFT_BEHIND.contains(&"MonitorIngest"));

        let sched_delayed = format!("{prefix}:Telemetry:delayed");
        let sched_repeat = format!("{prefix}:Telemetry:repeat");
        let _: i64 = client
            .eval(
                "return redis.call('ZADD', KEYS[1], ARGV[1], ARGV[2], ARGV[3], ARGV[4])",
                vec![sched_delayed.as_str()],
                vec!["1000", "repeat-1", "2000", "repeat-2"],
            )
            .await?;
        let _: i64 = client
            .eval(
                "return redis.call('ZADD', KEYS[1], ARGV[1], ARGV[2], ARGV[3], ARGV[4])",
                vec![sched_repeat.as_str()],
                vec!["1000", "sched-1", "2000", "sched-2"],
            )
            .await?;
        let idle_report = inspect_bullmq_queues_with_prefix(client, &prefix, &["Telemetry"]).await;
        assert!(
            !idle_report.has_legacy_work(),
            "idle repeat scheduler placeholders should not report legacy backlog: {idle_report:?}"
        );

        // Mixed repeat + real delayed entry + real wait entry on MonitorIngest:
        // repeat only cancels its own delayed placeholders, NEVER wait or real delayed work.
        let mi_wait = format!("{prefix}:MonitorIngest:wait");
        let mi_delayed = format!("{prefix}:MonitorIngest:delayed");
        let mi_repeat = format!("{prefix}:MonitorIngest:repeat");
        let _: i64 = client
            .eval(
                "return redis.call('RPUSH', KEYS[1], ARGV[1])",
                vec![mi_wait.as_str()],
                vec!["monitor-req-1"],
            )
            .await?;
        let _: i64 = client
            .eval(
                "return redis.call('ZADD', KEYS[1], ARGV[1], ARGV[2], ARGV[3], ARGV[4], ARGV[5], ARGV[6])",
                vec![mi_delayed.as_str()],
                vec![
                    "1000",
                    "repeat-1",
                    "2000",
                    "repeat-2",
                    "3000",
                    "real-sleeping-job",
                ],
            )
            .await?;
        let _: i64 = client
            .eval(
                "return redis.call('ZADD', KEYS[1], ARGV[1], ARGV[2], ARGV[3], ARGV[4])",
                vec![mi_repeat.as_str()],
                vec!["1000", "sched-1", "2000", "sched-2"],
            )
            .await?;
        let mixed_report =
            inspect_bullmq_queues_with_prefix(client, &prefix, &["Telemetry", "MonitorIngest"])
                .await;
        let _: i64 = client
            .del(vec![
                sched_delayed,
                sched_repeat,
                mi_wait,
                mi_delayed,
                mi_repeat,
            ])
            .await?;
        assert!(mixed_report.has_legacy_work());
        assert_eq!(mixed_report.queues.len(), 1);
        assert_eq!(mixed_report.queues[0].queue_name, "MonitorIngest");
        assert_eq!(mixed_report.queues[0].waiting, 1);
        assert_eq!(mixed_report.queues[0].delayed, 1);
        assert_eq!(mixed_report.total_pending, 2);

        // Exercise WRONGTYPE LLEN/ZCARD fallback.
        let wt_wait = format!("{prefix}:Worker:wait");
        let wt_delayed = format!("{prefix}:Worker:delayed");
        let _: () = client
            .set(&wt_wait, "not-a-list", None, None, false)
            .await?;
        let _: () = client
            .set(&wt_delayed, "not-a-zset", None, None, false)
            .await?;
        let wt_rep = inspect_bullmq_queues_with_prefix(client, &prefix, &["Worker"]).await;
        assert_eq!(wt_rep.total_pending, 0);
        let _: i64 = client.del(vec![wt_wait, wt_delayed]).await?;
        Ok(())
    }
}
