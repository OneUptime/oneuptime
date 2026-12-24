//! Queue topology, worker role split, and `WORKER_QUEUES` grammar for `ou-workers`.
//!
//! Mirrors `packages/Common/Server/Infrastructure/Queue.ts`,
//! `packages/Common/Types/Queue/WorkerQueues.ts`, and
//! `packages/App/FeatureSet/Workers/Config.ts` on top of the native Postgres
//! `ou-jobs` table — with zero BullMQ or Redis queue code.

use ou_config::{ConfigWarning, EnvSource};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

/// Process role dedicated to critical queues (`APP_ROLE=critical-worker`).
pub const CRITICAL_WORKER_APP_ROLE: &str = "critical-worker";

/// Keyword in `WORKER_QUEUES` expanding to all 13 queues.
pub const WORKER_QUEUES_ALL: &str = "all";

/// Keyword in `WORKER_QUEUES` expanding to [`CRITICAL_WORKER_QUEUES`].
pub const WORKER_QUEUES_CRITICAL: &str = "critical";

/// Prefix in `WORKER_QUEUES` excluding a token (`-critical`, `-Telemetry`, ...).
pub const WORKER_QUEUES_EXCLUDE: char = '-';

/// Standard `WORKER_QUEUES` value given to regular worker pods alongside critical workers.
pub const WORKER_QUEUES_ALL_BUT_CRITICAL: &str = "-critical";

/// Maximum jobs enqueued per bulk batch (`Queue.MAX_JOBS_PER_BULK_ADD`).
pub const MAX_JOBS_PER_BULK_ADD: usize = 1000;

/// Default job timeout when a job does not specify a custom timeout (5 minutes).
pub const DEFAULT_JOB_TIMEOUT_MS: u64 = 5 * 60 * 1000;

/// All 13 logical OneUptime background job queues (mapped to `ou_jobs.queue` partitions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum QueueName {
    /// Workflow DAG execution and delayed `Sleep` / approval resumes.
    Workflow,
    /// Default bucket for non-critical crons and one-off jobs.
    Worker,
    /// Latency-sensitive / life-critical crons (never staggered).
    WorkerCritical,
    /// StatusPage subscriber fan-outs, reports, email rollups, notification summaries.
    WorkerNotifications,
    /// OTLP telemetry ingestion fan-out.
    Telemetry,
    /// Probe monitor check results, SNMP traps, incoming request/email/server reports.
    MonitorIngest,
    /// Scheduled telemetry monitor evaluation jobs.
    TelemetryMonitorEvaluation,
    /// RUM session replay chunk decoding, scrubbing, and storage.
    SessionReplay,
    /// Runbook execution and delayed Runner check-backs.
    Runbook,
    /// Outbound marketing conversion webhooks (data-carrying).
    MarketingEvent,
    /// Autonomous SRE AI investigations and follow-ups (priority queue).
    AIInvestigation,
    /// Post-create incident/alert follow-ups (channels, SLAs, reminders, paging handoff).
    RecordCreatedFollowUp,
    /// Audit log ClickHouse writes (data-carrying; never purge failed rows on startup).
    AuditLogWrite,
}

/// All 13 queues in canonical `QueueName` order.
pub const ALL_QUEUES: [QueueName; 13] = [
    QueueName::Workflow,
    QueueName::Worker,
    QueueName::WorkerCritical,
    QueueName::WorkerNotifications,
    QueueName::Telemetry,
    QueueName::MonitorIngest,
    QueueName::TelemetryMonitorEvaluation,
    QueueName::SessionReplay,
    QueueName::Runbook,
    QueueName::MarketingEvent,
    QueueName::AIInvestigation,
    QueueName::RecordCreatedFollowUp,
    QueueName::AuditLogWrite,
];

/// The 4 queues owned by dedicated `critical-worker` deployments, most urgent first.
pub const CRITICAL_WORKER_QUEUES: [QueueName; 4] = [
    QueueName::WorkerCritical,
    QueueName::MonitorIngest,
    QueueName::TelemetryMonitorEvaluation,
    QueueName::RecordCreatedFollowUp,
];

/// Queues whose jobs bulk-insert into ClickHouse (excluded from KEDA backlog during CH backpressure).
pub const CLICKHOUSE_INSERT_QUEUES: [QueueName; 3] = [
    QueueName::Telemetry,
    QueueName::SessionReplay,
    QueueName::AuditLogWrite,
];

/// Queues whose recurring schedules are code-owned and tracked by rolling-upgrade claims.
pub const SCHEDULE_CLAIMED_QUEUES: [QueueName; 3] = [
    QueueName::Worker,
    QueueName::WorkerCritical,
    QueueName::WorkerNotifications,
];

/// Finished-job retention limits for a queue (`Queue.getFinishedJobRetention`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueRetention {
    /// Maximum completed jobs retained (`0` for `AuditLogWrite`).
    pub keep_completed_count: u64,
    /// Optional maximum completed job age in seconds.
    pub keep_completed_age_secs: Option<u64>,
    /// Maximum failed jobs retained (`10_000` for `AuditLogWrite`).
    pub keep_failed_count: u64,
    /// Optional maximum failed job age in seconds.
    pub keep_failed_age_secs: Option<u64>,
    /// When `true`, startup cleanup NEVER purges failed jobs (`AuditLogWrite` compliance).
    pub keeps_failed_jobs_on_startup: bool,
}

/// Retry and exponential backoff configuration for a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueRetryPolicy {
    /// Maximum execution attempts (`1` = no automatic retry).
    pub max_attempts: i32,
    /// Base backoff duration between retries (`Duration::ZERO` when no retries).
    pub base_backoff: Duration,
    /// Maximum backoff cap between retries.
    pub max_backoff: Duration,
}

/// Complete default runtime policy for a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct QueuePolicy {
    /// Logical queue identifier.
    pub queue: QueueName,
    /// Environment variable controlling per-worker concurrency (`None` when fixed default).
    pub concurrency_env: Option<&'static str>,
    /// Default worker concurrency when env is unset or invalid.
    pub default_concurrency: usize,
    /// How long a worker holds a job before it says again that it works on it. It does so for as
    /// long as the job takes, so this is no limit of that: each handler is registered with its own.
    pub lock_duration: Duration,
    /// Optional blocking drain delay in seconds when idle.
    pub drain_delay_secs: Option<u64>,
    /// Maximum stall redeliveries before failing a job.
    pub max_stalled_count: u32,
    /// Retry & backoff behavior.
    pub retry: QueueRetryPolicy,
    /// Completed & failed job retention policy.
    pub retention: QueueRetention,
    /// When `true`, cron schedules on this queue are never staggered.
    pub never_stagger: bool,
    /// When `true`, jobs carry the sole copy of business data (not re-derivable from DB).
    pub data_carrying: bool,
    /// When `true`, queue prioritizes higher-priority payloads (e.g. incidents/alerts first).
    pub priority_queue: bool,
}

impl QueueName {
    /// Canonical string name matching `QueueName` in TypeScript (`ou_jobs.queue`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workflow => "Workflow",
            Self::Worker => "Worker",
            Self::WorkerCritical => "WorkerCritical",
            Self::WorkerNotifications => "WorkerNotifications",
            Self::Telemetry => "Telemetry",
            Self::MonitorIngest => "MonitorIngest",
            Self::TelemetryMonitorEvaluation => "TelemetryMonitorEvaluation",
            Self::SessionReplay => "SessionReplay",
            Self::Runbook => "Runbook",
            Self::MarketingEvent => "MarketingEvent",
            Self::AIInvestigation => "AIInvestigation",
            Self::RecordCreatedFollowUp => "RecordCreatedFollowUp",
            Self::AuditLogWrite => "AuditLogWrite",
        }
    }

    /// Parses a queue name case-insensitively (trimmed).
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        ALL_QUEUES
            .into_iter()
            .find(|q| q.as_str().to_ascii_lowercase() == lower)
    }

    /// Returns `true` if this queue belongs to [`CRITICAL_WORKER_QUEUES`].
    pub const fn is_critical(self) -> bool {
        matches!(
            self,
            Self::WorkerCritical
                | Self::MonitorIngest
                | Self::TelemetryMonitorEvaluation
                | Self::RecordCreatedFollowUp
        )
    }

    /// Returns `true` if this queue bulk-inserts into ClickHouse.
    pub const fn is_clickhouse_insert_queue(self) -> bool {
        matches!(
            self,
            Self::Telemetry | Self::SessionReplay | Self::AuditLogWrite
        )
    }

    /// Returns `true` if schedules on this queue are claimed by running releases.
    pub const fn is_schedule_claimed(self) -> bool {
        matches!(
            self,
            Self::Worker | Self::WorkerCritical | Self::WorkerNotifications
        )
    }

    /// Returns `true` if startup cleanup must leave failed jobs intact (`AuditLogWrite`).
    pub const fn keeps_failed_jobs_on_startup(self) -> bool {
        matches!(self, Self::AuditLogWrite)
    }

    /// Returns the complete default policy for this queue.
    pub const fn policy(self) -> QueuePolicy {
        let standard_retention = QueueRetention {
            keep_completed_count: 500,
            keep_completed_age_secs: None,
            keep_failed_count: 100,
            keep_failed_age_secs: None,
            keeps_failed_jobs_on_startup: false,
        };
        let high_volume_retention = QueueRetention {
            keep_completed_count: 50,
            keep_completed_age_secs: None,
            keep_failed_count: 50,
            keep_failed_age_secs: None,
            keeps_failed_jobs_on_startup: false,
        };
        let no_retry = QueueRetryPolicy {
            max_attempts: 1,
            base_backoff: Duration::ZERO,
            max_backoff: Duration::ZERO,
        };
        let three_exp_5s = QueueRetryPolicy {
            max_attempts: 3,
            base_backoff: Duration::from_secs(5),
            max_backoff: Duration::from_secs(60),
        };

        match self {
            Self::Workflow => QueuePolicy {
                queue: self,
                concurrency_env: Some("WORKFLOW_CONCURRENCY"),
                default_concurrency: 100,
                // WorkflowTimeoutInMs (120s) + 30s grace = 150s
                lock_duration: Duration::from_secs(150),
                drain_delay_secs: None,
                max_stalled_count: 1,
                retry: no_retry,
                retention: QueueRetention {
                    keep_completed_count: 100,
                    keep_completed_age_secs: Some(60 * 60),
                    keep_failed_count: 100,
                    keep_failed_age_secs: Some(24 * 60 * 60),
                    keeps_failed_jobs_on_startup: false,
                },
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::Worker => QueuePolicy {
                queue: self,
                concurrency_env: Some("WORKER_CONCURRENCY"),
                default_concurrency: 100,
                lock_duration: Duration::from_secs(5 * 60),
                drain_delay_secs: None,
                max_stalled_count: 1,
                retry: no_retry,
                retention: standard_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::WorkerCritical => QueuePolicy {
                queue: self,
                concurrency_env: Some("WORKER_CRITICAL_CONCURRENCY"),
                default_concurrency: 50,
                lock_duration: Duration::from_secs(2 * 60),
                drain_delay_secs: Some(5),
                max_stalled_count: 1,
                retry: no_retry,
                retention: standard_retention,
                never_stagger: true,
                data_carrying: false,
                priority_queue: false,
            },
            Self::WorkerNotifications => QueuePolicy {
                queue: self,
                concurrency_env: Some("WORKER_NOTIFICATIONS_CONCURRENCY"),
                default_concurrency: 50,
                lock_duration: Duration::from_secs(5 * 60),
                drain_delay_secs: Some(10),
                max_stalled_count: 1,
                retry: no_retry,
                retention: standard_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::Telemetry => QueuePolicy {
                queue: self,
                concurrency_env: Some("TELEMETRY_CONCURRENCY"),
                default_concurrency: 100,
                lock_duration: Duration::from_secs(60),
                drain_delay_secs: None,
                max_stalled_count: 1,
                retry: three_exp_5s,
                retention: high_volume_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::MonitorIngest => QueuePolicy {
                queue: self,
                concurrency_env: Some("MONITOR_INGEST_CONCURRENCY"),
                default_concurrency: 100,
                lock_duration: Duration::from_secs(60),
                drain_delay_secs: None,
                max_stalled_count: 1,
                retry: three_exp_5s,
                retention: high_volume_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::TelemetryMonitorEvaluation => QueuePolicy {
                queue: self,
                concurrency_env: Some("TELEMETRY_MONITOR_EVALUATION_CONCURRENCY"),
                default_concurrency: 100,
                lock_duration: Duration::from_secs(60),
                drain_delay_secs: None,
                max_stalled_count: 1,
                retry: three_exp_5s,
                retention: high_volume_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::SessionReplay => QueuePolicy {
                queue: self,
                // It only drains what a Node.js release left queued: nothing to size.
                concurrency_env: None,
                default_concurrency: 100,
                lock_duration: Duration::from_secs(60),
                drain_delay_secs: None,
                max_stalled_count: 1,
                retry: three_exp_5s,
                retention: high_volume_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::Runbook => QueuePolicy {
                queue: self,
                concurrency_env: Some("RUNBOOK_CONCURRENCY"),
                default_concurrency: 25,
                lock_duration: Duration::from_secs(2 * 60),
                drain_delay_secs: Some(15),
                max_stalled_count: 3,
                retry: no_retry,
                retention: standard_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::MarketingEvent => QueuePolicy {
                queue: self,
                concurrency_env: None,
                default_concurrency: 10,
                lock_duration: Duration::from_secs(60),
                drain_delay_secs: Some(15),
                max_stalled_count: 1,
                retry: three_exp_5s,
                retention: standard_retention,
                never_stagger: false,
                data_carrying: true,
                priority_queue: false,
            },
            Self::AIInvestigation => QueuePolicy {
                queue: self,
                concurrency_env: Some("AI_INVESTIGATION_CONCURRENCY"),
                default_concurrency: 10,
                lock_duration: Duration::from_secs(10 * 60),
                drain_delay_secs: None,
                max_stalled_count: 1,
                retry: no_retry,
                retention: standard_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: true,
            },
            Self::RecordCreatedFollowUp => QueuePolicy {
                queue: self,
                concurrency_env: Some("RECORD_CREATED_FOLLOW_UP_CONCURRENCY"),
                default_concurrency: 20,
                lock_duration: Duration::from_secs(2 * 60),
                drain_delay_secs: Some(5),
                max_stalled_count: 1,
                retry: three_exp_5s,
                retention: standard_retention,
                never_stagger: false,
                data_carrying: false,
                priority_queue: false,
            },
            Self::AuditLogWrite => QueuePolicy {
                queue: self,
                concurrency_env: Some("AUDIT_LOG_WRITE_CONCURRENCY"),
                default_concurrency: 50,
                lock_duration: Duration::from_secs(60),
                drain_delay_secs: Some(5),
                max_stalled_count: 1,
                // For about a day: the first ten waits double from 5 seconds, and each of the
                // others is an hour.
                retry: QueueRetryPolicy {
                    max_attempts: 33,
                    base_backoff: Duration::from_secs(5),
                    max_backoff: Duration::from_secs(60 * 60),
                },
                retention: QueueRetention {
                    keep_completed_count: 0,
                    keep_completed_age_secs: None,
                    keep_failed_count: 10_000,
                    keep_failed_age_secs: None,
                    keeps_failed_jobs_on_startup: true,
                },
                never_stagger: false,
                data_carrying: true,
                priority_queue: false,
            },
        }
    }

    /// Resolves effective worker concurrency from `env`, clamping to `>= 1` and
    /// falling back cleanly with a warning on invalid input.
    pub fn resolve_concurrency(self, env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> usize {
        let policy = self.policy();
        let Some(env_key) = policy.concurrency_env else {
            return policy.default_concurrency;
        };
        let parsed = env.parse_int(
            env_key,
            i64::try_from(policy.default_concurrency).unwrap_or(100),
            Some(1),
            Some(10_000),
            warnings,
        );
        usize::try_from(parsed).unwrap_or(policy.default_concurrency)
    }
}

impl fmt::Display for QueueName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Returns `true` when `role` is `critical-worker` (trimmed, ASCII case-insensitive).
pub fn is_critical_worker_role(role: Option<&str>) -> bool {
    role.is_some_and(|r| r.trim().eq_ignore_ascii_case(CRITICAL_WORKER_APP_ROLE))
}

/// Resolved `WORKER_QUEUES` + `APP_ROLE` queue selection for a process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerQueuesSetting {
    /// Queues this process consumes, in canonical [`ALL_QUEUES`] order.
    pub queues: Vec<QueueName>,
    /// Queues left to other processes, in canonical [`ALL_QUEUES`] order.
    pub left_out: Vec<QueueName>,
    /// Unrecognized tokens found in `WORKER_QUEUES`, preserved as written.
    pub unknown: Vec<String>,
    /// `true` when `WORKER_QUEUES` contained at least one recognized token.
    pub is_set: bool,
    /// Critical queues explicitly excluded with `-` (e.g. `-critical`).
    pub left_to_critical_workers: Vec<QueueName>,
}

impl WorkerQueuesSetting {
    /// Returns `true` if `queue` is worked by this process.
    pub fn is_worked_here(&self, queue: QueueName) -> bool {
        self.left_out.is_empty() || self.queues.contains(&queue)
    }

    /// Formats startup diagnostic messages matching `WorkerQueues.getStartupWords()`.
    pub fn startup_messages(&self) -> (Option<String>, Option<String>) {
        let info = if !self.left_out.is_empty() {
            let left_str = join_queue_names(&self.left_out);
            if !self.queues.is_empty() {
                let taken_str = join_queue_names(&self.queues);
                Some(format!(
                    "This process takes jobs from these queues alone: {taken_str}. It leaves {left_str} to other processes (WORKER_QUEUES, APP_ROLE)."
                ))
            } else {
                Some(format!(
                    "This process takes jobs from no queue: WORKER_QUEUES leaves out every one ({left_str})."
                ))
            }
        } else {
            None
        };

        let warning = if !self.unknown.is_empty() {
            let unknown_str = self.unknown.join(", ");
            let all_str = join_queue_names(&ALL_QUEUES);
            Some(format!(
                "WORKER_QUEUES names what is no queue: {unknown_str}. It is left out. Name queues as these: {all_str}, or \"all\", or \"critical\", each with a \"-\" before it to leave it out."
            ))
        } else {
            None
        };

        (info, warning)
    }

    /// Logs startup queue partition info and any ignored unknown tokens.
    pub fn log_startup(&self) {
        let (info, warning) = self.startup_messages();
        if let Some(msg) = warning {
            tracing::warn!(target: "ou_workers::queues", "{msg}");
        }
        if let Some(msg) = info {
            tracing::info!(target: "ou_workers::queues", "{msg}");
        }
    }
}

fn join_queue_names(queues: &[QueueName]) -> String {
    queues
        .iter()
        .map(|q| q.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn queues_of_entry(entry: &str) -> Option<Vec<QueueName>> {
    let lower = entry.trim().to_ascii_lowercase();
    if lower == WORKER_QUEUES_ALL {
        return Some(ALL_QUEUES.to_vec());
    }
    if lower == WORKER_QUEUES_CRITICAL {
        return Some(ALL_QUEUES.into_iter().filter(|q| q.is_critical()).collect());
    }
    QueueName::parse(&lower).map(|q| vec![q])
}

/// Parses `WORKER_QUEUES` and `APP_ROLE` into a [`WorkerQueuesSetting`].
///
/// Unknown tokens are collected in `unknown` (logged via `log_startup` and ignored;
/// startup never fails on an unknown token so rolling upgrades remain safe).
pub fn read_worker_queues(value: Option<&str>, role: Option<&str>) -> WorkerQueuesSetting {
    let role_queues: Vec<QueueName> = if is_critical_worker_role(role) {
        ALL_QUEUES.into_iter().filter(|q| q.is_critical()).collect()
    } else {
        ALL_QUEUES.to_vec()
    };

    let entries: Vec<&str> = value
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect();

    let mut named: BTreeSet<QueueName> = BTreeSet::new();
    let mut excluded: BTreeSet<QueueName> = BTreeSet::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut is_including = false;
    let mut is_any_known = false;

    for entry in entries {
        let (is_exclusion, raw_target) = match entry.strip_prefix(WORKER_QUEUES_EXCLUDE) {
            Some(rest) => (true, rest.trim()),
            None => (false, entry),
        };

        let Some(matched) = queues_of_entry(raw_target) else {
            unknown.push(entry.to_string());
            continue;
        };

        is_any_known = true;
        for q in matched {
            if is_exclusion {
                excluded.insert(q);
            } else {
                named.insert(q);
            }
        }
        if !is_exclusion {
            is_including = true;
        }
    }

    let base: Vec<QueueName> = if is_including {
        ALL_QUEUES
            .into_iter()
            .filter(|q| named.contains(q))
            .collect()
    } else {
        role_queues
    };

    let queues: Vec<QueueName> = base.into_iter().filter(|q| !excluded.contains(q)).collect();

    let left_out: Vec<QueueName> = ALL_QUEUES
        .into_iter()
        .filter(|q| !queues.contains(q))
        .collect();

    let left_to_critical_workers: Vec<QueueName> = ALL_QUEUES
        .into_iter()
        .filter(|q| q.is_critical() && excluded.contains(q))
        .collect();

    WorkerQueuesSetting {
        queues,
        left_out,
        unknown,
        is_set: is_any_known,
        left_to_critical_workers,
    }
}

/// Returns the critical queues handled by critical workers from this process's perspective.
pub fn read_critical_worker_queues(value: Option<&str>, role: Option<&str>) -> Vec<QueueName> {
    let setting = read_worker_queues(value, role);
    if is_critical_worker_role(role) {
        setting.queues
    } else {
        setting.left_to_critical_workers
    }
}

/// Separates genuine retry/deferred delayed jobs from healthy recurring schedule placeholders.
pub const fn split_delayed_and_scheduled_counts(
    raw_delayed: u64,
    scheduler_count: u64,
) -> (u64, u64) {
    (raw_delayed.saturating_sub(scheduler_count), scheduler_count)
}

/// Bounds metric job-name cardinality for UUID-named workflow/dynamic jobs
/// (`QueueWorker.getMetricJobName`): the name as given, `"unknown"` when it is
/// missing or empty.
pub fn metric_job_name(queue: QueueName, raw_job_name: Option<&str>) -> String {
    let name = raw_job_name.filter(|s| !s.is_empty()).unwrap_or("unknown");

    if name.strip_suffix("-resume").is_some_and(is_hyphenated_uuid) {
        return if queue == QueueName::Workflow {
            "ResumeWorkflow".to_string()
        } else {
            "dynamic".to_string()
        };
    }

    if is_hyphenated_uuid(name) {
        return if queue == QueueName::Workflow {
            "ExecuteWorkflow".to_string()
        } else {
            "dynamic".to_string()
        };
    }

    name.to_string()
}

/// Node's `UUID_JOB_NAME_PATTERN`,
/// `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`: the
/// hyphenated form only, where `uuid::Uuid::parse_str` also takes the simple,
/// braced and URN forms.
fn is_hyphenated_uuid(name: &str) -> bool {
    let groups: Vec<&str> = name.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}
