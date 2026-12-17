//! Every OneUptime server process, as OneUptime Health sees it (#14998, the
//! Node release's `ProcessHealth.ts`, #12763).
//!
//! Every server process keeps two things in Valkey
//! ([`crate::process_registry`]):
//!
//! - its view, rewritten every [`PROCESS_REPORT_EVERY_MS`]: who it is (its
//!   host, which is its pod or its container, and its `APP_ROLE`), its
//!   release, when it started, its memory against its container's limit, and
//!   its last reports' longest stall ([`ProcessView`]);
//! - a day of boots: each start, with what the boot before it on the same
//!   host last reported, and how a boot ended when it could say so: asked to
//!   stop, crashed, or failed to start, with its first error line
//!   ([`ProcessBootRecord`]). A boot that says nothing and is followed by
//!   another on the same host ended without a clean shutdown: killed, out of
//!   memory, or its node lost.
//!
//! [`fleet`] reads them for Health > Processes: the processes that report
//! now, how each run of the last day ended, and the roles no process reports
//! any more. Restarts are counted per host, never starts per role: a
//! restarted container keeps its container and a restarted pod its name,
//! while a rollout or a scale-out starts new ones. A host's first start, a
//! start with a new release and a restart after a clean stop are no
//! restart, so a rolling upgrade or `docker compose restart` says nothing.
//!
//! The keys and the shapes are the Node release's, so what its processes
//! wrote before an upgrade is read too. Pure: nothing here reads Valkey.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::health_history::iso;

/// How often each process rewrites its view (`PROCESS_REPORT_EVERY_MS`).
pub const PROCESS_REPORT_EVERY_MS: i64 = 10 * 1000;
/// A view rewritten within this runs now: three reports missed and a margin
/// (`PROCESS_FRESH_FOR_MS`).
pub const PROCESS_FRESH_FOR_MS: i64 = 45 * 1000;
/// A view not rewritten for this long is forgotten (`PROCESS_VIEW_KEPT_FOR_MS`).
pub const PROCESS_VIEW_KEPT_FOR_MS: i64 = 60 * 60 * 1000;
/// How long the boots are kept (`PROCESS_BOOTS_KEPT_FOR_MS`).
pub const PROCESS_BOOTS_KEPT_FOR_MS: i64 = 24 * 60 * 60 * 1000;
/// The restarts of a host are counted over this (`PROCESS_RESTARTS_WINDOW_MS`).
pub const PROCESS_RESTARTS_WINDOW_MS: i64 = 60 * 60 * 1000;
/// A process's last reports kept in its view (`PROCESS_SAMPLES_KEPT`).
pub const PROCESS_SAMPLES_KEPT: usize = 3;
/// The longest error line a boot keeps (`PROCESS_ERROR_MAX_LENGTH`).
pub const PROCESS_ERROR_MAX_LENGTH: usize = 300;

/// The settings every server process must share, compared by their keyed
/// fingerprints (`PROCESS_COMPARED_SETTINGS`): each with the roles that read
/// it, or `None` for every role. The two secrets first: what one process
/// encrypts with its `ENCRYPTION_SECRET`, or signs with its
/// `ONEUPTIME_SECRET`, another with a different one cannot read.
pub const PROCESS_COMPARED_SETTINGS: &[(&str, Option<&[&str]>)] = &[
    ("ENCRYPTION_SECRET", None),
    ("ONEUPTIME_SECRET", None),
    ("DATABASE_NAME", None),
    ("CLICKHOUSE_DATABASE", None),
    ("HOST", None),
    ("HTTP_PROTOCOL", None),
    (
        "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
        Some(&["all", "ingest", "worker"]),
    ),
];

/// Clocks differ a little between hosts: a time this far ahead is still now.
const CLOCK_SKEW_MS: i64 = 60 * 1000;
/// The longest text kept, unless said otherwise.
const MAX_TEXT_LENGTH: usize = 200;
/// The most invalid settings a view keeps.
const INVALID_ENV_VARS_KEPT: usize = 50;
/// The most settings, and the longest value, read of what a process runs with.
const PROCESS_SETTINGS_READ_AT_MOST: usize = 400;
const PROCESS_SETTING_LENGTH_READ_AT_MOST: usize = 300;
/// The highest percent kept: a reading above it is not believed further.
const PERCENT_READ_AT_MOST: f64 = 1000.0;

/// How a boot ended (`ProcessEnd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessEnd {
    /// Asked to stop: a rollout, `docker compose restart`, a scale-down.
    Stopped,
    /// Ended by an error it met.
    Crashed,
    /// Stopped before it had started.
    FailedToStart,
    /// Said nothing and was followed by another boot: killed, out of memory,
    /// its node lost.
    Unclean,
}

impl ProcessEnd {
    /// As a record and a page write it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Crashed => "crashed",
            Self::FailedToStart => "failed-to-start",
            Self::Unclean => "unclean",
        }
    }
}

/// What a boot's record says happened (`ProcessBootEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessBootEvent {
    /// It started.
    Started,
    /// It was asked to stop.
    Stopped,
    /// It ended on an error it met.
    Crashed,
    /// It stopped before it had started.
    FailedToStart,
}

impl ProcessBootEvent {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "started" => Some(Self::Started),
            "stopped" => Some(Self::Stopped),
            "crashed" => Some(Self::Crashed),
            "failed-to-start" => Some(Self::FailedToStart),
            _ => None,
        }
    }

    /// How the boot ended, when this says it did.
    fn end(self) -> Option<ProcessEnd> {
        match self {
            Self::Started => None,
            Self::Stopped => Some(ProcessEnd::Stopped),
            Self::Crashed => Some(ProcessEnd::Crashed),
            Self::FailedToStart => Some(ProcessEnd::FailedToStart),
        }
    }
}

/// One report's samples (`ProcessSample`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessSample {
    /// The heap used, as a percent of its limit: `None` from a process with
    /// no heap limit of its own, as this release's are.
    pub heap_percent: Option<f64>,
    /// The longest the process was held up since the report before, in ms.
    pub longest_stall_ms: u64,
}

/// What a process reads of its own settings (`ProcessConfig`): the runtime
/// checks OneUptime Health makes, and a keyed fingerprint of each setting
/// every process must share - never a value, nor an unkeyed hash of a secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessConfig {
    /// `NODE_TLS_REJECT_UNAUTHORIZED=0` turned TLS verification off. This
    /// release's processes turn nothing off for it.
    pub is_tls_verify_disabled: bool,
    /// `ENCRYPTION_SECRET` unset, or a value this repository ships.
    pub is_encryption_secret_shipped: bool,
    /// `ENVIRONMENT` (or `NODE_ENV`) development or test.
    pub is_development: bool,
    /// The settings whose value was invalid, so their default was used.
    pub invalid_env_vars: Vec<String>,
    /// By setting name ([`PROCESS_COMPARED_SETTINGS`]).
    pub fingerprints: BTreeMap<String, String>,
    /// The settings it runs with at another value than their default, by
    /// name, never a secret: absent from a process that does not say them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<BTreeMap<String, String>>,
}

/// What a process says of itself, every [`PROCESS_REPORT_EVERY_MS`]
/// (`ProcessView`). Times as JavaScript's `toISOString` writes them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessView {
    /// Random, one per start of a process.
    pub boot_id: String,
    /// Its pod's name on Kubernetes, its container's on Docker Compose.
    pub hostname: String,
    /// Its `APP_ROLE`.
    pub role: String,
    /// The release it runs.
    pub version: String,
    /// When it started.
    pub started_at: String,
    /// When it wrote this.
    pub reported_at: String,
    /// The heap it uses: `None` where the process has no heap limit of its
    /// own, as this release's do not.
    pub heap_used_bytes: Option<u64>,
    /// Its heap's limit.
    pub heap_limit_bytes: Option<u64>,
    /// The memory it holds (its resident set).
    pub rss_bytes: Option<u64>,
    /// Its container's memory limit; `None` when it has none.
    pub memory_limit_bytes: Option<u64>,
    /// The longest garbage collection pause since the report before: `None`
    /// from a process that collects none.
    pub longest_gc_pause_ms: Option<f64>,
    /// Its last reports, oldest first: at most [`PROCESS_SAMPLES_KEPT`].
    pub samples: Vec<ProcessSample>,
    /// The commit its image was built from (`GIT_SHA`); `None` when unknown.
    pub build: Option<String>,
    /// What it reads of its settings; `None` from a process that does not say.
    pub config: Option<ProcessConfig>,
}

/// What the boot before a start, on the same host, last reported
/// (`ProcessPreviousBoot`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessPreviousBoot {
    /// Its boot.
    pub boot_id: String,
    /// The release it ran.
    pub version: String,
    /// When it started.
    pub started_at: String,
    /// When it last reported.
    pub reported_at: String,
    /// Its memory use as a percent of the nearer limit; `None` when unknown.
    pub memory_percent: Option<f64>,
}

/// One entry of the boots kept for a day (`ProcessBootRecord`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessBootRecord {
    /// The boot.
    pub boot_id: String,
    /// Its host.
    pub hostname: String,
    /// Its role.
    pub role: String,
    /// Its release.
    pub version: String,
    /// When it started.
    pub started_at: String,
    /// When this was written.
    pub at: String,
    /// What happened.
    pub event: ProcessBootEvent,
    /// The error's first line: when it crashed or failed to start.
    pub error: Option<String>,
    /// On a start: the boot before it on this host, as it last reported.
    pub previous: Option<ProcessPreviousBoot>,
}

/// A process that reports now (`ProcessRunning`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessRunning {
    /// What it says of itself.
    #[serde(flatten)]
    pub view: ProcessView,
    /// How often its host restarted after an unclean end in the last hour.
    pub unclean_restarts_last_hour: usize,
}

/// A boot that ended in the last day (`ProcessEndedBoot`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessEndedBoot {
    /// The boot.
    pub boot_id: String,
    /// Its host.
    pub hostname: String,
    /// Its role.
    pub role: String,
    /// Its release.
    pub version: String,
    /// When it started.
    pub started_at: String,
    /// When it ended, as near as can be told.
    pub ended_at: String,
    /// How.
    pub end: ProcessEnd,
    /// The error's first line: crashed or failed to start.
    pub error: Option<String>,
    /// Its last report's memory use, as a percent of the nearer limit: for
    /// an unclean end.
    pub memory_percent: Option<f64>,
    /// Another boot of the same release followed on the same host.
    pub is_restarted: bool,
}

/// A role no process reports any more, though one did in the last hour
/// (`ProcessMissingRole`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMissingRole {
    /// The role.
    pub role: String,
    /// When one of its processes last reported.
    pub last_reported_at: String,
    /// The hosts it last ran on.
    pub hostnames: Vec<String>,
}

/// Every process, as OneUptime Health reads them (`ProcessFleet`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessFleet {
    /// When they were read.
    pub checked_at: String,
    /// `docker-compose`, `docker-compose-quickstart`, `kubernetes` or `unknown`.
    pub install_kind: String,
    /// The processes that report now, by role, then host.
    pub running: Vec<ProcessRunning>,
    /// The boots that ended in the last day, newest first.
    pub ended: Vec<ProcessEndedBoot>,
    /// The roles no process reports any more.
    pub missing_roles: Vec<ProcessMissingRole>,
}

/// A role as people call it: the App's `all` is the app (`getRoleName`).
pub fn role_name(role: &str) -> &str {
    if role == "all" {
        "app"
    } else {
        role
    }
}

/// An error's first line, as a boot keeps it (`getFirstLine`): its first
/// line that is not blank, trimmed and bounded.
pub fn first_line(error: &str) -> Option<String> {
    error
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .and_then(|line| bounded_text(line, PROCESS_ERROR_MAX_LENGTH))
}

/// A memory use as a percent of the nearer limit, the heap's or the
/// container's, rounded; `None` when neither can be read (`getMemoryPercent`).
pub fn memory_percent(
    heap_used_bytes: Option<u64>,
    heap_limit_bytes: Option<u64>,
    rss_bytes: Option<u64>,
    memory_limit_bytes: Option<u64>,
) -> Option<f64> {
    let percent = |used: Option<u64>, limit: Option<u64>| match (used, limit) {
        (Some(used), Some(limit)) if limit > 0 => Some(used as f64 / limit as f64 * 100.0),
        _ => None,
    };
    [
        percent(heap_used_bytes, heap_limit_bytes),
        percent(rss_bytes, memory_limit_bytes),
    ]
    .into_iter()
    .flatten()
    .reduce(f64::max)
    .map(f64::round)
}

impl ProcessView {
    /// Its memory use, as a percent of the nearer limit.
    pub fn memory_percent(&self) -> Option<f64> {
        memory_percent(
            self.heap_used_bytes,
            self.heap_limit_bytes,
            self.rss_bytes,
            self.memory_limit_bytes,
        )
    }
}

// ---------------------------------------------------------------------------
// Reading what Valkey holds, strictly
// ---------------------------------------------------------------------------

/// A text as kept: without control characters, trimmed, bounded; `None` when
/// empty (`readText`).
fn bounded_text(text: &str, limit: usize) -> Option<String> {
    let kept: String = text
        .chars()
        .filter(|character| *character >= ' ' && *character != '\u{7f}')
        .collect();
    let kept = kept.trim();
    (!kept.is_empty()).then(|| kept.chars().take(limit).collect())
}

fn read_text(value: Option<&Value>, limit: usize) -> Option<String> {
    bounded_text(value?.as_str()?, limit)
}

/// The milliseconds a time is, as `Date.parse` reads the times the processes
/// write (`timeOf`).
fn time_of(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc).timestamp_millis())
}

/// A time as kept: one a date can be read from (`readTime`).
fn read_time(value: Option<&Value>) -> Option<String> {
    read_text(value, 64).filter(|text| time_of(text).is_some())
}

/// A count: a finite number, zero or more (`readCount`).
fn read_count(value: Option<&Value>) -> Option<f64> {
    value?
        .as_f64()
        .filter(|count| count.is_finite() && *count >= 0.0)
}

/// A count of bytes or milliseconds, in whole units.
fn read_whole(value: Option<&Value>) -> Option<u64> {
    read_count(value).map(|count| count.round() as u64)
}

/// A percent, bounded (`readPercent`).
fn read_percent(value: Option<&Value>) -> Option<f64> {
    read_count(value).map(|count| count.min(PERCENT_READ_AT_MOST))
}

/// An environment variable's name.
fn is_env_var_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && name.len() <= 100
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// A fingerprint as a process makes one: 64 bits of an HMAC, in hex.
fn is_fingerprint(text: &str) -> bool {
    text.len() == 16
        && text
            .chars()
            .all(|character| character.is_ascii_digit() || ('a'..='f').contains(&character))
}

/// A view as kept in Valkey, read strictly: `None` when it is not one
/// (`readView`).
pub fn read_view(value: &Value) -> Option<ProcessView> {
    let object = value.as_object()?;
    let samples = object
        .get("samples")
        .and_then(Value::as_array)
        .map(|samples| {
            let read: Vec<ProcessSample> = samples
                .iter()
                .filter(|sample| sample.is_object())
                .map(|sample| ProcessSample {
                    heap_percent: read_percent(sample.get("heapPercent")),
                    longest_stall_ms: read_whole(sample.get("longestStallMs")).unwrap_or(0),
                })
                .collect();
            let skip = read.len().saturating_sub(PROCESS_SAMPLES_KEPT);
            read.into_iter().skip(skip).collect()
        })
        .unwrap_or_default();
    Some(ProcessView {
        boot_id: read_text(object.get("bootId"), 64)?,
        hostname: read_text(object.get("hostname"), MAX_TEXT_LENGTH)?,
        role: read_text(object.get("role"), 64)?,
        version: read_text(object.get("version"), 100)?,
        started_at: read_time(object.get("startedAt"))?,
        reported_at: read_time(object.get("reportedAt"))?,
        heap_used_bytes: read_whole(object.get("heapUsedBytes")),
        heap_limit_bytes: read_whole(object.get("heapLimitBytes")),
        rss_bytes: read_whole(object.get("rssBytes")),
        memory_limit_bytes: read_whole(object.get("memoryLimitBytes")),
        longest_gc_pause_ms: read_count(object.get("longestGcPauseMs")),
        samples,
        build: read_text(object.get("build"), 100),
        config: object.get("config").and_then(read_config),
    })
}

/// What a process says of its settings, read strictly (`readConfig`): only
/// the settings OneUptime compares, each with a fingerprint as a process
/// makes one, and only names of environment variables.
pub fn read_config(value: &Value) -> Option<ProcessConfig> {
    let object = value.as_object()?;
    let stored = object.get("fingerprints").and_then(Value::as_object);
    let fingerprints = PROCESS_COMPARED_SETTINGS
        .iter()
        .filter_map(|(name, _)| {
            let fingerprint = stored?.get(*name)?.as_str()?;
            is_fingerprint(fingerprint).then(|| ((*name).to_string(), fingerprint.to_string()))
        })
        .collect();
    let mut invalid_env_vars: Vec<String> = Vec::new();
    for name in object
        .get("invalidEnvVars")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if is_env_var_name(name)
            && !invalid_env_vars.iter().any(|kept| kept == name)
            && invalid_env_vars.len() < INVALID_ENV_VARS_KEPT
        {
            invalid_env_vars.push(name.to_string());
        }
    }
    let settings = object
        .get("settings")
        .and_then(Value::as_object)
        .map(|stored| {
            stored
                .iter()
                .take(PROCESS_SETTINGS_READ_AT_MOST)
                .filter_map(|(name, setting)| {
                    let setting = setting.as_str()?;
                    (is_env_var_name(name)
                        && setting.chars().count() <= PROCESS_SETTING_LENGTH_READ_AT_MOST)
                        .then(|| (name.clone(), setting.to_string()))
                })
                .collect()
        });
    Some(ProcessConfig {
        is_tls_verify_disabled: object.get("isTlsVerifyDisabled") == Some(&Value::Bool(true)),
        is_encryption_secret_shipped: object.get("isEncryptionSecretShipped")
            == Some(&Value::Bool(true)),
        is_development: object.get("isDevelopment") == Some(&Value::Bool(true)),
        invalid_env_vars,
        fingerprints,
        settings,
    })
}

/// A boot's record as kept in Valkey, read strictly: `None` when it is not
/// one (`readBootRecord`).
pub fn read_boot_record(value: &Value) -> Option<ProcessBootRecord> {
    let object = value.as_object()?;
    let boot_id = read_text(object.get("bootId"), 64)?;
    let event = ProcessBootEvent::parse(object.get("event")?.as_str()?)?;
    let previous = object
        .get("previous")
        .and_then(Value::as_object)
        .and_then(|before| {
            let previous_boot_id = read_text(before.get("bootId"), 64)?;
            (previous_boot_id != boot_id).then_some(())?;
            Some(ProcessPreviousBoot {
                boot_id: previous_boot_id,
                version: read_text(before.get("version"), 100)?,
                started_at: read_time(before.get("startedAt"))?,
                reported_at: read_time(before.get("reportedAt"))?,
                memory_percent: read_percent(before.get("memoryPercent")),
            })
        });
    Some(ProcessBootRecord {
        hostname: read_text(object.get("hostname"), MAX_TEXT_LENGTH)?,
        role: read_text(object.get("role"), 64)?,
        version: read_text(object.get("version"), 100)?,
        started_at: read_time(object.get("startedAt"))?,
        at: read_time(object.get("at"))?,
        error: match event {
            ProcessBootEvent::Crashed | ProcessBootEvent::FailedToStart => {
                read_text(object.get("error"), PROCESS_ERROR_MAX_LENGTH)
            }
            ProcessBootEvent::Started | ProcessBootEvent::Stopped => None,
        },
        boot_id,
        event,
        previous,
    })
}

// ---------------------------------------------------------------------------
// The fleet
// ---------------------------------------------------------------------------

/// A boot the records and the views name (`Boot`).
#[derive(Debug, Clone)]
struct Boot {
    boot_id: String,
    hostname: String,
    role: String,
    version: String,
    started_at: String,
    /// How it said it ended, and when.
    end: Option<ProcessEnd>,
    end_at: Option<String>,
    error: Option<String>,
    /// What the boot that followed it saw of it, or its own latest view.
    last_reported_at: Option<String>,
    memory_percent: Option<f64>,
}

/// The boots, in the order they were first named.
#[derive(Debug, Default)]
struct Boots {
    boots: Vec<Boot>,
    by_id: HashMap<String, usize>,
}

impl Boots {
    fn of(
        &mut self,
        boot_id: &str,
        hostname: &str,
        role: &str,
        version: &str,
        started_at: &str,
    ) -> &mut Boot {
        let index = match self.by_id.get(boot_id) {
            Some(index) => *index,
            None => {
                self.boots.push(Boot {
                    boot_id: boot_id.to_string(),
                    hostname: hostname.to_string(),
                    role: role.to_string(),
                    version: version.to_string(),
                    started_at: started_at.to_string(),
                    end: None,
                    end_at: None,
                    error: None,
                    last_reported_at: None,
                    memory_percent: None,
                });
                let index = self.boots.len() - 1;
                self.by_id.insert(boot_id.to_string(), index);
                index
            }
        };
        // The index was just found or pushed.
        &mut self.boots[index]
    }
}

/// A host: its name and its role.
fn host_of(hostname: &str, role: &str) -> String {
    format!("{hostname}\u{0}{role}")
}

/// The milliseconds of a time this module read or wrote; times that cannot
/// be read sort first, as `NaN` compares in no order.
fn ms(text: &str) -> i64 {
    time_of(text).unwrap_or(i64::MIN)
}

/// Every process, from the views and the boots kept in Valkey, at `now`
/// (`getFleet`): the processes that report now, the boots that ended in the
/// last day, and the roles no process reports any more.
pub fn fleet(
    views: &[ProcessView],
    records: &[ProcessBootRecord],
    now: DateTime<Utc>,
    install_kind: &str,
) -> ProcessFleet {
    let now_ms = now.timestamp_millis();
    let is_recent = |time: &str, within_ms: i64| {
        time_of(time).is_some_and(|at| at >= now_ms - within_ms && at <= now_ms + CLOCK_SKEW_MS)
    };
    let views: Vec<&ProcessView> = views
        .iter()
        .filter(|view| is_recent(&view.reported_at, PROCESS_VIEW_KEPT_FOR_MS))
        .collect();
    let fresh_views: Vec<&ProcessView> = views
        .iter()
        .copied()
        .filter(|view| is_recent(&view.reported_at, PROCESS_FRESH_FOR_MS))
        .collect();

    let mut boots = Boots::default();
    for record in records
        .iter()
        .filter(|record| is_recent(&record.at, PROCESS_BOOTS_KEPT_FOR_MS))
    {
        let boot = boots.of(
            &record.boot_id,
            &record.hostname,
            &record.role,
            &record.version,
            &record.started_at,
        );
        if let Some(end) = record.event.end() {
            // The first end it said is how it ended.
            let is_first = boot
                .end_at
                .as_deref()
                .is_none_or(|end_at| ms(&record.at) < ms(end_at));
            if boot.end.is_none() || is_first {
                boot.end = Some(end);
                boot.end_at = Some(record.at.clone());
                boot.error = record.error.clone();
            }
        }
        if let (ProcessBootEvent::Started, Some(previous)) = (record.event, &record.previous) {
            let before = boots.of(
                &previous.boot_id,
                &record.hostname,
                &record.role,
                &previous.version,
                &previous.started_at,
            );
            before.last_reported_at = Some(previous.reported_at.clone());
            before.memory_percent = previous.memory_percent;
        }
    }
    for view in &views {
        let boot = boots.of(
            &view.boot_id,
            &view.hostname,
            &view.role,
            &view.version,
            &view.started_at,
        );
        let is_newer = boot
            .last_reported_at
            .as_deref()
            .is_none_or(|last| ms(&view.reported_at) > ms(last));
        if is_newer {
            boot.last_reported_at = Some(view.reported_at.clone());
            boot.memory_percent = view.memory_percent();
        }
    }

    // Each host's boots, oldest first, in the order the hosts were first named.
    let mut hosts: Vec<(String, Vec<&Boot>)> = Vec::new();
    let mut host_index: HashMap<String, usize> = HashMap::new();
    for boot in &boots.boots {
        let host = host_of(&boot.hostname, &boot.role);
        let index = *host_index.entry(host.clone()).or_insert_with(|| {
            hosts.push((host, Vec::new()));
            hosts.len() - 1
        });
        if let Some((_, host_boots)) = hosts.get_mut(index) {
            host_boots.push(boot);
        }
    }

    // A boot that reports now has not ended, whatever started after it.
    let running_boot_ids: HashSet<&str> = fresh_views
        .iter()
        .map(|view| view.boot_id.as_str())
        .collect();
    let mut ended: Vec<ProcessEndedBoot> = Vec::new();
    let mut unclean_restarts_last_hour: HashMap<String, usize> = HashMap::new();
    for (host, host_boots) in &mut hosts {
        host_boots.sort_by_key(|boot| ms(&boot.started_at));
        let mut restarts = 0;
        for (index, boot) in host_boots.iter().enumerate() {
            let next = host_boots.get(index + 1);
            let mut end = boot.end;
            let mut ended_at = boot.end_at.clone();
            // Followed by another boot without a word: it ended uncleanly.
            if end.is_none() && !running_boot_ids.contains(boot.boot_id.as_str()) {
                if let Some(next) = next {
                    end = Some(ProcessEnd::Unclean);
                    ended_at = Some(
                        boot.last_reported_at
                            .clone()
                            .unwrap_or_else(|| next.started_at.clone()),
                    );
                }
            }
            let (Some(end), Some(ended_at)) = (end, ended_at) else {
                continue;
            };
            let is_restarted = next.is_some_and(|next| next.version == boot.version);
            if is_restarted
                && end != ProcessEnd::Stopped
                && is_recent(&ended_at, PROCESS_RESTARTS_WINDOW_MS)
            {
                restarts += 1;
            }
            if is_recent(&ended_at, PROCESS_BOOTS_KEPT_FOR_MS) {
                ended.push(ProcessEndedBoot {
                    boot_id: boot.boot_id.clone(),
                    hostname: boot.hostname.clone(),
                    role: boot.role.clone(),
                    version: boot.version.clone(),
                    started_at: boot.started_at.clone(),
                    ended_at,
                    end,
                    error: boot.error.clone(),
                    memory_percent: (end == ProcessEnd::Unclean)
                        .then_some(boot.memory_percent)
                        .flatten(),
                    is_restarted,
                });
            }
        }
        unclean_restarts_last_hour.insert(host.clone(), restarts);
    }
    // Newest first; a stable sort keeps the order of boots that ended together.
    ended.sort_by_key(|boot| std::cmp::Reverse(ms(&boot.ended_at)));

    // The newest fresh view of each host, in the order the hosts first report.
    let mut running_by_host: Vec<(String, &ProcessView)> = Vec::new();
    for view in fresh_views.iter().copied() {
        let host = host_of(&view.hostname, &view.role);
        match running_by_host.iter_mut().find(|(known, _)| *known == host) {
            Some((_, known)) => {
                if ms(&view.reported_at) > ms(&known.reported_at) {
                    *known = view;
                }
            }
            None => running_by_host.push((host, view)),
        }
    }
    let mut running: Vec<ProcessRunning> = running_by_host
        .into_iter()
        .map(|(host, view)| ProcessRunning {
            view: view.clone(),
            unclean_restarts_last_hour: unclean_restarts_last_hour.get(&host).copied().unwrap_or(0),
        })
        .collect();
    running.sort_by(|a, b| {
        role_name(&a.view.role)
            .cmp(role_name(&b.view.role))
            .then_with(|| a.view.hostname.cmp(&b.view.hostname))
    });

    // The roles seen in the last hour that no process reports now.
    let running_roles: HashSet<&str> = running.iter().map(|view| view.view.role.as_str()).collect();
    let mut missing: Vec<ProcessMissingRole> = Vec::new();
    for view in &views {
        if running_roles.contains(view.role.as_str()) {
            continue;
        }
        // Stopped on purpose: scaled to zero, or stopped with its install.
        let was_stopped = boots
            .by_id
            .get(&view.boot_id)
            .and_then(|index| boots.boots.get(*index))
            .is_some_and(|boot| boot.end == Some(ProcessEnd::Stopped));
        if was_stopped {
            continue;
        }
        match missing.iter_mut().find(|entry| entry.role == view.role) {
            Some(entry) => {
                if ms(&view.reported_at) > ms(&entry.last_reported_at) {
                    entry.last_reported_at = view.reported_at.clone();
                }
                if !entry.hostnames.contains(&view.hostname) {
                    entry.hostnames.push(view.hostname.clone());
                }
            }
            None => missing.push(ProcessMissingRole {
                role: view.role.clone(),
                last_reported_at: view.reported_at.clone(),
                hostnames: vec![view.hostname.clone()],
            }),
        }
    }
    for entry in &mut missing {
        entry.hostnames.sort();
    }
    missing.sort_by(|a, b| a.role.cmp(&b.role));

    ProcessFleet {
        checked_at: iso(now),
        install_kind: install_kind.to_string(),
        running,
        ended,
        missing_roles: missing,
    }
}

/// The fleet as it may leave the server, to a browser or a support bundle:
/// the settings' fingerprints are compared on the server, and never sent
/// (`withoutFingerprints`).
pub fn without_fingerprints(mut fleet: ProcessFleet) -> ProcessFleet {
    for process in &mut fleet.running {
        if let Some(config) = process.view.config.as_mut() {
            config.fingerprints.clear();
        }
    }
    fleet
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const MINUTE_MS: i64 = 60 * 1000;
    const MB: u64 = 1000 * 1000;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-04T12:00:00.000Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn at(minutes_ago: i64) -> String {
        ms_ago(minutes_ago * MINUTE_MS)
    }

    fn ms_ago(ago_ms: i64) -> String {
        iso(now() - chrono::Duration::milliseconds(ago_ms))
    }

    fn sample(longest_stall_ms: u64) -> ProcessSample {
        ProcessSample {
            heap_percent: None,
            longest_stall_ms,
        }
    }

    fn view(boot_id: &str) -> ProcessView {
        ProcessView {
            boot_id: boot_id.to_string(),
            hostname: "oneuptime-app-1".to_string(),
            role: "all".to_string(),
            version: "18.2.0".to_string(),
            started_at: at(5),
            reported_at: at(0),
            heap_used_bytes: None,
            heap_limit_bytes: None,
            rss_bytes: Some(600 * MB),
            memory_limit_bytes: Some(4000 * MB),
            longest_gc_pause_ms: None,
            samples: vec![sample(30), sample(25), sample(40)],
            build: None,
            config: None,
        }
    }

    struct Start<'a> {
        boot_id: &'a str,
        minutes_ago: i64,
        hostname: &'a str,
        role: &'a str,
        version: &'a str,
        /// The boot before it, when it started, and its last memory use.
        previous: Option<(&'a str, i64, &'a str, Option<f64>)>,
    }

    impl Default for Start<'_> {
        fn default() -> Self {
            Self {
                boot_id: "boot-now",
                minutes_ago: 1,
                hostname: "oneuptime-app-1",
                role: "all",
                version: "18.2.0",
                previous: None,
            }
        }
    }

    fn started(start: Start<'_>) -> ProcessBootRecord {
        ProcessBootRecord {
            boot_id: start.boot_id.to_string(),
            hostname: start.hostname.to_string(),
            role: start.role.to_string(),
            version: start.version.to_string(),
            started_at: at(start.minutes_ago),
            at: at(start.minutes_ago),
            event: ProcessBootEvent::Started,
            error: None,
            previous: start
                .previous
                .map(|(boot_id, minutes_ago, version, memory)| {
                    ProcessPreviousBoot {
                        boot_id: boot_id.to_string(),
                        version: version.to_string(),
                        started_at: at(minutes_ago),
                        // Its last report, ten seconds before the restart.
                        reported_at: ms_ago(start.minutes_ago * MINUTE_MS + 10 * 1000),
                        memory_percent: memory,
                    }
                }),
        }
    }

    fn ended(
        boot_id: &str,
        started_minutes_ago: i64,
        minutes_ago: i64,
        event: ProcessBootEvent,
        hostname: &str,
    ) -> ProcessBootRecord {
        ProcessBootRecord {
            boot_id: boot_id.to_string(),
            hostname: hostname.to_string(),
            role: "all".to_string(),
            version: "18.2.0".to_string(),
            started_at: at(started_minutes_ago),
            at: at(minutes_ago),
            event,
            error: matches!(
                event,
                ProcessBootEvent::Crashed | ProcessBootEvent::FailedToStart
            )
            .then(|| "Error: connect ECONNREFUSED 10.0.0.4:5432".to_string()),
            previous: None,
        }
    }

    fn fleet_of(views: &[ProcessView], records: &[ProcessBootRecord]) -> ProcessFleet {
        fleet(views, records, now(), "docker-compose")
    }

    /// A host killed three times in the last half hour, each boot telling the
    /// next what it last reported: boot-1 to boot-3 said nothing as they
    /// ended, and boot-now reports.
    fn killed_three_times(last_memory_percent: f64) -> (Vec<ProcessView>, Vec<ProcessBootRecord>) {
        let mut running = view("boot-now");
        running.started_at = at(1);
        (
            vec![running],
            vec![
                started(Start {
                    boot_id: "boot-1",
                    minutes_ago: 30,
                    ..Start::default()
                }),
                started(Start {
                    boot_id: "boot-2",
                    minutes_ago: 20,
                    previous: Some(("boot-1", 30, "18.2.0", Some(40.0))),
                    ..Start::default()
                }),
                started(Start {
                    boot_id: "boot-3",
                    minutes_ago: 10,
                    previous: Some(("boot-2", 20, "18.2.0", Some(40.0))),
                    ..Start::default()
                }),
                started(Start {
                    boot_id: "boot-now",
                    minutes_ago: 1,
                    previous: Some(("boot-3", 10, "18.2.0", Some(last_memory_percent))),
                    ..Start::default()
                }),
            ],
        )
    }

    #[test]
    fn a_host_killed_three_times_in_an_hour_restarted_three_times_without_a_clean_shutdown() {
        let (views, records) = killed_three_times(40.0);
        let fleet = fleet_of(&views, &records);
        assert_eq!(fleet.running.len(), 1);
        assert_eq!(fleet.running[0].unclean_restarts_last_hour, 3);
        assert_eq!(
            fleet
                .ended
                .iter()
                .map(|boot| (boot.boot_id.as_str(), boot.end, boot.is_restarted))
                .collect::<Vec<_>>(),
            vec![
                ("boot-3", ProcessEnd::Unclean, true),
                ("boot-2", ProcessEnd::Unclean, true),
                ("boot-1", ProcessEnd::Unclean, true),
            ]
        );
        // Each ended as it last reported, ten seconds before the next start.
        assert_eq!(fleet.ended[0].ended_at, ms_ago(MINUTE_MS + 10 * 1000));
        assert_eq!(fleet.ended[0].memory_percent, Some(40.0));
        assert!(fleet.missing_roles.is_empty());
    }

    #[test]
    fn a_last_run_near_its_memory_limit_keeps_how_much_it_used() {
        let (views, records) = killed_three_times(97.0);
        let fleet = fleet_of(&views, &records);
        assert_eq!(fleet.ended[0].memory_percent, Some(97.0));
    }

    #[test]
    fn crashes_and_failed_starts_keep_their_error_line() {
        let records = vec![
            started(Start {
                boot_id: "boot-1",
                minutes_ago: 30,
                ..Start::default()
            }),
            ended(
                "boot-1",
                30,
                29,
                ProcessBootEvent::FailedToStart,
                "oneuptime-app-1",
            ),
            started(Start {
                boot_id: "boot-2",
                minutes_ago: 20,
                ..Start::default()
            }),
            ended(
                "boot-2",
                20,
                19,
                ProcessBootEvent::Crashed,
                "oneuptime-app-1",
            ),
            started(Start {
                boot_id: "boot-now",
                minutes_ago: 10,
                ..Start::default()
            }),
        ];
        let fleet = fleet_of(&[view("boot-now")], &records);
        assert_eq!(
            fleet
                .ended
                .iter()
                .map(|boot| (boot.end, boot.error.as_deref(), boot.memory_percent))
                .collect::<Vec<_>>(),
            vec![
                (
                    ProcessEnd::Crashed,
                    Some("Error: connect ECONNREFUSED 10.0.0.4:5432"),
                    None
                ),
                (
                    ProcessEnd::FailedToStart,
                    Some("Error: connect ECONNREFUSED 10.0.0.4:5432"),
                    None
                ),
            ]
        );
        assert_eq!(fleet.running[0].unclean_restarts_last_hour, 2);
    }

    #[test]
    fn restarts_more_than_an_hour_ago_are_not_counted_and_are_still_listed() {
        let records = vec![
            started(Start {
                boot_id: "boot-1",
                minutes_ago: 300,
                ..Start::default()
            }),
            started(Start {
                boot_id: "boot-2",
                minutes_ago: 200,
                previous: Some(("boot-1", 300, "18.2.0", Some(40.0))),
                ..Start::default()
            }),
            started(Start {
                boot_id: "boot-now",
                minutes_ago: 100,
                previous: Some(("boot-2", 200, "18.2.0", Some(40.0))),
                ..Start::default()
            }),
        ];
        let fleet = fleet_of(&[view("boot-now")], &records);
        assert_eq!(fleet.running[0].unclean_restarts_last_hour, 0);
        assert_eq!(fleet.ended.len(), 2);
    }

    #[test]
    fn a_rolling_upgrade_of_three_replicas_ends_the_old_ones_stopped_and_restarts_nothing() {
        let mut records = Vec::new();
        let mut views = Vec::new();
        for index in 1..=3_i64 {
            let old = format!("oneuptime-app-6f9d-{index}");
            let new = format!("oneuptime-app-7c4b-{index}");
            records.push(started(Start {
                boot_id: &format!("old-{index}"),
                minutes_ago: 600,
                hostname: &old,
                ..Start::default()
            }));
            records.push(ended(
                &format!("old-{index}"),
                600,
                4 - index,
                ProcessBootEvent::Stopped,
                &old,
            ));
            records.push(started(Start {
                boot_id: &format!("new-{index}"),
                minutes_ago: 5 - index,
                hostname: &new,
                version: "18.3.0",
                ..Start::default()
            }));
            let mut running = view(&format!("new-{index}"));
            running.hostname = new;
            running.version = "18.3.0".to_string();
            running.started_at = at(5 - index);
            views.push(running);
        }
        let fleet = fleet(&views, &records, now(), "kubernetes");
        assert_eq!(
            fleet
                .running
                .iter()
                .map(|process| format!("{} {}", process.view.hostname, process.view.version))
                .collect::<Vec<_>>(),
            vec![
                "oneuptime-app-7c4b-1 18.3.0",
                "oneuptime-app-7c4b-2 18.3.0",
                "oneuptime-app-7c4b-3 18.3.0",
            ]
        );
        assert_eq!(
            fleet.ended.iter().map(|boot| boot.end).collect::<Vec<_>>(),
            vec![ProcessEnd::Stopped; 3]
        );
        assert!(fleet
            .running
            .iter()
            .all(|process| process.unclean_restarts_last_hour == 0));
        assert_eq!(fleet.install_kind, "kubernetes");
    }

    #[test]
    fn docker_compose_restart_three_times_stops_each_run_cleanly() {
        let mut records = vec![started(Start {
            boot_id: "boot-1",
            minutes_ago: 30,
            ..Start::default()
        })];
        for index in 1..=3_i64 {
            records.push(ended(
                &format!("boot-{index}"),
                40 - index * 10,
                30 - index * 10 + 1,
                ProcessBootEvent::Stopped,
                "oneuptime-app-1",
            ));
            records.push(started(Start {
                boot_id: &format!("boot-{}", index + 1),
                minutes_ago: 30 - index * 10,
                ..Start::default()
            }));
        }
        let mut running = view("boot-4");
        running.started_at = at(0);
        let fleet = fleet_of(&[running], &records);
        assert_eq!(fleet.running[0].unclean_restarts_last_hour, 0);
        assert!(fleet
            .ended
            .iter()
            .all(|boot| boot.end == ProcessEnd::Stopped));
    }

    #[test]
    fn a_start_with_a_new_release_on_the_same_host_is_an_update_not_a_restart() {
        let records = vec![
            started(Start {
                boot_id: "boot-1",
                minutes_ago: 40,
                version: "18.0.0",
                ..Start::default()
            }),
            started(Start {
                boot_id: "boot-2",
                minutes_ago: 30,
                version: "18.1.0",
                previous: Some(("boot-1", 40, "18.0.0", Some(40.0))),
                ..Start::default()
            }),
            started(Start {
                boot_id: "boot-now",
                minutes_ago: 10,
                version: "18.3.0",
                previous: Some(("boot-2", 30, "18.1.0", Some(40.0))),
                ..Start::default()
            }),
        ];
        let mut running = view("boot-now");
        running.version = "18.3.0".to_string();
        let fleet = fleet_of(&[running], &records);
        assert_eq!(fleet.running[0].unclean_restarts_last_hour, 0);
        assert!(fleet.ended.iter().all(|boot| !boot.is_restarted));
    }

    #[test]
    fn a_scale_out_of_three_first_starts_ends_nothing() {
        let views: Vec<ProcessView> = (1..=3)
            .map(|index| {
                let mut running = view(&format!("boot-{index}"));
                running.hostname = format!("oneuptime-worker-{index}");
                running.role = "worker".to_string();
                running
            })
            .collect();
        let records: Vec<ProcessBootRecord> = (1..=3)
            .map(|index| {
                started(Start {
                    boot_id: &format!("boot-{index}"),
                    minutes_ago: 2,
                    hostname: &format!("oneuptime-worker-{index}"),
                    role: "worker",
                    ..Start::default()
                })
            })
            .collect();
        let fleet = fleet_of(&views, &records);
        assert!(fleet.ended.is_empty());
        assert_eq!(fleet.running.len(), 3);
    }

    #[test]
    fn a_process_that_still_reports_has_not_ended_whatever_started_after_it() {
        let mut first = view("boot-1");
        first.started_at = at(30);
        let mut second = view("boot-2");
        second.started_at = at(1);
        let fleet = fleet_of(
            &[first, second],
            &[
                started(Start {
                    boot_id: "boot-1",
                    minutes_ago: 30,
                    ..Start::default()
                }),
                started(Start {
                    boot_id: "boot-2",
                    minutes_ago: 1,
                    ..Start::default()
                }),
            ],
        );
        assert!(fleet.ended.is_empty());
        // One host: its newest view.
        assert_eq!(fleet.running.len(), 1);
    }

    #[test]
    fn a_role_gone_without_a_clean_stop_is_missing_one_scaled_to_zero_is_not() {
        let mut gone = view("worker-1");
        gone.role = "worker".to_string();
        gone.hostname = "oneuptime-worker-1".to_string();
        gone.reported_at = at(20);
        let mut stopped = view("writer-1");
        stopped.role = "telemetry-writer".to_string();
        stopped.hostname = "oneuptime-telemetry-writer-1".to_string();
        stopped.reported_at = at(20);
        let fleet = fleet_of(
            &[view("boot-now"), gone, stopped],
            &[ProcessBootRecord {
                role: "telemetry-writer".to_string(),
                ..ended(
                    "writer-1",
                    50,
                    20,
                    ProcessBootEvent::Stopped,
                    "oneuptime-telemetry-writer-1",
                )
            }],
        );
        assert_eq!(
            fleet.missing_roles,
            vec![ProcessMissingRole {
                role: "worker".to_string(),
                last_reported_at: at(20),
                hostnames: vec!["oneuptime-worker-1".to_string()],
            }]
        );
        // A view an hour old is forgotten, and so is its role.
        let mut old = view("worker-1");
        old.role = "worker".to_string();
        old.reported_at = at(61);
        assert!(fleet_of(&[view("boot-now"), old], &[])
            .missing_roles
            .is_empty());
    }

    #[test]
    fn running_processes_are_listed_by_role_then_host_the_app_first() {
        let mut worker = view("worker");
        worker.role = "worker".to_string();
        worker.hostname = "a-worker".to_string();
        let mut ingest = view("ingest");
        ingest.role = "ingest".to_string();
        ingest.hostname = "b-ingest".to_string();
        let mut app = view("app");
        app.hostname = "z-app".to_string();
        let fleet = fleet_of(&[worker, ingest, app], &[]);
        assert_eq!(
            fleet
                .running
                .iter()
                .map(|process| role_name(&process.view.role).to_string())
                .collect::<Vec<_>>(),
            vec!["app", "ingest", "worker"]
        );
    }

    #[test]
    fn a_view_that_is_not_one_is_none_and_one_is_read_strictly() -> TestResult {
        assert_eq!(read_view(&json!(null)), None);
        assert_eq!(read_view(&json!({ "bootId": "b" })), None);
        assert_eq!(
            read_view(&json!({
                "bootId": "b", "hostname": "h", "role": "all", "version": "18.2.0",
                "startedAt": "yesterday", "reportedAt": "2026-12-04T12:00:00.000Z",
            })),
            None
        );
        let read = read_view(&json!({
            "bootId": "b1",
            "hostname": " oneuptime-app-1\u{7} ",
            "role": "all",
            "version": "18.2.0",
            "startedAt": "2026-12-04T11:55:00.000Z",
            "reportedAt": "2026-12-04T12:00:00.000Z",
            "heapUsedBytes": 400000000,
            "heapLimitBytes": 2000000000,
            "rssBytes": 600000000,
            "memoryLimitBytes": -1,
            "longestGcPauseMs": 12.5,
            "samples": [
                { "heapPercent": 20.5, "longestStallMs": 30 },
                { "heapPercent": 21, "longestStallMs": 25 },
                "not a sample",
                { "heapPercent": 5000, "longestStallMs": -4 },
                { "heapPercent": null, "longestStallMs": 1200 },
            ],
            "build": "abc123",
            "config": {
                "isTlsVerifyDisabled": true,
                "isEncryptionSecretShipped": "yes",
                "isDevelopment": false,
                "invalidEnvVars": ["PORT", "PORT", "not a name!", 7],
                "fingerprints": {
                    "ENCRYPTION_SECRET": "0123456789abcdef",
                    "HOST": "not a fingerprint",
                    "SOMETHING_ELSE": "0123456789abcdef",
                },
            },
        }))
        .ok_or("a view")?;
        assert_eq!(read.hostname, "oneuptime-app-1");
        assert_eq!(read.memory_limit_bytes, None);
        assert_eq!(read.longest_gc_pause_ms, Some(12.5));
        // The last three samples, a percent held at 1000.
        assert_eq!(
            read.samples,
            vec![
                ProcessSample {
                    heap_percent: Some(21.0),
                    longest_stall_ms: 25
                },
                ProcessSample {
                    heap_percent: Some(1000.0),
                    longest_stall_ms: 0
                },
                ProcessSample {
                    heap_percent: None,
                    longest_stall_ms: 1200
                },
            ]
        );
        let config = read.config.ok_or("its settings")?;
        assert!(config.is_tls_verify_disabled);
        assert!(!config.is_encryption_secret_shipped);
        assert_eq!(config.invalid_env_vars, vec!["PORT".to_string()]);
        assert_eq!(
            config.fingerprints,
            BTreeMap::from([(
                "ENCRYPTION_SECRET".to_string(),
                "0123456789abcdef".to_string()
            )])
        );
        assert_eq!(config.settings, None);
        // 20 of 2000 MB of heap, 600 of no limit: 20%.
        assert_eq!(
            memory_percent(Some(400 * MB), Some(2000 * MB), Some(600 * MB), None),
            Some(20.0)
        );
        Ok(())
    }

    #[test]
    fn a_boot_record_keeps_an_error_only_for_a_crash_or_a_failed_start() -> TestResult {
        let record = |event: &str| {
            read_boot_record(&json!({
                "bootId": "b2", "hostname": "h", "role": "worker", "version": "18.2.0",
                "startedAt": "2026-12-04T11:55:00.000Z", "at": "2026-12-04T11:59:00.000Z",
                "event": event,
                "error": format!("{}\nsecond line", "x".repeat(400)),
                "previous": {
                    "bootId": "b1", "version": "18.2.0",
                    "startedAt": "2026-12-04T11:00:00.000Z",
                    "reportedAt": "2026-12-04T11:54:50.000Z",
                    "memoryPercent": 97,
                },
            }))
        };
        let crashed = record("crashed").ok_or("a crash")?;
        assert_eq!(crashed.event, ProcessBootEvent::Crashed);
        // Bounded: the record keeps what it was sent, cut at 300.
        assert_eq!(
            crashed.error.as_ref().map(|error| error.chars().count()),
            Some(300)
        );
        assert_eq!(
            crashed
                .previous
                .as_ref()
                .and_then(|previous| previous.memory_percent),
            Some(97.0)
        );
        assert_eq!(record("started").ok_or("a start")?.error, None);
        assert_eq!(record("stopped").ok_or("a stop")?.error, None);
        assert_eq!(record("exploded"), None);
        // A previous boot that is the boot itself is none.
        let itself = read_boot_record(&json!({
            "bootId": "b1", "hostname": "h", "role": "worker", "version": "18.2.0",
            "startedAt": "2026-12-04T11:55:00.000Z", "at": "2026-12-04T11:59:00.000Z",
            "event": "started",
            "previous": {
                "bootId": "b1", "version": "18.2.0",
                "startedAt": "2026-12-04T11:00:00.000Z",
                "reportedAt": "2026-12-04T11:54:50.000Z",
            },
        }))
        .ok_or("a start")?;
        assert_eq!(itself.previous, None);
        Ok(())
    }

    #[test]
    fn an_errors_first_line_is_what_a_boot_keeps() {
        assert_eq!(
            first_line("\n  \nError: connect ECONNREFUSED\n    at TCPConnectWrap"),
            Some("Error: connect ECONNREFUSED".to_string())
        );
        assert_eq!(first_line("  \n "), None);
        assert_eq!(
            first_line(&"y".repeat(500)).map(|line| line.len()),
            Some(PROCESS_ERROR_MAX_LENGTH)
        );
    }

    #[test]
    fn the_fleet_is_written_in_the_shape_the_page_reads_and_without_fingerprints() -> TestResult {
        let mut running = view("boot-now");
        running.config = Some(ProcessConfig {
            fingerprints: BTreeMap::from([(
                "ENCRYPTION_SECRET".to_string(),
                "0123456789abcdef".to_string(),
            )]),
            ..ProcessConfig::default()
        });
        let (_, records) = killed_three_times(40.0);
        let sent = serde_json::to_value(without_fingerprints(fleet_of(&[running], &records)))?;
        assert_eq!(sent["checkedAt"], json!("2026-12-04T12:00:00.000Z"));
        assert_eq!(sent["installKind"], json!("docker-compose"));
        let process = &sent["running"][0];
        assert_eq!(process["bootId"], json!("boot-now"));
        assert_eq!(process["role"], json!("all"));
        assert_eq!(process["uncleanRestartsLastHour"], json!(3));
        assert_eq!(process["heapUsedBytes"], json!(null));
        assert_eq!(process["rssBytes"], json!(600 * MB));
        assert_eq!(
            process["samples"][0],
            json!({ "heapPercent": null, "longestStallMs": 30 })
        );
        assert_eq!(process["config"]["fingerprints"], json!({}));
        assert_eq!(process["config"].get("settings"), None);
        let boot = &sent["ended"][0];
        assert_eq!(boot["end"], json!("unclean"));
        assert_eq!(boot["isRestarted"], json!(true));
        assert_eq!(boot["memoryPercent"], json!(40.0));
        assert_eq!(sent["missingRoles"], json!([]));
        // And what is sent is read back as it was.
        assert!(read_view(process).is_some());
        Ok(())
    }
}
