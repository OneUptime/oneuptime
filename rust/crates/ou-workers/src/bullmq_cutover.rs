//! Pre-upgrade / startup BullMQ backlog inspection for the one-step Node-to-Rust
//! worker cutover (`#14095`).
//!
//! Legacy Node workers scheduled repeatable jobs and queued background work in
//! BullMQ (Valkey), whereas Rust workers schedule and execute jobs in PostgreSQL
//! (`ou_jobs` and `ou_cron_leases`). Running both tiers simultaneously will run
//! due scheduled jobs twice, and jobs left queued in BullMQ when Node workers
//! stop are not read by Rust workers.
//!
//! On worker startup (when Valkey is connected), [`warn_on_legacy_bullmq_backlog`]
//! performs O(1) `LLEN`/`ZCARD` checks across the known BullMQ queue keys (never
//! `KEYS *`) and logs an actionable warning if any queued, delayed, or active
//! BullMQ jobs remain.

use fred::clients::Client;
use fred::interfaces::LuaInterface;
use ou_cache::ValkeyCacheBackend;
use tracing::{debug, warn};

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

/// Known BullMQ queue names used by legacy Node workers (`#14396`).
pub const LEGACY_BULLMQ_QUEUE_NAMES: &[&str] = &[
    "Worker",
    "WorkerCritical",
    "WorkerNotifications",
    "Workflow",
    "Runbook",
    "Telemetry",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "SessionReplay",
    "MarketingEvent",
    "AIInvestigation",
    "RecordCreatedFollowUp",
    "AuditLogWrite",
];

/// BullMQ counts observed for a single legacy queue in Valkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BullMqQueueBacklog {
    /// Legacy queue name (e.g. `"Worker"`).
    pub queue_name: String,
    /// `LLEN bull:{queue}:wait` + `LLEN bull:{queue}:paused`.
    pub waiting: u64,
    /// `LLEN bull:{queue}:active`.
    pub active: u64,
    /// `ZCARD bull:{queue}:delayed` + `ZCARD bull:{queue}:prioritized`.
    pub delayed: u64,
}

impl BullMqQueueBacklog {
    /// Total queued or active legacy jobs on this queue.
    pub fn total(&self) -> u64 {
        self.waiting
            .saturating_add(self.active)
            .saturating_add(self.delayed)
    }
}

/// Aggregated result of inspecting legacy BullMQ keys in Valkey.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BullMqCutoverReport {
    /// Queues with at least one waiting, active, or delayed legacy BullMQ job.
    pub queues: Vec<BullMqQueueBacklog>,
    /// Total waiting + delayed jobs across all inspected queues.
    pub total_pending: u64,
    /// Total active jobs currently being processed by legacy Node workers.
    pub total_active: u64,
}

impl BullMqCutoverReport {
    /// Returns `true` when any legacy BullMQ queue still has pending or active work.
    pub fn has_legacy_work(&self) -> bool {
        self.total_pending > 0 || self.total_active > 0
    }

    /// Formats a concise human-readable warning message for logs and diagnostics.
    pub fn warning_message(&self) -> Option<String> {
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
            "Detected legacy Node BullMQ work still in Valkey (pending={}, active={}: {}). \
             Rust workers read PostgreSQL ou_jobs rather than BullMQ. Perform a one-step worker cutover: \
             stop or scale down legacy Node worker replicas (use Recreate strategy on Helm), wait for BullMQ queues to drain, \
             and then run Rust workers so scheduled jobs do not execute twice.",
            self.total_pending,
            self.total_active,
            breakdown.join(", ")
        ))
    }
}

/// Inspects `queue_names` under `prefix` (normally `"bull"`) using O(1) `LLEN`/`ZCARD` calls.
/// Errors are ignored per key so startup is never blocked by Valkey hiccups or key type mismatches.
pub async fn inspect_bullmq_queues_with_prefix(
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

/// Inspects the standard OneUptime BullMQ queues in Valkey (`bull:*`).
pub async fn inspect_legacy_bullmq_queues(valkey: &ValkeyCacheBackend) -> BullMqCutoverReport {
    inspect_bullmq_queues_with_prefix(valkey.client(), "bull", LEGACY_BULLMQ_QUEUE_NAMES).await
}

/// Checks Valkey for leftover Node/BullMQ work at Rust worker startup and logs a warning if found.
pub async fn warn_on_legacy_bullmq_backlog(valkey: &ValkeyCacheBackend) -> BullMqCutoverReport {
    let report = inspect_legacy_bullmq_queues(valkey).await;
    if let Some(message) = report.warning_message() {
        warn!(
            total_pending = report.total_pending,
            total_active = report.total_active,
            queues = report.queues.len(),
            "{message}"
        );
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use fred::interfaces::KeysInterface;
    use uuid::Uuid;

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
        assert!(msg.contains("Recreate"));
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
        assert!(LEGACY_BULLMQ_QUEUE_NAMES.contains(&"Telemetry"));
        assert!(LEGACY_BULLMQ_QUEUE_NAMES.contains(&"MonitorIngest"));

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

        // Exercise WRONGTYPE LLEN/ZCARD fallback + standard inspect/warn functions.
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
        let _ = warn_on_legacy_bullmq_backlog(&valkey).await;
        Ok(())
    }
}
