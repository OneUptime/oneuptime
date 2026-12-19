//! The telemetry OneUptime refuses now, for OneUptime Health (#14998, the
//! Node release's `TelemetryIngestRefusals`, `TelemetryIngestRefusalsFleet`,
//! `TelemetryIngestRefusalsReader` and `TelemetryRefusals`, #12764).
//!
//! Each process that takes telemetry decides for itself, every ten seconds,
//! what it refuses for the telemetry queue's sake (`ou-telemetry`'s
//! `ValkeyQueueShedder`, Node's `TelemetryIngestShedding`):
//!
//! - one project's signal, once about `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT`
//!   of its batches wait in the telemetry queue: its senders are answered
//!   429 or `RESOURCE_EXHAUSTED` and retry later;
//! - every project's bulk telemetry, while Valkey uses more than
//!   `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` of its `maxmemory`.
//!
//! While a process refuses anything it writes what, as a snapshot, to
//! Valkey, where it lasts a minute unless the process writes again or takes
//! it back ([`TelemetryIngestRefusalsFleet`]), under the Node release's keys
//! and in its shape, so what either release wrote is read. A process that
//! refuses nothing writes nothing.
//!
//! OneUptime Health reads every process's snapshot and adds them up
//! ([`read_telemetry_ingest_refusals`]): a project every process refuses is
//! one refusal. It says ([`telemetry_refused_findings`]):
//!
//! - `telemetry-refused-all`, to fix: every project's telemetry is refused,
//!   as a process says, or as Health's own reading of Valkey's memory shows;
//! - `telemetry-refused-project-<project>-<signal>`, worth a look: one
//!   project's signal is refused, for the 10 projects with the most waiting,
//!   and `telemetry-refused-more-projects` counts the rest;
//! - `telemetry-refused-unchecked`, worth a look: what the processes wrote
//!   could not be read.
//!
//! This release also refuses telemetry for reasons Node never had
//! (`ValkeyQueueShedder`'s WAL pressure, and ClickHouse's backpressure):
//!
//! - every project's bulk telemetry, while the process's own telemetry
//!   buffer on disk (its write-ahead log) is nearly full;
//! - one project's, while the buffer is half full and that project holds
//!   most of it;
//! - every project's bulk telemetry while ClickHouse refuses inserts, where
//!   the process is set to.
//!
//! A process writes those in the same snapshot, under fields of their own
//! (`walHighWaterPercent` and the rest), which a Node release's reader
//! ignores, and a snapshot without them, as a Node release writes it, still
//! reads. Node's words for its findings speak of Valkey and the queue, so
//! these have their own:
//!
//! - `telemetry-refused-buffer`, to fix: every project's telemetry is
//!   refused on the processes whose buffer is nearly full;
//! - `telemetry-refused-buffer-project-<project>`, worth a look: a project
//!   that holds most of a buffer is refused, for the 10 with the largest
//!   share, and `telemetry-refused-buffer-more-projects` counts the rest;
//! - `telemetry-refused-clickhouse`, to fix: every project's telemetry is
//!   refused while ClickHouse refuses inserts.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ou_cache::{CacheBackend, CacheError, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.TelemetryRefusals`).
pub const TELEMETRY_REFUSALS_CHECK: &str = "telemetry-refusals";
/// Every project's telemetry refused (`TelemetryRefusedAll`).
pub const TELEMETRY_REFUSED_ALL: &str = "telemetry-refused-all";
/// One project's signal refused: `<this>-<project id>-<signal>` (`TelemetryRefusedProject`).
pub const TELEMETRY_REFUSED_PROJECT: &str = "telemetry-refused-project";
/// The refused projects not named one by one (`TelemetryRefusedMoreProjects`).
pub const TELEMETRY_REFUSED_MORE_PROJECTS: &str = "telemetry-refused-more-projects";
/// What the processes wrote could not be read (`TelemetryRefusedUnchecked`).
pub const TELEMETRY_REFUSED_UNCHECKED: &str = "telemetry-refused-unchecked";
/// Every project's telemetry refused on the processes whose telemetry buffer
/// on disk is nearly full (`TelemetryRefusedBuffer`).
pub const TELEMETRY_REFUSED_BUFFER: &str = "telemetry-refused-buffer";
/// One project refused for holding most of a half-full buffer:
/// `<this>-<project id>` (`TelemetryRefusedBufferProject`).
pub const TELEMETRY_REFUSED_BUFFER_PROJECT: &str = "telemetry-refused-buffer-project";
/// The projects refused for the buffer not named one by one
/// (`TelemetryRefusedBufferMoreProjects`).
pub const TELEMETRY_REFUSED_BUFFER_MORE_PROJECTS: &str = "telemetry-refused-buffer-more-projects";
/// Every project's telemetry refused while ClickHouse refuses inserts
/// (`TelemetryRefusedClickhouse`).
pub const TELEMETRY_REFUSED_CLICKHOUSE: &str = "telemetry-refused-clickhouse";
/// The findings of the check.
pub const TELEMETRY_REFUSALS_FINDINGS: [&str; 8] = [
    TELEMETRY_REFUSED_ALL,
    TELEMETRY_REFUSED_PROJECT,
    TELEMETRY_REFUSED_MORE_PROJECTS,
    TELEMETRY_REFUSED_UNCHECKED,
    TELEMETRY_REFUSED_BUFFER,
    TELEMETRY_REFUSED_BUFFER_PROJECT,
    TELEMETRY_REFUSED_BUFFER_MORE_PROJECTS,
    TELEMETRY_REFUSED_CLICKHOUSE,
];

/// Each process's snapshot is at this, then its name (`TELEMETRY_INGEST_REFUSALS_KEY_PREFIX`).
pub const TELEMETRY_INGEST_REFUSALS_KEY_PREFIX: &str = "telemetry-ingest-refusals:process:";
/// The set of the processes that wrote one (`TELEMETRY_INGEST_REFUSALS_INDEX_KEY`).
pub const TELEMETRY_INGEST_REFUSALS_INDEX_KEY: &str = "telemetry-ingest-refusals:processes";
/// How long a snapshot counts after it was written: as long as the process
/// itself decides by one read (`TELEMETRY_INGEST_REFUSALS_TTL_MS`, the
/// shedder's stale age).
pub const TELEMETRY_INGEST_REFUSALS_TTL: Duration = Duration::from_secs(60);
/// The set outlives any snapshot; each write renews it.
const INDEX_TTL: Duration = Duration::from_secs(10 * 60);

/// The projects named one finding each; the rest are counted in one more
/// (`TELEMETRY_REFUSED_LISTED_PROJECTS`).
pub const TELEMETRY_REFUSED_LISTED_PROJECTS: usize = 10;
/// Where the projects not named one by one are found (`TELEMETRY_REFUSED_PROJECTS_PATH`).
pub const TELEMETRY_REFUSED_PROJECTS_PATH: &str = "/admin/projects";
/// The most project names read: those Health names, and a few more.
const MAX_PROJECT_NAMES: usize = TELEMETRY_REFUSED_LISTED_PROJECTS * 5;
/// The most refusals one snapshot is read with (`TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS`).
pub const TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS: usize = 500;
/// The most projects one snapshot is read with as refused for its buffer:
/// no more can each hold a whole percent of it.
pub const TELEMETRY_INGEST_WAL_REFUSALS_MAX_PROJECTS: usize = 100;
const MAX_PROCESS_NAME_LENGTH: usize = 256;
/// The most hosts a finding names; the rest are counted, "+3", as the
/// processes' findings count theirs (`HOSTS_NAMED_AT_MOST`).
const HOSTS_NAMED_AT_MOST: usize = 5;

/// A signal as a refusal names it (`TelemetryIngestRefusalSignal`): this
/// release's shedder refuses the first five; session replays and product
/// analytics events are refused as logs, Kubernetes cost reports as metrics.
pub const TELEMETRY_INGEST_REFUSAL_SIGNALS: [&str; 8] = [
    "logs",
    "traces",
    "metrics",
    "profiles",
    "security-events",
    "session-replay",
    "product-analytics-events",
    "kubernetes-cost",
];

/// Valkey, as a finding names the one that holds the telemetry queue
/// (`TELEMETRY_QUEUE_VALKEY_NAMES`). This release keeps its queues in
/// PostgreSQL, so there is no separate queue Valkey.
const VALKEY_NAME: &str = "Valkey";
const QUEUE_VALKEY_NAME: &str = "Queue Valkey";

/// Where a project's refusals of the past day are shown, and its budgets set
/// (`getTelemetryRefusedProjectPath`).
pub fn telemetry_refused_project_path(project_id: &str) -> String {
    format!("{TELEMETRY_REFUSED_PROJECTS_PATH}/{project_id}/ingestion-budgets")
}

/// One project's signal one process refuses, as it writes it
/// (`TelemetryIngestRefusedProjectSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryIngestRefusedProjectSnapshot {
    pub project_id: String,
    /// One of [`TELEMETRY_INGEST_REFUSAL_SIGNALS`].
    pub signal: String,
    /// About how many of the project's batches of the signal wait in the queue.
    pub estimated_queued_batches: u64,
}

/// One project one process refuses for holding most of its telemetry buffer
/// on disk, as it writes it: this release's own, which a Node release's
/// reader ignores.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryIngestWalRefusedProjectSnapshot {
    pub project_id: String,
    /// Its share of the telemetry the buffer holds, in whole percent.
    pub share_percent: u64,
}

/// What one process that takes telemetry refuses, as it writes it, but for
/// its name, which the fleet adds (`TelemetryIngestRefusalsWrite`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryIngestRefusalsWrite {
    /// When it read the queue, in ms since the epoch, by its own clock.
    pub read_at: i64,
    /// The limits it decides by (0: that refusal is off).
    pub project_queue_limit: u64,
    pub valkey_memory_limit_percent: u64,
    /// Every project's bulk telemetry is refused: Valkey is over the line.
    pub is_refusing_all: bool,
    /// The memory of the Valkey it read, as it last read it.
    pub used_memory_in_bytes: Option<u64>,
    pub max_memory_in_bytes: Option<u64>,
    /// Whether that is a separate queue Valkey: never, in this release.
    pub is_queue_valkey_separate: bool,
    pub projects: Vec<TelemetryIngestRefusedProjectSnapshot>,
    // This release's own, below: Node had no buffer on disk and never refused
    // for ClickHouse, and its readers ignore the fields they do not know.
    /// The share of its telemetry buffer on disk from which it refuses every
    /// project's bulk telemetry, and the share under which it takes it again
    /// (0: that refusal is off).
    pub wal_high_water_percent: u64,
    pub wal_release_percent: u64,
    /// The share of a half-full buffer from which one project's telemetry is
    /// refused (0: that refusal is off).
    pub wal_project_share_percent: u64,
    /// Every project's bulk telemetry is refused: its buffer is past the line.
    pub is_refusing_all_for_wal: bool,
    /// What its buffer holds, on disk and in memory, and may hold, in bytes,
    /// as it last read them; none without a buffer.
    pub wal_used_bytes: Option<u64>,
    pub wal_max_bytes: Option<u64>,
    /// The projects it refuses for holding most of its half-full buffer.
    pub wal_projects: Vec<TelemetryIngestWalRefusedProjectSnapshot>,
    /// Every project's bulk telemetry is refused while ClickHouse refuses inserts.
    pub is_refusing_all_for_clickhouse: bool,
}

impl TelemetryIngestRefusalsWrite {
    /// Whether it refuses anything: one that refuses nothing is not written
    /// (`isRefusingAnything`).
    pub fn is_refusing_anything(&self) -> bool {
        self.is_refusing_all
            || !self.projects.is_empty()
            || self.is_refusing_all_for_wal
            || !self.wal_projects.is_empty()
            || self.is_refusing_all_for_clickhouse
    }
}

/// A process's snapshot, as Valkey holds it (`TelemetryIngestRefusalsSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryIngestRefusalsSnapshot {
    /// Which process: its host name and process id.
    pub process: String,
    pub write: TelemetryIngestRefusalsWrite,
}

#[derive(Debug, Serialize)]
struct Written<'a> {
    #[serde(flatten)]
    write: &'a TelemetryIngestRefusalsWrite,
    process: &'a str,
}

/// A whole count as a process writes one: a finite whole number from 0 (`isWholeCount`).
fn whole_count(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0 && number.fract() == 0.0)
            .map(|number| number as u64)
    })
}

/// Bytes, as a process writes them: a finite number from 0, else none (`readBytes`).
fn bytes(value: Option<&Value>) -> Option<u64> {
    let number = value?.as_f64()?;
    (number.is_finite() && number >= 0.0).then_some(number as u64)
}

/// Whether `id` is a project's id, as a snapshot names it (`PROJECT_ID_PATTERN`).
fn is_project_id(id: &str) -> bool {
    id.len() == 36 && Uuid::parse_str(id).is_ok()
}

/// A share as a process writes one, in whole percent from 0 to 100; 0 when
/// it wrote none, or none that can be read.
fn percent(value: Option<&Value>) -> u64 {
    whole_count(value).map_or(0, |percent| percent.min(100))
}

/// The projects a process refuses for holding most of its buffer, as it
/// wrote them: none where it wrote no share they are refused from. One that
/// cannot be read is left out.
fn wal_projects(
    row: &serde_json::Map<String, Value>,
    share_percent: u64,
) -> Vec<TelemetryIngestWalRefusedProjectSnapshot> {
    let Some(entries) = row.get("walProjects").and_then(Value::as_array) else {
        return Vec::new();
    };
    if share_percent == 0 {
        return Vec::new();
    }
    entries
        .iter()
        .take(TELEMETRY_INGEST_WAL_REFUSALS_MAX_PROJECTS)
        .filter_map(|entry| {
            let entry = entry.as_object()?;
            let project_id = entry
                .get("projectId")
                .and_then(Value::as_str)
                .filter(|id| is_project_id(id))?;
            let share = entry
                .get("sharePercent")
                .and_then(Value::as_f64)
                .filter(|share| share.is_finite() && *share >= 0.0)?;
            Some(TelemetryIngestWalRefusedProjectSnapshot {
                project_id: project_id.to_ascii_lowercase(),
                share_percent: (share.round() as u64).min(100),
            })
        })
        .collect()
}

/// A snapshot as a process wrote it, read strictly (`parseSnapshot`):
/// anything else - a value in another shape, or not JSON - is none. A refusal
/// in it that cannot be read is left out. This release's own fields may be
/// missing, as from a Node release's process: it refuses none of those.
pub fn parse_snapshot(raw: &str) -> Option<TelemetryIngestRefusalsSnapshot> {
    let row: Value = serde_json::from_str(raw).ok()?;
    let row = row.as_object()?;
    let process = row.get("process").and_then(Value::as_str)?;
    let read_at = row.get("readAt").and_then(Value::as_f64)?;
    if process.trim().is_empty()
        || process.chars().count() > MAX_PROCESS_NAME_LENGTH
        || !read_at.is_finite()
    {
        return None;
    }
    let project_queue_limit = whole_count(row.get("projectQueueLimit"))?;
    let valkey_memory_limit_percent = whole_count(row.get("valkeyMemoryLimitPercent"))?;
    let is_refusing_all = row.get("isRefusingAll").and_then(Value::as_bool)?;
    let projects = row
        .get("projects")
        .and_then(Value::as_array)?
        .iter()
        .take(TELEMETRY_INGEST_REFUSALS_MAX_PROJECTS)
        .filter_map(|entry| {
            let entry = entry.as_object()?;
            let project_id = entry
                .get("projectId")
                .and_then(Value::as_str)
                .filter(|id| is_project_id(id))?;
            let signal = entry
                .get("signal")
                .and_then(Value::as_str)
                .filter(|signal| TELEMETRY_INGEST_REFUSAL_SIGNALS.contains(signal))?;
            let batches = entry
                .get("estimatedQueuedBatches")
                .and_then(Value::as_f64)
                .filter(|batches| batches.is_finite() && *batches >= 0.0)?;
            Some(TelemetryIngestRefusedProjectSnapshot {
                project_id: project_id.to_ascii_lowercase(),
                signal: signal.to_string(),
                estimated_queued_batches: batches.round() as u64,
            })
        })
        .collect();
    let wal_high_water_percent = percent(row.get("walHighWaterPercent"));
    let wal_project_share_percent = percent(row.get("walProjectSharePercent"));
    Some(TelemetryIngestRefusalsSnapshot {
        process: process.to_string(),
        write: TelemetryIngestRefusalsWrite {
            read_at: read_at as i64,
            project_queue_limit,
            valkey_memory_limit_percent,
            is_refusing_all,
            used_memory_in_bytes: bytes(row.get("usedMemoryInBytes")),
            max_memory_in_bytes: bytes(row.get("maxMemoryInBytes")),
            is_queue_valkey_separate: row.get("isQueueValkeySeparate") == Some(&Value::Bool(true)),
            projects,
            wal_high_water_percent,
            wal_release_percent: percent(row.get("walReleasePercent")),
            wal_project_share_percent,
            // A refusal for the buffer is read with the line it is past.
            is_refusing_all_for_wal: row.get("isRefusingAllForWal") == Some(&Value::Bool(true))
                && wal_high_water_percent > 0,
            wal_used_bytes: bytes(row.get("walUsedBytes")),
            wal_max_bytes: bytes(row.get("walMaxBytes")),
            wal_projects: wal_projects(row, wal_project_share_percent),
            is_refusing_all_for_clickhouse: row.get("isRefusingAllForClickhouse")
                == Some(&Value::Bool(true)),
        },
    })
}

/// Where the processes write what they refuse: the Node release's keys, or a
/// test's own under a prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryRefusalsKeys {
    /// Each process's snapshot is at this, then its name.
    pub process_prefix: String,
    /// The set of the processes that wrote one.
    pub index: String,
}

impl Default for TelemetryRefusalsKeys {
    fn default() -> Self {
        Self {
            process_prefix: TELEMETRY_INGEST_REFUSALS_KEY_PREFIX.to_string(),
            index: TELEMETRY_INGEST_REFUSALS_INDEX_KEY.to_string(),
        }
    }
}

impl TelemetryRefusalsKeys {
    /// The Node release's keys, each after `prefix`: a test's own.
    pub fn prefixed(prefix: &str) -> Self {
        let keys = Self::default();
        Self {
            process_prefix: format!("{prefix}{}", keys.process_prefix),
            index: format!("{prefix}{}", keys.index),
        }
    }

    fn of_process(&self, process: &str) -> String {
        format!("{}{process}", self.process_prefix)
    }
}

/// This process's name, as a snapshot names it: its host name and process
/// id (Node's `${os.hostname()}:${process.pid}`).
pub fn this_process_name() -> String {
    format!(
        "{}:{}",
        crate::fleet_processes::machine_hostname(),
        std::process::id()
    )
}

/// What each process that takes telemetry refuses, where OneUptime Health
/// reads it (`TelemetryIngestRefusalsFleet`).
#[derive(Debug)]
pub struct TelemetryIngestRefusalsFleet {
    valkey: Arc<ValkeyCacheBackend>,
    process: String,
    keys: TelemetryRefusalsKeys,
    /// Whether this process's snapshot may be in Valkey: it took nothing
    /// back since it last wrote.
    has_written: AtomicBool,
}

impl TelemetryIngestRefusalsFleet {
    /// The fleet in `valkey`, as this process writes and reads it.
    pub fn new(valkey: Arc<ValkeyCacheBackend>) -> Self {
        Self {
            valkey,
            process: this_process_name(),
            keys: TelemetryRefusalsKeys::default(),
            has_written: AtomicBool::new(false),
        }
    }

    /// Under keys of its own: a test's.
    pub fn with_keys(mut self, keys: TelemetryRefusalsKeys) -> Self {
        self.keys = keys;
        self
    }

    /// As another process, named `process`: a test's.
    pub fn with_process_name(mut self, process: &str) -> Self {
        self.process = process.to_string();
        self
    }

    /// This process's name in the fleet.
    pub fn process_name(&self) -> &str {
        &self.process
    }

    /// After each read of the queue: what this process refuses, written
    /// while it refuses anything, and taken back once it refuses nothing.
    /// Never fails: what is not written now is written at the next read, and
    /// what is not taken back is gone within the minute (`publish`).
    pub async fn publish(&self, write: &TelemetryIngestRefusalsWrite) {
        let is_refusing = write.is_refusing_anything();
        if !is_refusing && !self.has_written.load(Ordering::SeqCst) {
            return;
        }
        let key = self.keys.of_process(&self.process);
        let written: Result<(), CacheError> = async {
            if is_refusing {
                let value = serde_json::to_string(&Written {
                    write,
                    process: &self.process,
                })
                .map_err(|err| CacheError::Backend(err.to_string()))?;
                self.valkey
                    .set(&key, value, TELEMETRY_INGEST_REFUSALS_TTL)
                    .await?;
                self.has_written.store(true, Ordering::SeqCst);
                self.valkey
                    .set_add_with_expiry(&self.keys.index, &self.process, INDEX_TTL)
                    .await?;
                return Ok(());
            }
            self.valkey.delete(&key).await?;
            self.has_written.store(false, Ordering::SeqCst);
            self.valkey
                .set_remove(&self.keys.index, std::slice::from_ref(&self.process))
                .await
        }
        .await;
        if let Err(err) = written {
            tracing::debug!(
                error = %err,
                "Could not write what this process refuses of telemetry; it is written at its next read of the queue."
            );
        }
    }

    /// What every process that refuses anything wrote in the last minute,
    /// each read strictly (`readSnapshots`). The names of processes whose
    /// snapshot Valkey dropped are taken out of the set as they are found.
    pub async fn read_snapshots(&self) -> Result<Vec<TelemetryIngestRefusalsSnapshot>, CacheError> {
        let processes = self.valkey.set_members(&self.keys.index).await?;
        if processes.is_empty() {
            return Ok(Vec::new());
        }
        let keys: Vec<String> = processes
            .iter()
            .map(|process| self.keys.of_process(process))
            .collect();
        let values = self.valkey.get_many(&keys).await?;
        let mut snapshots = Vec::new();
        let mut dropped = Vec::new();
        for (index, process) in processes.into_iter().enumerate() {
            match values.get(index).cloned().flatten() {
                None => dropped.push(process),
                Some(raw) => {
                    if let Some(snapshot) = parse_snapshot(&raw)
                        .filter(|snapshot| snapshot.write.is_refusing_anything())
                    {
                        snapshots.push(snapshot);
                    }
                }
            }
        }
        if let Err(err) = self.valkey.set_remove(&self.keys.index, &dropped).await {
            // Taken out at the next read.
            tracing::debug!(error = %err, "Could not forget the processes whose refusals Valkey dropped.");
        }
        Ok(snapshots)
    }
}

/// Every project's bulk telemetry refused, with the Valkey memory it is
/// refused for (`TelemetryIngestRefusingAll`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryIngestRefusingAll {
    pub used_memory_in_bytes: Option<u64>,
    pub max_memory_in_bytes: Option<u64>,
    pub valkey_memory_limit_percent: u64,
    pub is_queue_valkey_separate: bool,
}

/// One project's signal refused, whichever processes refuse it
/// (`TelemetryIngestRefusedProject`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryIngestRefusedProject {
    pub project_id: String,
    /// Its name, when PostgreSQL could say.
    pub project_name: Option<String>,
    pub signal: String,
    /// The most any process estimates.
    pub estimated_queued_batches: u64,
    /// The limit it is over, as the process that refuses it has it.
    pub project_queue_limit: u64,
}

/// Every project's bulk telemetry refused on the processes whose telemetry
/// buffer on disk is nearly full, with the fullest of those buffers
/// (`TelemetryIngestRefusingAllForWal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryIngestRefusingAllForWal {
    /// The hosts those processes run on, each once, in order.
    pub hosts: Vec<String>,
    /// What the fullest buffer holds and may hold, in bytes.
    pub used_bytes: Option<u64>,
    pub max_bytes: Option<u64>,
    /// The share from which its process refuses telemetry, and the share
    /// under which it takes it again.
    pub high_water_percent: u64,
    pub release_percent: u64,
}

/// One project refused for holding most of a process's half-full telemetry
/// buffer, whichever processes refuse it (`TelemetryIngestWalRefusedProject`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryIngestWalRefusedProject {
    pub project_id: String,
    /// Its name, when PostgreSQL could say.
    pub project_name: Option<String>,
    /// The most of any process's buffer it holds, in whole percent.
    pub share_percent: u64,
    /// The share from which it is refused, as that process has it.
    pub share_limit_percent: u64,
}

/// What OneUptime Health reads (`TelemetryIngestRefusals`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryIngestRefusals {
    /// `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, as the process that
    /// reads this has it: every process reads the same settings.
    pub valkey_memory_limit_percent: u64,
    /// False when what the processes wrote could not be read: then none of
    /// the refusals below says anything.
    pub is_read: bool,
    pub refusing_all: Option<TelemetryIngestRefusingAll>,
    /// Each project and signal refused, the most waiting first.
    pub projects: Vec<TelemetryIngestRefusedProject>,
    /// Every project's refused for a buffer that is nearly full.
    pub refusing_all_for_wal: Option<TelemetryIngestRefusingAllForWal>,
    /// Each project refused for holding most of a buffer, the largest share first.
    pub wal_projects: Vec<TelemetryIngestWalRefusedProject>,
    /// Every project's refused while ClickHouse refuses inserts.
    pub is_refusing_all_for_clickhouse: bool,
}

impl TelemetryIngestRefusals {
    /// What could not be read: the limit, and nothing said of the processes (`unread`).
    pub fn unread(valkey_memory_limit_percent: u64) -> Self {
        Self {
            valkey_memory_limit_percent,
            is_read: false,
            refusing_all: None,
            projects: Vec::new(),
            refusing_all_for_wal: None,
            wal_projects: Vec::new(),
            is_refusing_all_for_clickhouse: false,
        }
    }
}

/// The host a process runs on, from its name: `<host>:<process id>`.
fn host_of(process: &str) -> &str {
    process.rsplit_once(':').map_or(process, |(host, _)| host)
}

/// How full a buffer is, as a share of what it may hold; 0 when that is not known.
fn wal_share(write: &TelemetryIngestRefusalsWrite) -> f64 {
    match (write.wal_used_bytes, write.wal_max_bytes) {
        (Some(used), Some(max)) if max > 0 => used as f64 / max as f64,
        _ => 0.0,
    }
}

/// Every process's snapshot added up (`merge`): every project refused while
/// any process refuses everyone's, and each project's signal once, with the
/// most any process estimates waiting, the most waiting first. Likewise for
/// the buffers: every host whose process refuses everyone's for its buffer,
/// with the fullest buffer, and each project refused for holding most of
/// one once, with the largest share any process says.
pub fn merge(
    snapshots: &[TelemetryIngestRefusalsSnapshot],
    valkey_memory_limit_percent: u64,
) -> TelemetryIngestRefusals {
    let mut refusing_all: Option<TelemetryIngestRefusingAll> = None;
    let mut refusing_all_share = -1.0_f64;
    let mut projects: HashMap<(String, String), TelemetryIngestRefusedProject> = HashMap::new();
    let mut wal_hosts: Vec<String> = Vec::new();
    let mut fullest_wal: Option<(f64, &TelemetryIngestRefusalsWrite)> = None;
    let mut wal_projects: HashMap<String, TelemetryIngestWalRefusedProject> = HashMap::new();
    let mut is_refusing_all_for_clickhouse = false;
    for snapshot in snapshots {
        let write = &snapshot.write;
        is_refusing_all_for_clickhouse |= write.is_refusing_all_for_clickhouse;
        if write.is_refusing_all_for_wal {
            let host = host_of(&snapshot.process).to_string();
            if !wal_hosts.contains(&host) {
                wal_hosts.push(host);
            }
            let share = wal_share(write);
            if fullest_wal.is_none_or(|(fullest, _)| share > fullest) {
                fullest_wal = Some((share, write));
            }
        }
        for project in &write.wal_projects {
            let is_more = wal_projects
                .get(&project.project_id)
                .is_none_or(|existing| project.share_percent > existing.share_percent);
            if is_more {
                wal_projects.insert(
                    project.project_id.clone(),
                    TelemetryIngestWalRefusedProject {
                        project_id: project.project_id.clone(),
                        project_name: None,
                        share_percent: project.share_percent,
                        share_limit_percent: write.wal_project_share_percent,
                    },
                );
            }
        }
        if write.is_refusing_all {
            // The fullest reading of the Valkey any process refuses by.
            let share = match (write.used_memory_in_bytes, write.max_memory_in_bytes) {
                (Some(used), Some(max)) if max > 0 => used as f64 / max as f64,
                _ => 0.0,
            };
            if share > refusing_all_share {
                refusing_all_share = share;
                refusing_all = Some(TelemetryIngestRefusingAll {
                    used_memory_in_bytes: write.used_memory_in_bytes,
                    max_memory_in_bytes: write.max_memory_in_bytes,
                    valkey_memory_limit_percent: write.valkey_memory_limit_percent,
                    is_queue_valkey_separate: write.is_queue_valkey_separate,
                });
            }
        }
        for project in &write.projects {
            let key = (project.project_id.clone(), project.signal.clone());
            let is_more = projects.get(&key).is_none_or(|existing| {
                project.estimated_queued_batches > existing.estimated_queued_batches
            });
            if is_more {
                projects.insert(
                    key,
                    TelemetryIngestRefusedProject {
                        project_id: project.project_id.clone(),
                        project_name: None,
                        signal: project.signal.clone(),
                        estimated_queued_batches: project.estimated_queued_batches,
                        project_queue_limit: write.project_queue_limit,
                    },
                );
            }
        }
    }
    let mut projects: Vec<TelemetryIngestRefusedProject> = projects.into_values().collect();
    projects.sort_by(|left, right| {
        right
            .estimated_queued_batches
            .cmp(&left.estimated_queued_batches)
            .then_with(|| left.project_id.cmp(&right.project_id))
            .then_with(|| left.signal.cmp(&right.signal))
    });
    wal_hosts.sort();
    let refusing_all_for_wal = fullest_wal.map(|(_, write)| TelemetryIngestRefusingAllForWal {
        hosts: wal_hosts,
        used_bytes: write.wal_used_bytes,
        max_bytes: write.wal_max_bytes,
        high_water_percent: write.wal_high_water_percent,
        release_percent: write.wal_release_percent,
    });
    let mut wal_projects: Vec<TelemetryIngestWalRefusedProject> =
        wal_projects.into_values().collect();
    wal_projects.sort_by(|left, right| {
        right
            .share_percent
            .cmp(&left.share_percent)
            .then_with(|| left.project_id.cmp(&right.project_id))
    });
    TelemetryIngestRefusals {
        valkey_memory_limit_percent,
        is_read: true,
        refusing_all,
        projects,
        refusing_all_for_wal,
        wal_projects,
        is_refusing_all_for_clickhouse,
    }
}

/// Each project's name by its id, for `project_ids`: as the master admin
/// sees them (`readProjectNames`). A deleted project has none.
async fn read_project_names(
    pool: &PgPool,
    project_ids: &[String],
) -> Result<HashMap<String, String>, sqlx::Error> {
    let ids: Vec<Uuid> = project_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "Project" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, name)| {
            let name = name?.trim().to_string();
            (!name.is_empty()).then(|| (id.to_string().to_ascii_lowercase(), name))
        })
        .collect())
}

/// What OneUptime refuses of the telemetry sent to it now
/// (`readTelemetryIngestRefusals`): what every process that takes telemetry
/// wrote, added up, with each refused project's name from PostgreSQL. What
/// the processes wrote that cannot be read is the error, never "nothing is
/// refused" ([`TelemetryIngestRefusals::unread`] then). A name that cannot be
/// read leaves the project named by its id.
pub async fn read_telemetry_ingest_refusals(
    fleet: &TelemetryIngestRefusalsFleet,
    pool: Option<&PgPool>,
    valkey_memory_limit_percent: u64,
) -> Result<TelemetryIngestRefusals, CacheError> {
    let snapshots = fleet.read_snapshots().await.inspect_err(|err| {
        tracing::error!(
            error = %err,
            "AdminHealth: could not read what the processes that take telemetry refuse, so it is not checked."
        );
    })?;
    let mut refusals = merge(&snapshots, valkey_memory_limit_percent);
    let mut project_ids: Vec<String> = Vec::new();
    let refused_ids = refusals
        .projects
        .iter()
        .map(|project| &project.project_id)
        .chain(refusals.wal_projects.iter().map(|project| &project.project_id));
    for project_id in refused_ids {
        if !project_ids.contains(project_id) && project_ids.len() < MAX_PROJECT_NAMES {
            project_ids.push(project_id.clone());
        }
    }
    let (Some(pool), false) = (pool, project_ids.is_empty()) else {
        return Ok(refusals);
    };
    let names = read_project_names(pool, &project_ids)
        .await
        .unwrap_or_else(|err| {
            tracing::error!(
                error = %err,
                "AdminHealth: could not read the names of the projects whose telemetry is refused; they are named by their ids."
            );
            HashMap::new()
        });
    for project in &mut refusals.projects {
        project.project_name = names.get(&project.project_id).cloned();
    }
    for project in &mut refusals.wal_projects {
        project.project_name = names.get(&project.project_id).cloned();
    }
    Ok(refusals)
}

/// Health's own reading of the memory of the Valkey that holds the queue
/// (`TelemetryQueueValkeyMemory`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TelemetryQueueValkeyMemory {
    pub used_memory_in_bytes: Option<u64>,
    pub max_memory_in_bytes: Option<u64>,
}

/// How full Valkey is, in percent of its `maxmemory`, or a telemetry buffer,
/// in percent of what it may hold; none without either (`getMemoryPercent`).
fn memory_percent(used: Option<u64>, max: Option<u64>) -> Option<f64> {
    match (used, max) {
        (Some(used), Some(max)) if max > 0 => Some(used as f64 * 100.0 / max as f64),
        _ => None,
    }
}

/// Every project's telemetry refused, and why (`TelemetryRefusedAllVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryRefusedAllVerdict {
    /// "Valkey", or "Queue Valkey" when a separate one holds the queue.
    pub instance: &'static str,
    /// How full it is, in whole percent of its `maxmemory`.
    pub percent: u64,
    /// The line it is past.
    pub limit_percent: u64,
}

/// Whether every project's bulk telemetry is refused (`getRefusingAll`): a
/// process says it refuses it, or Health's own reading of Valkey is at the
/// line, as the processes decide it - then the next telemetry to arrive is
/// refused. None otherwise, and while the line is off (0).
pub fn refusing_all(
    refusals: Option<&TelemetryIngestRefusals>,
    own: Option<TelemetryQueueValkeyMemory>,
    is_queue_valkey_separate: bool,
) -> Option<TelemetryRefusedAllVerdict> {
    let refusals = refusals?;
    let instance_of = |is_separate: bool| {
        if is_separate {
            QUEUE_VALKEY_NAME
        } else {
            VALKEY_NAME
        }
    };
    let own = own.unwrap_or_default();
    let own_percent = memory_percent(own.used_memory_in_bytes, own.max_memory_in_bytes);
    // What the processes say first: it is what they refuse by.
    if let (true, Some(said)) = (refusals.is_read, refusals.refusing_all.as_ref()) {
        let limit_percent = if said.valkey_memory_limit_percent > 0 {
            said.valkey_memory_limit_percent
        } else {
            refusals.valkey_memory_limit_percent
        };
        let percent = memory_percent(said.used_memory_in_bytes, said.max_memory_in_bytes)
            .or(own_percent)
            // A process refuses only past the line, so it is at least that full.
            .unwrap_or(limit_percent as f64);
        return Some(TelemetryRefusedAllVerdict {
            instance: instance_of(said.is_queue_valkey_separate),
            percent: percent.floor() as u64,
            limit_percent,
        });
    }
    let limit_percent = refusals.valkey_memory_limit_percent;
    let is_at_line = match (own.used_memory_in_bytes, own.max_memory_in_bytes) {
        (Some(used), Some(max)) if limit_percent > 0 && max > 0 => {
            u128::from(used) * 100 >= u128::from(max) * u128::from(limit_percent)
        }
        _ => false,
    };
    match (own_percent, is_at_line) {
        (Some(percent), true) => Some(TelemetryRefusedAllVerdict {
            instance: instance_of(is_queue_valkey_separate),
            percent: percent.floor() as u64,
            limit_percent,
        }),
        _ => None,
    }
}

/// The refused projects' signals to name one finding each, and how many more
/// projects are refused (`getListedProjects`): every refused signal of the
/// projects with the most waiting.
pub fn listed_projects(
    refusals: &TelemetryIngestRefusals,
) -> (Vec<&TelemetryIngestRefusedProject>, usize) {
    let mut project_ids: Vec<&str> = Vec::new();
    // `projects` is the most waiting first, so each project's first is its most.
    for project in &refusals.projects {
        if !project_ids.contains(&project.project_id.as_str()) {
            project_ids.push(&project.project_id);
        }
    }
    let listed_ids: Vec<&str> = project_ids
        .iter()
        .take(TELEMETRY_REFUSED_LISTED_PROJECTS)
        .copied()
        .collect();
    let listed = refusals
        .projects
        .iter()
        .filter(|project| listed_ids.contains(&project.project_id.as_str()))
        .collect();
    (listed, project_ids.len() - listed_ids.len())
}

/// Every project's telemetry refused for a buffer that is nearly full, as a
/// finding says it (`TelemetryRefusedBufferVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryRefusedBufferVerdict {
    /// The hosts whose processes refuse it, at most [`HOSTS_NAMED_AT_MOST`]
    /// and how many more: "app-0, app-1".
    pub hosts: String,
    /// How full the fullest buffer is, in whole percent of what it may hold.
    pub percent: u64,
    /// The share from which a process refuses telemetry, and the share under
    /// which it takes it again.
    pub limit_percent: u64,
    pub release_percent: u64,
}

/// Hosts as a finding names them: in order, at most [`HOSTS_NAMED_AT_MOST`],
/// and how many more, as the processes' findings name theirs.
fn describe_hosts(hosts: &[String]) -> String {
    let mut named: Vec<String> = hosts.iter().take(HOSTS_NAMED_AT_MOST).cloned().collect();
    if hosts.len() > HOSTS_NAMED_AT_MOST {
        named.push(format!("+{}", hosts.len() - HOSTS_NAMED_AT_MOST));
    }
    named.join(", ")
}

/// Whether every project's bulk telemetry is refused for a buffer that is
/// nearly full, as the processes say (`getRefusingAllForBuffer`). A process
/// takes telemetry again only once its buffer is under the release share,
/// so it can refuse while its buffer is under the line: both are said. A
/// process that wrote no release share takes telemetry again under the line,
/// and one that wrote no reading of its buffer is at least as full as the
/// share it takes telemetry again under. What the buffer holds in memory too
/// may take it past what it may hold on disk: never more than 100% is said.
pub fn refusing_all_for_buffer(
    refusals: &TelemetryIngestRefusals,
) -> Option<TelemetryRefusedBufferVerdict> {
    if !refusals.is_read {
        return None;
    }
    let wal = refusals.refusing_all_for_wal.as_ref()?;
    let limit_percent = wal.high_water_percent;
    let release_percent = if wal.release_percent > 0 && wal.release_percent <= limit_percent {
        wal.release_percent
    } else {
        limit_percent
    };
    let percent = memory_percent(wal.used_bytes, wal.max_bytes)
        // What the buffer holds in memory too may take it past what it may hold on disk.
        .map_or(release_percent, |percent| (percent.floor() as u64).min(100));
    Some(TelemetryRefusedBufferVerdict {
        hosts: describe_hosts(&wal.hosts),
        percent,
        limit_percent,
        release_percent,
    })
}

/// The projects refused for holding most of a buffer to name one finding
/// each, the largest share first, and how many more are refused
/// (`getListedBufferProjects`).
pub fn listed_wal_projects(
    refusals: &TelemetryIngestRefusals,
) -> (Vec<&TelemetryIngestWalRefusedProject>, usize) {
    let listed: Vec<&TelemetryIngestWalRefusedProject> = refusals
        .wal_projects
        .iter()
        .take(TELEMETRY_REFUSED_LISTED_PROJECTS)
        .collect();
    let more = refusals.wal_projects.len() - listed.len();
    (listed, more)
}

/// The telemetry OneUptime refuses now (`telemetryRefusedFindings`). Every
/// project's, while Valkey is at the line: to fix. Then each refused
/// project's signal, worth a look, naming the project, the signal, about how
/// many of its batches wait and the limit, for the projects with the most
/// waiting, and one more counting the rest. Every project's while ClickHouse
/// refuses inserts, or on the processes whose buffer on disk is nearly full:
/// to fix. Each project refused for holding most of a buffer, worth a look,
/// naming its share and the share it is refused from, and one more counting
/// those past the named. `refusals` is none when it could not be read in
/// time; what could not be read is said, never "nothing refused".
/// `is_valkey_reachable`: while Valkey does not answer its own finding says
/// why.
pub fn telemetry_refused_findings(
    refusals: Option<&TelemetryIngestRefusals>,
    own: Option<TelemetryQueueValkeyMemory>,
    is_valkey_reachable: bool,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let mut findings = Vec::new();
    let all = refusing_all(refusals, own, false);
    if let Some(all) = &all {
        findings.push(
            finding(
                TELEMETRY_REFUSED_ALL,
                InstallationHealthLevel::Fix,
                install_kind,
            )
            .value("instance", all.instance)
            .value("percent", all.percent.to_string())
            .value("limit", all.limit_percent.to_string())
            .admin_path(catalogue.admin_path("redis"))
            .build(),
        );
    }
    let Some(refusals) = refusals.filter(|refusals| refusals.is_read) else {
        // While every project's telemetry is refused, one project's adds nothing.
        if is_valkey_reachable && all.is_none() {
            findings.push(
                finding(
                    TELEMETRY_REFUSED_UNCHECKED,
                    InstallationHealthLevel::Warn,
                    install_kind,
                )
                .build(),
            );
        }
        return findings;
    };
    if refusals.is_refusing_all_for_clickhouse {
        findings.push(
            finding(
                TELEMETRY_REFUSED_CLICKHOUSE,
                InstallationHealthLevel::Fix,
                install_kind,
            )
            .admin_path(catalogue.admin_path("clickhouse"))
            .build(),
        );
    }
    if let Some(buffer) = refusing_all_for_buffer(refusals) {
        findings.push(
            finding(
                TELEMETRY_REFUSED_BUFFER,
                InstallationHealthLevel::Fix,
                install_kind,
            )
            .value("hosts", buffer.hosts)
            .value("percent", buffer.percent.to_string())
            .value("limit", buffer.limit_percent.to_string())
            .value("release", buffer.release_percent.to_string())
            .admin_path(catalogue.admin_path("clickhouse"))
            .build(),
        );
    }
    let (listed, more_projects) = listed_projects(refusals);
    for project in listed {
        let mut found = finding(
            TELEMETRY_REFUSED_PROJECT,
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .value(
            "project",
            project
                .project_name
                .clone()
                .unwrap_or_else(|| project.project_id.clone()),
        )
        .plural(
            "batches",
            catalogue.plural(
                &format!("telemetryRefusedBatches.{}", project.signal),
                project.estimated_queued_batches,
            ),
        )
        .plural(
            "limit",
            catalogue.plural("telemetryRefusedLimit", project.project_queue_limit),
        )
        .admin_path(&telemetry_refused_project_path(&project.project_id))
        .build();
        found.id = format!(
            "{TELEMETRY_REFUSED_PROJECT}-{}-{}",
            project.project_id, project.signal
        );
        findings.push(found);
    }
    if more_projects > 0 {
        findings.push(
            finding(
                TELEMETRY_REFUSED_MORE_PROJECTS,
                InstallationHealthLevel::Warn,
                install_kind,
            )
            .plural(
                "projects",
                catalogue.plural("telemetryRefusedMoreProjects", more_projects as u64),
            )
            .admin_path(TELEMETRY_REFUSED_PROJECTS_PATH)
            .build(),
        );
    }
    let (listed_wal, more_wal_projects) = listed_wal_projects(refusals);
    for project in listed_wal {
        let mut found = finding(
            TELEMETRY_REFUSED_BUFFER_PROJECT,
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .value(
            "project",
            project
                .project_name
                .clone()
                .unwrap_or_else(|| project.project_id.clone()),
        )
        .value("share", project.share_percent.to_string())
        .value("limit", project.share_limit_percent.to_string())
        .admin_path(&telemetry_refused_project_path(&project.project_id))
        .build();
        found.id = format!("{TELEMETRY_REFUSED_BUFFER_PROJECT}-{}", project.project_id);
        findings.push(found);
    }
    if more_wal_projects > 0 {
        findings.push(
            finding(
                TELEMETRY_REFUSED_BUFFER_MORE_PROJECTS,
                InstallationHealthLevel::Warn,
                install_kind,
            )
            .plural(
                "projects",
                catalogue.plural("telemetryRefusedMoreProjects", more_wal_projects as u64),
            )
            .admin_path(TELEMETRY_REFUSED_PROJECTS_PATH)
            .build(),
        );
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(projects: &[(&str, &str, u64)]) -> TelemetryIngestRefusalsWrite {
        TelemetryIngestRefusalsWrite {
            read_at: 1_700_000_000_000,
            project_queue_limit: 10_000,
            valkey_memory_limit_percent: 85,
            is_refusing_all: false,
            used_memory_in_bytes: Some(100),
            max_memory_in_bytes: Some(1000),
            is_queue_valkey_separate: false,
            projects: projects
                .iter()
                .map(
                    |(id, signal, batches)| TelemetryIngestRefusedProjectSnapshot {
                        project_id: (*id).to_string(),
                        signal: (*signal).to_string(),
                        estimated_queued_batches: *batches,
                    },
                )
                .collect(),
            ..TelemetryIngestRefusalsWrite::default()
        }
    }

    const PROJECT_A: &str = "0f6f5a0e-6f1d-4c8e-9a3c-1b2d3e4f5a6b";
    const PROJECT_B: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";

    #[test]
    fn a_snapshot_is_written_in_the_node_releases_shape_and_read_back() {
        let written = write(&[(PROJECT_A, "logs", 12_000)]);
        let raw = serde_json::to_string(&Written {
            write: &written,
            process: "app-0:7",
        })
        .unwrap_or_default();
        let value: Value = serde_json::from_str(&raw).unwrap_or_default();
        assert_eq!(value["process"], "app-0:7");
        assert_eq!(value["readAt"], 1_700_000_000_000_i64);
        assert_eq!(value["projectQueueLimit"], 10_000);
        assert_eq!(value["valkeyMemoryLimitPercent"], 85);
        assert_eq!(value["isRefusingAll"], false);
        assert_eq!(value["usedMemoryInBytes"], 100);
        assert_eq!(value["maxMemoryInBytes"], 1000);
        assert_eq!(value["isQueueValkeySeparate"], false);
        assert_eq!(value["projects"][0]["projectId"], PROJECT_A);
        assert_eq!(value["projects"][0]["signal"], "logs");
        assert_eq!(value["projects"][0]["estimatedQueuedBatches"], 12_000);
        assert_eq!(
            parse_snapshot(&raw),
            Some(TelemetryIngestRefusalsSnapshot {
                process: "app-0:7".to_string(),
                write: written,
            })
        );
    }

    #[test]
    fn a_snapshot_is_read_strictly() -> Result<(), String> {
        assert_eq!(parse_snapshot("not json"), None);
        assert_eq!(parse_snapshot("[]"), None);
        assert_eq!(parse_snapshot(r#"{"process":"p"}"#), None);
        let node = format!(
            r#"{{"process":"pod-1:42","readAt":1.5e12,"projectQueueLimit":10000.0,"valkeyMemoryLimitPercent":85,"isRefusingAll":true,"usedMemoryInBytes":900.0,"maxMemoryInBytes":null,"projects":[{{"projectId":"{}","signal":"session-replay","estimatedQueuedBatches":11999.6}},{{"projectId":"nope","signal":"logs","estimatedQueuedBatches":1}},{{"projectId":"{PROJECT_B}","signal":"spans","estimatedQueuedBatches":1}}]}}"#,
            PROJECT_A.to_ascii_uppercase()
        );
        let parsed = parse_snapshot(&node).ok_or("a Node release's snapshot is read")?;
        assert_eq!(parsed.process, "pod-1:42");
        assert!(parsed.write.is_refusing_all);
        assert_eq!(parsed.write.project_queue_limit, 10_000);
        assert_eq!(parsed.write.used_memory_in_bytes, Some(900));
        assert_eq!(parsed.write.max_memory_in_bytes, None);
        assert!(!parsed.write.is_queue_valkey_separate);
        assert_eq!(
            parsed.write.projects,
            vec![TelemetryIngestRefusedProjectSnapshot {
                project_id: PROJECT_A.to_string(),
                signal: "session-replay".to_string(),
                estimated_queued_batches: 12_000,
            }]
        );
        // A limit that is not a whole count is not a snapshot.
        assert_eq!(
            parse_snapshot(
                r#"{"process":"p","readAt":1,"projectQueueLimit":1.5,"valkeyMemoryLimitPercent":85,"isRefusingAll":false,"projects":[]}"#
            ),
            None
        );
        Ok(())
    }

    fn snapshot(
        process: &str,
        write: TelemetryIngestRefusalsWrite,
    ) -> TelemetryIngestRefusalsSnapshot {
        TelemetryIngestRefusalsSnapshot {
            process: process.to_string(),
            write,
        }
    }

    #[test]
    fn the_processes_refusals_add_up_to_one_each_the_most_waiting_first() {
        let mut full = write(&[(PROJECT_B, "traces", 20_000)]);
        full.is_refusing_all = true;
        full.used_memory_in_bytes = Some(900);
        full.max_memory_in_bytes = Some(1000);
        let mut fuller = write(&[(PROJECT_A, "logs", 11_000)]);
        fuller.is_refusing_all = true;
        fuller.used_memory_in_bytes = Some(950);
        fuller.max_memory_in_bytes = Some(1000);
        let merged = merge(
            &[
                snapshot("a:1", write(&[(PROJECT_A, "logs", 12_000)])),
                snapshot("b:1", full),
                snapshot("c:1", fuller),
            ],
            85,
        );
        assert!(merged.is_read);
        assert_eq!(
            merged.refusing_all.map(|all| all.used_memory_in_bytes),
            Some(Some(950))
        );
        let projects: Vec<(&str, &str, u64)> = merged
            .projects
            .iter()
            .map(|project| {
                (
                    project.project_id.as_str(),
                    project.signal.as_str(),
                    project.estimated_queued_batches,
                )
            })
            .collect();
        assert_eq!(
            projects,
            vec![(PROJECT_B, "traces", 20_000), (PROJECT_A, "logs", 12_000)]
        );
    }

    #[test]
    fn every_projects_telemetry_is_refused_as_a_process_says_or_as_health_reads_valkey() {
        let mut said = merge(&[], 85);
        said.refusing_all = Some(TelemetryIngestRefusingAll {
            used_memory_in_bytes: Some(910),
            max_memory_in_bytes: Some(1000),
            valkey_memory_limit_percent: 85,
            is_queue_valkey_separate: false,
        });
        assert_eq!(
            refusing_all(Some(&said), None, false),
            Some(TelemetryRefusedAllVerdict {
                instance: "Valkey",
                percent: 91,
                limit_percent: 85,
            })
        );
        let none = merge(&[], 85);
        let at_line = TelemetryQueueValkeyMemory {
            used_memory_in_bytes: Some(850),
            max_memory_in_bytes: Some(1000),
        };
        assert_eq!(
            refusing_all(Some(&none), Some(at_line), false).map(|all| all.percent),
            Some(85)
        );
        let below = TelemetryQueueValkeyMemory {
            used_memory_in_bytes: Some(849),
            max_memory_in_bytes: Some(1000),
        };
        assert_eq!(refusing_all(Some(&none), Some(below), false), None);
        // The line off, or nothing read in time: nothing said.
        assert_eq!(
            refusing_all(Some(&merge(&[], 0)), Some(at_line), false),
            None
        );
        assert_eq!(refusing_all(None, Some(at_line), false), None);
        // Unread, Health's own reading still counts.
        let unread = TelemetryIngestRefusals::unread(85);
        assert!(refusing_all(Some(&unread), Some(at_line), false).is_some());
    }

    #[test]
    fn the_findings_name_each_refused_project_and_count_the_rest() {
        let mut projects: Vec<(String, &str, u64)> = (0..12)
            .map(|n| {
                (
                    format!("00000000-0000-4000-8000-{n:012}"),
                    "logs",
                    20_000 - n,
                )
            })
            .collect();
        projects.push((PROJECT_A.to_string(), "metrics", 15_000));
        let snapshots = [snapshot(
            "a:1",
            write(
                &projects
                    .iter()
                    .map(|(id, signal, batches)| (id.as_str(), *signal, *batches))
                    .collect::<Vec<_>>(),
            ),
        )];
        let mut refusals = merge(&snapshots, 85);
        for project in &mut refusals.projects {
            if project.project_id == "00000000-0000-4000-8000-000000000000" {
                project.project_name = Some("Payments".to_string());
            }
        }
        let found =
            telemetry_refused_findings(Some(&refusals), None, true, InstallKind::DockerCompose);
        assert_eq!(found.len(), 11);
        assert_eq!(
            found[0].id,
            "telemetry-refused-project-00000000-0000-4000-8000-000000000000-logs"
        );
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert_eq!(found[0].title, "A project's telemetry refused");
        assert_eq!(
            found[0].sentence,
            "OneUptime is refusing telemetry from Payments: about 20000 batches of logs wait in the telemetry queue, more than the 10000 batches a project may have waiting of one kind (TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT). Only that kind is refused: its senders are told to retry later, and every other project is taken as before."
        );
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some("/admin/projects/00000000-0000-4000-8000-000000000000/ingestion-budgets")
        );
        assert_eq!(
            found[0].guide_path.as_deref(),
            Some("/docs/self-hosted/oneuptime-health#telemetry-refused")
        );
        // Named by its id when its name could not be read.
        assert!(found[1].sentence.starts_with(
            "OneUptime is refusing telemetry from 00000000-0000-4000-8000-000000000001:"
        ));
        let more = &found[10];
        assert_eq!(more.id, "telemetry-refused-more-projects");
        assert_eq!(
            more.sentence,
            "OneUptime is also refusing telemetry from 3 more projects, each because too much of one kind of its telemetry waits in the telemetry queue."
        );
        assert_eq!(more.admin_path.as_deref(), Some("/admin/projects"));
    }

    #[test]
    fn every_projects_refusal_is_to_fix_and_what_could_not_be_read_is_said() {
        let mut refusals = merge(&[], 85);
        refusals.refusing_all = Some(TelemetryIngestRefusingAll {
            used_memory_in_bytes: Some(900),
            max_memory_in_bytes: Some(1000),
            valkey_memory_limit_percent: 85,
            is_queue_valkey_separate: false,
        });
        let found =
            telemetry_refused_findings(Some(&refusals), None, true, InstallKind::Kubernetes);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "telemetry-refused-all");
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert!(found[0].sentence.starts_with(
            "OneUptime is refusing every project's logs, traces, metrics and other telemetry: Valkey is using 90% of its memory, and OneUptime refuses telemetry from 85%"
        ));
        assert_eq!(found[0].admin_path.as_deref(), Some("/admin/health/redis"));

        let unread = TelemetryIngestRefusals::unread(85);
        let found = telemetry_refused_findings(Some(&unread), None, true, InstallKind::Kubernetes);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "telemetry-refused-unchecked");
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        // Not in time: the same. Valkey down: its own finding says why.
        assert_eq!(
            telemetry_refused_findings(None, None, true, InstallKind::Kubernetes)[0].id,
            "telemetry-refused-unchecked"
        );
        assert!(telemetry_refused_findings(None, None, false, InstallKind::Kubernetes).is_empty());
        // Nothing refused: nothing said.
        assert!(telemetry_refused_findings(
            Some(&merge(&[], 85)),
            None,
            true,
            InstallKind::Kubernetes
        )
        .is_empty());
    }

    /// A process that refuses every project's telemetry for its buffer on
    /// disk, which holds `used` of the 1000 bytes it may.
    fn buffer_full(used: u64) -> TelemetryIngestRefusalsWrite {
        TelemetryIngestRefusalsWrite {
            wal_high_water_percent: 85,
            wal_release_percent: 68,
            wal_project_share_percent: 50,
            is_refusing_all_for_wal: true,
            wal_used_bytes: Some(used),
            wal_max_bytes: Some(1000),
            ..write(&[])
        }
    }

    /// A process that refuses these projects, each holding this share of its half-full buffer.
    fn buffer_projects(projects: &[(&str, u64)]) -> TelemetryIngestRefusalsWrite {
        TelemetryIngestRefusalsWrite {
            wal_high_water_percent: 85,
            wal_release_percent: 68,
            wal_project_share_percent: 50,
            wal_used_bytes: Some(600),
            wal_max_bytes: Some(1000),
            wal_projects: projects
                .iter()
                .map(
                    |(project_id, share_percent)| TelemetryIngestWalRefusedProjectSnapshot {
                        project_id: (*project_id).to_string(),
                        share_percent: *share_percent,
                    },
                )
                .collect(),
            ..write(&[])
        }
    }

    fn refusing_for_clickhouse() -> TelemetryIngestRefusalsWrite {
        TelemetryIngestRefusalsWrite {
            is_refusing_all_for_clickhouse: true,
            ..write(&[])
        }
    }

    #[test]
    fn the_buffers_and_clickhouses_refusals_are_written_under_fields_of_their_own_and_read_back() {
        let mut written = buffer_full(910);
        written.wal_projects = buffer_projects(&[(PROJECT_A, 62)]).wal_projects;
        written.is_refusing_all_for_clickhouse = true;
        let raw = serde_json::to_string(&Written {
            write: &written,
            process: "app-0:7",
        })
        .unwrap_or_default();
        let value: Value = serde_json::from_str(&raw).unwrap_or_default();
        // Node's fields say nothing of them, so a Node release's reader sees nothing it would misread.
        assert_eq!(value["isRefusingAll"], false);
        assert_eq!(value["projects"], serde_json::json!([]));
        assert_eq!(value["walHighWaterPercent"], 85);
        assert_eq!(value["walReleasePercent"], 68);
        assert_eq!(value["walProjectSharePercent"], 50);
        assert_eq!(value["isRefusingAllForWal"], true);
        assert_eq!(value["walUsedBytes"], 910);
        assert_eq!(value["walMaxBytes"], 1000);
        assert_eq!(
            value["walProjects"],
            serde_json::json!([{ "projectId": PROJECT_A, "sharePercent": 62 }])
        );
        assert_eq!(value["isRefusingAllForClickhouse"], true);
        assert_eq!(
            parse_snapshot(&raw),
            Some(TelemetryIngestRefusalsSnapshot {
                process: "app-0:7".to_string(),
                write: written,
            })
        );
    }

    #[test]
    fn a_process_that_refuses_only_for_its_buffer_or_for_clickhouse_writes_what() {
        for refusing in [
            buffer_full(900),
            buffer_projects(&[(PROJECT_A, 70)]),
            refusing_for_clickhouse(),
        ] {
            assert!(refusing.is_refusing_anything(), "{refusing:?}");
        }
        assert!(!write(&[]).is_refusing_anything());
    }

    #[test]
    fn a_node_releases_snapshot_without_this_releases_fields_reads_and_refuses_none_of_them(
    ) -> Result<(), String> {
        let node = r#"{"process":"node-app:9","readAt":1765000000000,"projectQueueLimit":10000,"valkeyMemoryLimitPercent":85,"isRefusingAll":true,"usedMemoryInBytes":900,"maxMemoryInBytes":1000,"isQueueValkeySeparate":false,"projects":[]}"#;
        let parsed = parse_snapshot(node).ok_or("a Node release's snapshot is read")?;
        assert!(parsed.write.is_refusing_all);
        assert_eq!(parsed.write.wal_high_water_percent, 0);
        assert!(!parsed.write.is_refusing_all_for_wal);
        assert_eq!(parsed.write.wal_used_bytes, None);
        assert!(parsed.write.wal_projects.is_empty());
        assert!(!parsed.write.is_refusing_all_for_clickhouse);
        let merged = merge(&[parsed], 85);
        assert!(merged.refusing_all.is_some());
        assert_eq!(merged.refusing_all_for_wal, None);
        assert!(merged.wal_projects.is_empty());
        assert!(!merged.is_refusing_all_for_clickhouse);
        Ok(())
    }

    #[test]
    fn this_releases_fields_are_read_strictly_and_what_cannot_be_read_is_left_out(
    ) -> Result<(), String> {
        let read = |fields: &str| {
            parse_snapshot(&format!(
                r#"{{"process":"app-0:7","readAt":1,"projectQueueLimit":10000,"valkeyMemoryLimitPercent":85,"isRefusingAll":false,"projects":[],{fields}}}"#
            ))
            .map(|snapshot| snapshot.write)
            .ok_or_else(|| format!("{fields} is read"))
        };
        // A refusal for the buffer without a line it is past is none.
        assert!(!read(r#""isRefusingAllForWal":true"#)?.is_refusing_all_for_wal);
        assert!(
            !read(r#""isRefusingAllForWal":true,"walHighWaterPercent":85.5"#)?
                .is_refusing_all_for_wal
        );
        assert!(
            !read(r#""isRefusingAllForWal":"yes","walHighWaterPercent":85"#)?
                .is_refusing_all_for_wal
        );
        let full = read(
            r#""isRefusingAllForWal":true,"walHighWaterPercent":185,"walReleasePercent":68,"walUsedBytes":-1,"walMaxBytes":1000.0"#,
        )?;
        assert!(full.is_refusing_all_for_wal);
        assert_eq!(full.wal_high_water_percent, 100);
        assert_eq!(full.wal_release_percent, 68);
        assert_eq!((full.wal_used_bytes, full.wal_max_bytes), (None, Some(1000)));
        // A project that cannot be read is left out; without the share they
        // are refused from, every one is.
        let projects = format!(
            r#""walProjectSharePercent":50,"walProjects":[{{"projectId":"{}","sharePercent":61.6}},{{"projectId":"nope","sharePercent":70}},{{"projectId":"{PROJECT_B}","sharePercent":"most"}},{{"projectId":"{PROJECT_B}","sharePercent":250}}]"#,
            PROJECT_A.to_ascii_uppercase()
        );
        assert_eq!(
            read(&projects)?.wal_projects,
            buffer_projects(&[(PROJECT_A, 62), (PROJECT_B, 100)]).wal_projects
        );
        assert!(read(&projects.replace(r#""walProjectSharePercent":50,"#, ""))?
            .wal_projects
            .is_empty());
        assert!(!read(r#""isRefusingAllForClickhouse":1"#)?.is_refusing_all_for_clickhouse);
        assert!(read(r#""isRefusingAllForClickhouse":true"#)?.is_refusing_all_for_clickhouse);
        Ok(())
    }

    #[test]
    fn the_buffers_add_up_to_their_hosts_with_the_fullest_and_each_project_once(
    ) -> Result<(), String> {
        let merged = merge(
            &[
                snapshot("app-1:7", buffer_full(870)),
                snapshot("app-0:7", buffer_full(990)),
                // Two processes on one host name it once.
                snapshot("app-0:8", buffer_full(900)),
                snapshot(
                    "app-2:7",
                    buffer_projects(&[(PROJECT_A, 55), (PROJECT_B, 50)]),
                ),
                snapshot("app-3:7", buffer_projects(&[(PROJECT_A, 72)])),
                snapshot("app-4:7", refusing_for_clickhouse()),
            ],
            85,
        );
        let wal = merged
            .refusing_all_for_wal
            .clone()
            .ok_or("every project's is refused for the buffers")?;
        assert_eq!(wal.hosts, ["app-0", "app-1"]);
        assert_eq!((wal.used_bytes, wal.max_bytes), (Some(990), Some(1000)));
        assert_eq!((wal.high_water_percent, wal.release_percent), (85, 68));
        let projects: Vec<(&str, u64, u64)> = merged
            .wal_projects
            .iter()
            .map(|project| {
                (
                    project.project_id.as_str(),
                    project.share_percent,
                    project.share_limit_percent,
                )
            })
            .collect();
        assert_eq!(projects, vec![(PROJECT_A, 72, 50), (PROJECT_B, 50, 50)]);
        assert!(merged.is_refusing_all_for_clickhouse);
        // Node's refusals are none of these.
        assert_eq!(merged.refusing_all, None);
        assert!(merged.projects.is_empty());
        Ok(())
    }

    #[test]
    fn a_buffer_nearly_full_is_to_fix_naming_its_hosts_how_full_it_is_and_the_lines() {
        let merged = merge(&[snapshot("app-0:7", buffer_full(910))], 85);
        let found =
            telemetry_refused_findings(Some(&merged), None, true, InstallKind::DockerCompose);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "telemetry-refused-buffer");
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(found[0].title, "Telemetry refused");
        assert_eq!(
            found[0].sentence,
            "OneUptime is refusing every project's logs, traces, metrics and other telemetry on app-0: the buffer on disk there, where telemetry waits to be stored in ClickHouse, is 91% full, and OneUptime refuses telemetry from 85% until it is under 68% again. Senders are told to retry later, so their telemetry arrives late, or never once a sender gives up. Monitors keep checking."
        );
        assert!(found[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("TELEMETRY_FANIN_MAX_PENDING_BYTES in config.env")
                && fix.contains("app.telemetryFanInMaxPendingBytes on Kubernetes")));
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some("/admin/health/clickhouse")
        );
        assert_eq!(
            found[0].guide_path.as_deref(),
            Some("/docs/self-hosted/oneuptime-health#telemetry-buffer-nearly-full")
        );
        // The standalone quickstart's own fix.
        let quickstart = telemetry_refused_findings(
            Some(&merged),
            None,
            true,
            InstallKind::DockerComposeQuickstart,
        );
        assert!(quickstart[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains(".env beside compose.quickstart.yml")
                && !fix.contains("config.env")));

        // Still refusing under the line, until under the release share: both are said.
        let draining = merge(&[snapshot("app-0:7", buffer_full(700))], 85);
        let found = telemetry_refused_findings(Some(&draining), None, true, InstallKind::Kubernetes);
        assert_eq!(found[0].values.get("percent").map(String::as_str), Some("70"));
        assert!(found[0]
            .sentence
            .contains("is 70% full, and OneUptime refuses telemetry from 85% until it is under 68% again"));

        // Five hosts named, the rest counted; with what it holds in memory, never past 100%.
        let many: Vec<TelemetryIngestRefusalsSnapshot> = (0..7)
            .map(|n| snapshot(&format!("app-{n}:1"), buffer_full(1_200)))
            .collect();
        let found = telemetry_refused_findings(
            Some(&merge(&many, 85)),
            None,
            true,
            InstallKind::Kubernetes,
        );
        assert_eq!(
            found[0].values.get("hosts").map(String::as_str),
            Some("app-0, app-1, app-2, app-3, app-4, +2")
        );
        assert_eq!(found[0].values.get("percent").map(String::as_str), Some("100"));

        // A process that wrote no reading of its buffer, nor a release share.
        let mut unread_buffer = buffer_full(0);
        unread_buffer.wal_used_bytes = None;
        unread_buffer.wal_release_percent = 0;
        let found = telemetry_refused_findings(
            Some(&merge(&[snapshot("app-0:7", unread_buffer)], 85)),
            None,
            true,
            InstallKind::Kubernetes,
        );
        assert!(found[0]
            .sentence
            .contains("is 85% full, and OneUptime refuses telemetry from 85% until it is under 85% again"));
    }

    #[test]
    fn each_project_holding_most_of_a_buffer_is_worth_a_look_and_the_rest_are_counted() {
        let mut shares: Vec<(String, u64)> = (0..12)
            .map(|n| (format!("00000000-0000-4000-8000-{n:012}"), 60 + n))
            .collect();
        shares.push((PROJECT_A.to_string(), 99));
        let snapshots: Vec<TelemetryIngestRefusalsSnapshot> = shares
            .iter()
            .enumerate()
            .map(|(n, (project_id, share))| {
                snapshot(
                    &format!("app-{n}:1"),
                    buffer_projects(&[(project_id.as_str(), *share)]),
                )
            })
            .collect();
        let mut refusals = merge(&snapshots, 85);
        for project in &mut refusals.wal_projects {
            if project.project_id == PROJECT_A {
                project.project_name = Some("Payments".to_string());
            }
        }
        let found =
            telemetry_refused_findings(Some(&refusals), None, true, InstallKind::DockerCompose);
        assert_eq!(found.len(), TELEMETRY_REFUSED_LISTED_PROJECTS + 1);
        assert_eq!(
            found[0].id,
            format!("telemetry-refused-buffer-project-{PROJECT_A}")
        );
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert_eq!(found[0].title, "A project's telemetry refused");
        assert_eq!(
            found[0].sentence,
            "OneUptime is refusing telemetry from Payments: it holds 99% of the telemetry waiting in a buffer on disk to be stored in ClickHouse, and once that buffer is half full, OneUptime refuses a project that holds 50% of it or more. Its senders are told to retry later, and every other project is taken as before."
        );
        assert!(found[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.starts_with("Find out why Payments sends so much")));
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some(format!("/admin/projects/{PROJECT_A}/ingestion-budgets").as_str())
        );
        assert_eq!(
            found[0].guide_path.as_deref(),
            Some("/docs/self-hosted/oneuptime-health#telemetry-buffer-nearly-full")
        );
        // Named by its id when its name could not be read, the largest share first.
        assert!(found[1].sentence.starts_with(
            "OneUptime is refusing telemetry from 00000000-0000-4000-8000-000000000011: it holds 71%"
        ));
        let more = &found[TELEMETRY_REFUSED_LISTED_PROJECTS];
        assert_eq!(more.id, "telemetry-refused-buffer-more-projects");
        assert_eq!(more.level, InstallationHealthLevel::Warn);
        assert_eq!(
            more.sentence,
            "OneUptime is also refusing telemetry from 3 more projects, each because it holds most of the telemetry waiting in a buffer on disk to be stored in ClickHouse."
        );
        assert_eq!(more.admin_path.as_deref(), Some("/admin/projects"));
    }

    #[test]
    fn every_projects_refusal_while_clickhouse_refuses_inserts_is_to_fix() {
        let merged = merge(&[snapshot("app-0:7", refusing_for_clickhouse())], 85);
        let found =
            telemetry_refused_findings(Some(&merged), None, true, InstallKind::Kubernetes);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "telemetry-refused-clickhouse");
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(found[0].title, "Telemetry refused");
        assert_eq!(
            found[0].sentence,
            "OneUptime is refusing every project's logs, traces, metrics and other telemetry while ClickHouse refuses its inserts. Senders are told to retry later, so their telemetry arrives late, or never once a sender gives up. Monitors keep checking."
        );
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some("/admin/health/clickhouse")
        );
        assert_eq!(
            found[0].guide_path.as_deref(),
            Some("/docs/self-hosted/oneuptime-health#clickhouse-insert-backpressure")
        );
    }

    #[test]
    fn every_refusal_is_said_together_what_to_fix_first_and_none_while_unread() {
        let mut both = buffer_full(950);
        both.is_refusing_all = true;
        both.used_memory_in_bytes = Some(900);
        both.max_memory_in_bytes = Some(1000);
        both.projects = write(&[(PROJECT_B, "logs", 12_000)]).projects;
        let snapshots = [
            snapshot("app-0:7", both),
            snapshot("app-1:7", buffer_projects(&[(PROJECT_A, 80)])),
            snapshot("app-2:7", refusing_for_clickhouse()),
        ];
        let found = telemetry_refused_findings(
            Some(&merge(&snapshots, 85)),
            None,
            true,
            InstallKind::Kubernetes,
        );
        let ids: Vec<&str> = found.iter().map(|found| found.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "telemetry-refused-all".to_string(),
                "telemetry-refused-clickhouse".to_string(),
                "telemetry-refused-buffer".to_string(),
                format!("telemetry-refused-project-{PROJECT_B}-logs"),
                format!("telemetry-refused-buffer-project-{PROJECT_A}"),
            ]
        );
        // What could not be read says none of them.
        let mut unread = merge(&snapshots, 85);
        unread.is_read = false;
        let found = telemetry_refused_findings(Some(&unread), None, true, InstallKind::Kubernetes);
        assert_eq!(
            found
                .iter()
                .map(|found| found.id.as_str())
                .collect::<Vec<_>>(),
            vec!["telemetry-refused-unchecked"]
        );
    }
}
