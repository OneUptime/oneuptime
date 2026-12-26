//! OneUptime Health > Running processes (`GET /api/admin/health/running-processes`)
//! and the support bundle's `runningProcesses`, as the Node release answers
//! them (`getFleetProcesses`, `packages/App/API/AdminHealthProcesses.ts`, and
//! `FleetProcessRegistry.read`): every OneUptime process that said in the
//! last three minutes that it runs, with its role, its host and its release;
//! those that stopped saying so in the last day; and the release of Valkey.
//!
//! What this release can know of them, and nothing else:
//!
//! - this process, as it says itself now;
//! - what the processes said in Valkey's hash `fleet-processes`: every
//!   server process says there every minute that it runs
//!   ([`report_fleet_process`], which `ou-app` starts as the routes are
//!   mounted, as the Node release's `FleetProcessRegistry.start`), and the
//!   global probes' replicas are recorded there as they check in
//!   (`ou_ingest::probe_heartbeat`);
//! - the global Runners, as their last check-in left them in `Runner`: the
//!   host its `hostInfo` names, its release and when it checked in, which
//!   the Node release recorded in the hash as it took the check-in.

use ou_runtime::faults::caught;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::{CacheError, ValkeyCacheBackend};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::admin_configuration::redact_url_credentials;
use crate::migration_status::iso;
use crate::AdminState;

/// The hash the processes say they run in (`FLEET_PROCESSES_KEY`).
pub const FLEET_PROCESSES_KEY: &str = "fleet-processes";
/// How often a process says it runs (`FLEET_PROCESS_REPORT_EVERY_MS`).
pub const FLEET_PROCESS_REPORT_EVERY_MS: i64 = 60 * 1000;
/// Three reports missed: no longer running (`FLEET_PROCESS_STALE_AFTER_MS`).
pub const FLEET_PROCESS_STALE_AFTER_MS: i64 = 3 * FLEET_PROCESS_REPORT_EVERY_MS;
/// After a day unseen, a process is forgotten (`FLEET_PROCESS_FORGET_AFTER_MS`).
pub const FLEET_PROCESS_FORGET_AFTER_MS: i64 = 24 * 60 * 60 * 1000;
/// The most processes an answer lists, running and stopped each.
pub const FLEET_PROCESS_MAX_LISTED: usize = 500;
/// The longest hostname kept.
pub const FLEET_PROCESS_MAX_HOSTNAME_LENGTH: usize = 255;
/// The longest release, or commit, kept.
pub const FLEET_PROCESS_MAX_VERSION_LENGTH: usize = 64;
/// How long Valkey is given to answer (`FLEET_PROCESS_WRITE_TIMEOUT_MS`).
pub const FLEET_PROCESS_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// The roles, in the order a page lists them (`FLEET_ROLES`).
pub const FLEET_ROLES: &[&str] = &[
    "app",
    "worker",
    "ingest",
    "telemetry-writer",
    "status-page",
    "probe",
    "runner",
];
/// Every process's, read from Valkey (`FleetProcessSource.Fleet`).
pub const SOURCE_FLEET: &str = "fleet";
/// Valkey could not be read: the answering process alone.
pub const SOURCE_THIS_PROCESS: &str = "this-process";
/// The longest release, or server name, kept from `INFO`.
const MAX_RELEASE_LENGTH: usize = 64;

/// A process that said it runs (`FleetProcess`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetProcess {
    /// One of [`FLEET_ROLES`].
    pub role: String,
    /// Its pod's or container's name.
    pub hostname: String,
    /// The release it runs, as it says; `None` when it does not say.
    pub version: Option<String>,
    /// The commit its image was built from; `None` when it does not say.
    pub git_sha: Option<String>,
    /// When it started (ISO-8601, UTC); `None` when it does not say.
    pub started_at: Option<String>,
    /// When it last said it runs (ISO-8601, UTC).
    pub last_seen_at: String,
}

impl FleetProcess {
    fn last_seen(&self) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(&self.last_seen_at)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    /// Its field in the hash: its role and its hostname (`fleetProcessField`).
    pub fn field(&self) -> String {
        fleet_process_field(&self.role, &self.hostname)
    }
}

/// How many running processes run one release (`FleetVersionCount`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FleetVersionCount {
    /// The release.
    pub version: String,
    /// How many run it.
    pub processes: usize,
}

/// The processes, as the page reads them (`FleetProcessesAnswer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetProcessesAnswer {
    /// [`SOURCE_FLEET`] or [`SOURCE_THIS_PROCESS`].
    pub source: &'static str,
    /// Why the answer is the answering process alone.
    pub unavailable_reason: Option<String>,
    /// Running: seen in the last three minutes, by role then host.
    pub processes: Vec<FleetProcess>,
    /// Seen in the last day, not since: newest first.
    pub stopped_reporting: Vec<FleetProcess>,
    /// The releases the running processes run, the most common first.
    pub versions: Vec<FleetVersionCount>,
    /// The running processes do not all run one release.
    pub is_mixed_versions: bool,
    /// More processes than [`FLEET_PROCESS_MAX_LISTED`]: the oldest are left out.
    pub is_truncated: bool,
    /// How often a process says it runs, in seconds.
    pub report_every_seconds: i64,
    /// How long unseen before a process is no longer running, in seconds.
    pub stale_after_seconds: i64,
}

/// The fleet role of a process of `app_role` (`fleetRoleOfAppRole`): a
/// critical worker, which the Node release does not have, is a worker.
pub fn fleet_role_of_app_role(app_role: &str) -> &'static str {
    match app_role.trim().to_ascii_lowercase().as_str() {
        "worker" | "critical-worker" => "worker",
        "ingest" => "ingest",
        "telemetry-writer" => "telemetry-writer",
        "status-page" => "status-page",
        _ => "app",
    }
}

/// A process's field: `["<role>","<hostname>"]` (`fleetProcessField`).
pub fn fleet_process_field(role: &str, hostname: &str) -> String {
    serde_json::to_string(&[role, hostname]).unwrap_or_default()
}

/// `value` trimmed and cut to `max`, or `None` when nothing is left
/// (`boundedOrNull`, `readBoundedText`).
fn bounded_text(value: &str, max: usize) -> Option<String> {
    let text = ou_config::js::trim(value);
    (!text.is_empty()).then(|| ou_config::js::substring(text, max))
}

/// A release or a commit as said, or `None`: "unknown" is what one unset
/// says (`releaseOrNull`).
pub fn release_or_null(value: Option<&str>) -> Option<String> {
    value
        .and_then(|value| bounded_text(value, FLEET_PROCESS_MAX_VERSION_LENGTH))
        .filter(|release| !release.eq_ignore_ascii_case("unknown"))
}

/// A time as a process wrote it: an ISO-8601 text, or milliseconds since
/// the epoch (`readTime`).
fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    match value? {
        Value::String(text) => DateTime::parse_from_rfc3339(ou_config::js::trim(text))
            .ok()
            .map(|at| at.with_timezone(&Utc)),
        Value::Number(number) => number
            .as_f64()
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .and_then(|ms| DateTime::from_timestamp_millis(ms as i64)),
        _ => None,
    }
    .and_then(|at| DateTime::from_timestamp_millis(at.timestamp_millis()))
    .filter(|at| at.timestamp_millis() > 0)
}

/// A process as written, or `None` without a role, a host or when it was
/// last seen (`parseFleetProcess`).
pub fn parse_fleet_process(value: &Value) -> Option<FleetProcess> {
    let record = value.as_object()?;
    let text = |key: &str, max: usize| {
        record
            .get(key)
            .and_then(Value::as_str)
            .and_then(|text| bounded_text(text, max))
    };
    let role = record.get("role").and_then(Value::as_str)?;
    if !FLEET_ROLES.contains(&role) {
        return None;
    }
    Some(FleetProcess {
        role: role.to_string(),
        hostname: text("hostname", FLEET_PROCESS_MAX_HOSTNAME_LENGTH)?,
        version: text("version", FLEET_PROCESS_MAX_VERSION_LENGTH),
        git_sha: text("gitSha", FLEET_PROCESS_MAX_VERSION_LENGTH),
        started_at: read_time(record.get("startedAt")).map(iso),
        last_seen_at: iso(read_time(record.get("lastSeenAt"))?),
    })
}

/// The process written under `field`, unseen for less than a day; `None`
/// for anything else (`FleetProcessRegistry.parse`).
pub fn parse_entry(field: &str, value: &str, now: DateTime<Utc>) -> Option<FleetProcess> {
    let process = parse_fleet_process(&serde_json::from_str(value).ok()?)?;
    let unseen_for = (now - process.last_seen()?).num_milliseconds();
    (field == process.field() && unseen_for <= FLEET_PROCESS_FORGET_AFTER_MS).then_some(process)
}

/// What a process says of itself, seen `now`; `None` when it names no host
/// (`FleetProcessRegistry.toProcess`).
pub fn process_seen_now(
    role: &str,
    hostname: &str,
    version: Option<&str>,
    git_sha: Option<&str>,
    started_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<FleetProcess> {
    Some(FleetProcess {
        role: role.to_string(),
        hostname: bounded_text(hostname, FLEET_PROCESS_MAX_HOSTNAME_LENGTH)?,
        version: release_or_null(version),
        git_sha: release_or_null(git_sha),
        started_at: started_at.map(iso),
        last_seen_at: iso(now),
    })
}

/// Two hostnames in the order a reader's locale sorts them, near enough
/// (`localeCompare`): letters before their case.
fn locale_order(left: &str, right: &str) -> Ordering {
    left.to_lowercase()
        .cmp(&right.to_lowercase())
        .then_with(|| left.cmp(right))
}

/// By role, in the order a page lists them, then by hostname (`compareFleetProcesses`).
fn page_order(left: &FleetProcess, right: &FleetProcess) -> Ordering {
    let index = |role: &str| FLEET_ROLES.iter().position(|known| *known == role);
    index(&left.role)
        .cmp(&index(&right.role))
        .then_with(|| locale_order(&left.hostname, &right.hostname))
}

/// The newest seen first (`newestFirst`).
fn newest_first(left: &FleetProcess, right: &FleetProcess) -> Ordering {
    right.last_seen().cmp(&left.last_seen())
}

/// The processes, running and stopped, with the releases they run
/// (`summarizeFleetProcesses`).
pub fn summarize(
    processes: Vec<FleetProcess>,
    now: DateTime<Utc>,
    source: &'static str,
    unavailable_reason: Option<String>,
) -> FleetProcessesAnswer {
    let mut running = Vec::new();
    let mut stopped = Vec::new();
    for process in processes {
        let Some(last_seen) = process.last_seen() else {
            continue;
        };
        let unseen_for = (now - last_seen).num_milliseconds();
        if unseen_for <= FLEET_PROCESS_STALE_AFTER_MS {
            running.push(process);
        } else if unseen_for <= FLEET_PROCESS_FORGET_AFTER_MS {
            stopped.push(process);
        }
    }
    let is_truncated =
        running.len() > FLEET_PROCESS_MAX_LISTED || stopped.len() > FLEET_PROCESS_MAX_LISTED;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for process in &running {
        if let Some(version) = &process.version {
            *counts.entry(version.clone()).or_default() += 1;
        }
    }
    let mut versions: Vec<FleetVersionCount> = counts
        .into_iter()
        .map(|(version, processes)| FleetVersionCount { version, processes })
        .collect();
    versions.sort_by(|left, right| {
        right
            .processes
            .cmp(&left.processes)
            .then_with(|| locale_order(&left.version, &right.version))
    });
    running.sort_by(newest_first);
    running.truncate(FLEET_PROCESS_MAX_LISTED);
    running.sort_by(page_order);
    stopped.sort_by(newest_first);
    stopped.truncate(FLEET_PROCESS_MAX_LISTED);
    FleetProcessesAnswer {
        source,
        unavailable_reason,
        processes: running,
        stopped_reporting: stopped,
        is_mixed_versions: versions.len() > 1,
        versions,
        is_truncated,
        report_every_seconds: FLEET_PROCESS_REPORT_EVERY_MS / 1000,
        stale_after_seconds: FLEET_PROCESS_STALE_AFTER_MS / 1000,
    }
}

/// The processes `entries` of the hash hold, but `own`, which says itself
/// now, and `others` known elsewhere, where the hash holds none newer of
/// the same role and host (`FleetProcessRegistry.read`).
pub fn fleet_of(
    entries: &HashMap<String, String>,
    own: Option<FleetProcess>,
    others: Vec<FleetProcess>,
    now: DateTime<Utc>,
) -> Vec<FleetProcess> {
    let own_field = own.as_ref().map(FleetProcess::field);
    let mut by_field: BTreeMap<String, FleetProcess> = BTreeMap::new();
    for (field, value) in entries {
        if Some(field) == own_field.as_ref() {
            continue;
        }
        if let Some(process) = parse_entry(field, value, now) {
            by_field.insert(field.clone(), process);
        }
    }
    for process in others {
        let field = process.field();
        if Some(&field) == own_field.as_ref() {
            continue;
        }
        let is_newer = by_field
            .get(&field)
            .is_none_or(|known| process.last_seen() > known.last_seen());
        if is_newer {
            by_field.insert(field, process);
        }
    }
    let mut processes: Vec<FleetProcess> = by_field.into_values().collect();
    processes.extend(own);
    processes
}

/// Which server answers `INFO`, and its own release (`readServerRelease`):
/// Valkey keeps `redis_version` at the Redis release it forked from, so its
/// own is `valkey_version`.
pub fn server_release(info: &str) -> Option<Value> {
    let mut fields: HashMap<&str, &str> = HashMap::new();
    for line in info.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            if !name.is_empty() {
                fields.insert(name, value);
            }
        }
    }
    let release = |name: &str| {
        fields
            .get(name)
            .and_then(|value| bounded_text(value, MAX_RELEASE_LENGTH))
    };
    let valkey_version = release("valkey_version");
    let version = valkey_version
        .clone()
        .or_else(|| release("redis_version"))?;
    let engine = match release("server_name") {
        Some(name) => name.to_lowercase(),
        None if valkey_version.is_some() => "valkey".to_string(),
        None => "redis".to_string(),
    };
    Some(json!({ "engine": engine, "version": version }))
}

/// Why Valkey could not be read, without the credentials a URL can carry.
fn scrubbed(reason: &str) -> String {
    reason
        .split(' ')
        .map(redact_url_credentials)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The global Runners, as their last check-ins left them: those that
/// checked in in the last day, by the host their `hostInfo` names.
pub async fn read_global_runners(pool: &PgPool) -> Vec<FleetProcess> {
    let rows = sqlx::query_as::<_, (Option<String>, Option<String>, Option<DateTime<Utc>>)>(
        r#"SELECT CASE WHEN jsonb_typeof("hostInfo"->'hostname') = 'string'
                       THEN "hostInfo"->>'hostname' END AS "hostname",
                  "agentVersion", "lastAlive"
             FROM "Runner"
            WHERE "deletedAt" IS NULL AND "isGlobalRunner" = true
              AND "lastAlive" > now() - interval '1 day'"#,
    )
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|(hostname, version, last_alive)| {
                process_seen_now(
                    "runner",
                    hostname.as_deref()?,
                    version.as_deref(),
                    None,
                    None,
                    last_alive?,
                )
            })
            .collect(),
        Err(err) => {
            tracing::debug!(error = %err, "OneUptime Health: the global Runners could not be read");
            Vec::new()
        }
    }
}

/// What a running-processes answer is made of: what the hash holds, or why
/// it could not be read; this process; the Runners; Valkey's release.
#[derive(Debug, Clone)]
pub struct FleetReading {
    /// The hash's entries, or why they could not be read.
    pub entries: Result<HashMap<String, String>, String>,
    /// This process, as it says itself now.
    pub own: Option<FleetProcess>,
    /// The global Runners.
    pub runners: Vec<FleetProcess>,
    /// Valkey's release (`{engine, version}`).
    pub valkey: Option<Value>,
}

/// The answer from what was read, at `now` (`getFleetProcesses`).
pub fn running_processes_answer(reading: FleetReading, now: DateTime<Utc>) -> Value {
    let answer = match reading.entries {
        Ok(entries) => summarize(
            fleet_of(&entries, reading.own, reading.runners, now),
            now,
            SOURCE_FLEET,
            None,
        ),
        Err(reason) => summarize(
            reading.own.into_iter().collect(),
            now,
            SOURCE_THIS_PROCESS,
            Some(scrubbed(&reason)),
        ),
    };
    let mut value = serde_json::to_value(answer).unwrap_or_else(|_| json!({}));
    if let Some(fields) = value.as_object_mut() {
        fields.insert("valkey".to_string(), reading.valkey.unwrap_or(Value::Null));
    }
    value
}

/// The entries of the hash at `key` (the processes' [`FLEET_PROCESSES_KEY`])
/// and Valkey's release, or why the hash could not be read.
pub async fn read_valkey(
    cache: Option<&ValkeyCacheBackend>,
    key: &str,
) -> (Result<HashMap<String, String>, String>, Option<Value>) {
    let Some(valkey) = cache else {
        return (Err("Valkey is not connected.".to_string()), None);
    };
    let (entries, info) = tokio::join!(
        tokio::time::timeout(FLEET_PROCESS_READ_TIMEOUT, valkey.hash_entries(key)),
        tokio::time::timeout(FLEET_PROCESS_READ_TIMEOUT, valkey.server_info()),
    );
    let entries = match entries {
        Ok(Ok(entries)) => Ok(entries),
        Ok(Err(err)) => Err(format!(
            "Valkey could not be read ({err}), so the other OneUptime processes cannot be listed."
        )),
        Err(_) => Err(
            "Valkey could not be read (Valkey did not answer in time), so the other OneUptime processes cannot be listed."
                .to_string(),
        ),
    };
    let valkey_release = match info {
        Ok(Ok(info)) => server_release(&info),
        _ => {
            tracing::debug!("OneUptime Health: could not read the release of Valkey");
            None
        }
    };
    (entries, valkey_release)
}

/// The name of this machine, as Node's `os.hostname()` gives it: the
/// kernel's host name, else `HOSTNAME`, else nothing.
pub fn machine_hostname() -> String {
    [
        std::fs::read_to_string("/proc/sys/kernel/hostname").ok(),
        std::env::var("HOSTNAME").ok(),
    ]
    .into_iter()
    .flatten()
    .map(|name| name.trim_end_matches(['\n', '\r']).to_string())
    .find(|name| !name.is_empty())
    .unwrap_or_default()
}

/// The answer of `GET /api/admin/health/running-processes` for `state`.
pub async fn collect_running_processes(state: &AdminState) -> Value {
    let now = Utc::now();
    let settings = state.health_settings();
    let running_for = chrono::Duration::from_std(state.started_at.elapsed()).unwrap_or_default();
    let own = process_seen_now(
        fleet_role_of_app_role(&settings.app_role),
        &machine_hostname(),
        Some(state.app_version()),
        settings.git_sha.as_deref(),
        Some(now - running_for),
        now,
    );
    let cache = state.cache_backend().and_then(|cache| cache.as_valkey());
    let (entries, valkey) = read_valkey(cache, FLEET_PROCESSES_KEY).await;
    if let (Some(cache), Ok(entries)) = (cache, &entries) {
        let own_field = own.as_ref().map(FleetProcess::field);
        if let Err(err) = forget_invalid_fleet_processes(
            cache,
            FLEET_PROCESSES_KEY,
            entries,
            own_field.as_deref(),
            now,
        )
        .await
        {
            // Taken out by the next prune or read.
            tracing::debug!(
                "Could not take what is no process out of the running OneUptime processes: {err}"
            );
        }
    }
    let runners = match (&entries, state.postgres_pool()) {
        (Ok(_), Some(pool)) => read_global_runners(pool).await,
        _ => Vec::new(),
    };
    running_processes_answer(
        FleetReading {
            entries,
            own,
            runners,
            valkey,
        },
        now,
    )
}

// ---------------------------------------------------------------------------
// Saying that this process runs (`FleetProcessRegistry.start`, `record`,
// `prune`, `stop`)
// ---------------------------------------------------------------------------

/// How long the hash outlives its last write: a day and an hour
/// (`KEY_TTL_SECONDS`).
pub const FLEET_PROCESSES_KEY_TTL: Duration = Duration::from_secs(90_720);
/// A process prunes the hash once every this many reports: once an hour
/// (`PRUNE_EVERY_REPORTS`).
pub const FLEET_PROCESS_PRUNE_EVERY_REPORTS: u32 = 60;

/// What a process says of itself (`FleetProcessReport`): when it was last
/// seen is when it says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetProcessReport {
    /// One of [`FLEET_ROLES`].
    pub role: String,
    /// Its pod's or container's name.
    pub hostname: String,
    /// The release it runs.
    pub version: Option<String>,
    /// The commit its image was built from.
    pub git_sha: Option<String>,
    /// When it started.
    pub started_at: Option<DateTime<Utc>>,
}

impl FleetProcessReport {
    /// The process as the hash keeps it, seen `now`; `None` when it names no
    /// host (`toProcess`).
    pub fn seen(&self, now: DateTime<Utc>) -> Option<FleetProcess> {
        process_seen_now(
            &self.role,
            &self.hostname,
            self.version.as_deref(),
            self.git_sha.as_deref(),
            self.started_at,
            now,
        )
    }
}

/// What a call to Valkey answered, or why it failed: it did not answer in
/// [`FLEET_PROCESS_READ_TIMEOUT`] too.
pub(crate) async fn within_time<T>(
    call: impl std::future::Future<Output = Result<T, CacheError>>,
) -> Result<T, String> {
    match tokio::time::timeout(FLEET_PROCESS_READ_TIMEOUT, call).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("Valkey did not answer in time".to_string()),
    }
}

/// Says in the hash at `key` that `report`'s process runs, seen `now`; the
/// hash is kept a day and an hour from then (`FleetProcessRegistry.record`).
pub async fn record_fleet_process(
    valkey: &ValkeyCacheBackend,
    key: &str,
    report: &FleetProcessReport,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let Some(process) = report.seen(now) else {
        return Ok(());
    };
    let value = serde_json::to_string(&process).map_err(|err| err.to_string())?;
    within_time(valkey.hash_set_with_expiry(key, &process.field(), &value, FLEET_PROCESSES_KEY_TTL))
        .await
}

/// Takes `fields` out of the hash at `key` (`forget`): how many were there.
async fn forget(valkey: &ValkeyCacheBackend, key: &str, fields: &[String]) -> Result<u64, String> {
    if fields.is_empty() {
        return Ok(0);
    }
    within_time(valkey.hash_delete(key, fields)).await
}

/// The fields of `entries` that hold no process seen in the last day, but
/// `own_field`, which its process says itself (`FleetProcessRegistry.parse`).
fn forgotten_fields(
    entries: &HashMap<String, String>,
    own_field: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<String> {
    let mut fields: Vec<String> = entries
        .iter()
        .filter(|(field, value)| {
            Some(field.as_str()) != own_field && parse_entry(field, value, now).is_none()
        })
        .map(|(field, _)| field.clone())
        .collect();
    fields.sort();
    fields
}

/// Takes out of the hash at `key` what `entries`, read from it, hold that is
/// no process seen in the last day, but `own_field` (as
/// `FleetProcessRegistry.read` does): how many it took out.
pub async fn forget_invalid_fleet_processes(
    valkey: &ValkeyCacheBackend,
    key: &str,
    entries: &HashMap<String, String>,
    own_field: Option<&str>,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    forget(valkey, key, &forgotten_fields(entries, own_field, now)).await
}

/// Takes out of the hash at `key` what is unseen for a day, or is not a
/// process (`FleetProcessRegistry.prune`): how many it took out.
pub async fn prune_fleet_processes(
    valkey: &ValkeyCacheBackend,
    key: &str,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let entries = within_time(valkey.hash_entries(key)).await?;
    forget_invalid_fleet_processes(valkey, key, &entries, None, now).await
}

/// Takes `report`'s process out of the hash at `key`: it no longer runs
/// (`FleetProcessRegistry.stop`).
pub async fn forget_fleet_process(
    valkey: &ValkeyCacheBackend,
    key: &str,
    report: &FleetProcessReport,
) -> Result<(), String> {
    let Some(process) = report.seen(Utc::now()) else {
        return Ok(());
    };
    forget(valkey, key, &[process.field()]).await.map(|_| ())
}

/// Says in the hash at `key` that `report`'s process runs, at once and then
/// every [`FLEET_PROCESS_REPORT_EVERY_MS`]; prunes the hash once an hour;
/// and takes the process out once `stop` resolves
/// (`FleetProcessRegistry.start` and `stop`). Nothing it does fails the
/// process: what Valkey refuses is logged.
pub async fn report_fleet_process(
    valkey: Arc<ValkeyCacheBackend>,
    key: String,
    report: FleetProcessReport,
    stop: impl std::future::Future<Output = ()>,
) {
    tokio::pin!(stop);
    let mut every = tokio::time::interval(Duration::from_millis(
        u64::try_from(FLEET_PROCESS_REPORT_EVERY_MS).unwrap_or(60_000),
    ));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut reports_since_prune: u32 = 0;
    loop {
        tokio::select! {
            () = &mut stop => break,
            _ = every.tick() => {
                let recording = record_fleet_process(&valkey, &key, &report, Utc::now());
                if let Ok(Err(err)) = caught(recording).await {
                    tracing::debug!(
                        "Could not say that {} process {} runs: {err}",
                        report.role,
                        report.hostname
                    );
                }
                reports_since_prune += 1;
                if reports_since_prune >= FLEET_PROCESS_PRUNE_EVERY_REPORTS {
                    reports_since_prune = 0;
                    let pruning = prune_fleet_processes(&valkey, &key, Utc::now());
                    if let Ok(Err(err)) = caught(pruning).await {
                        tracing::debug!("Could not prune the running OneUptime processes: {err}");
                    }
                }
            }
        }
    }
    if let Err(err) = forget_fleet_process(&valkey, &key, &report).await {
        tracing::debug!(
            "Could not take this process out of the running OneUptime processes: {err}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc))
    }

    fn entry(process: &Value) -> Result<(String, String), Box<dyn std::error::Error>> {
        let parsed = parse_fleet_process(process).ok_or("a process")?;
        Ok((parsed.field(), serde_json::to_string(process)?))
    }

    #[test]
    fn a_process_is_read_as_the_node_release_reads_it() -> TestResult {
        let process = parse_fleet_process(&json!({
            "role": "probe",
            "hostname": "  probe-7c9d  ",
            "version": "18.8.0",
            "gitSha": "",
            "startedAt": 1_797_404_400_000_i64,
            "lastSeenAt": "2026-12-16T09:29:30.123456Z",
        }))
        .ok_or("a process")?;
        assert_eq!(process.hostname, "probe-7c9d");
        assert_eq!(process.git_sha, None);
        assert_eq!(
            process.started_at.as_deref(),
            Some("2026-12-16T07:00:00.000Z")
        );
        assert_eq!(process.last_seen_at, "2026-12-16T09:29:30.123Z");
        assert_eq!(process.field(), r#"["probe","probe-7c9d"]"#);
        for unread in [
            json!({ "role": "server", "hostname": "a", "lastSeenAt": "2026-12-16T09:00:00Z" }),
            json!({ "role": "app", "hostname": " ", "lastSeenAt": "2026-12-16T09:00:00Z" }),
            json!({ "role": "app", "hostname": "a", "lastSeenAt": "yesterday" }),
            json!(["app", "a"]),
        ] {
            assert_eq!(parse_fleet_process(&unread), None, "{unread}");
        }
        assert_eq!(fleet_role_of_app_role(" Worker "), "worker");
        assert_eq!(fleet_role_of_app_role("critical-worker"), "worker");
        assert_eq!(fleet_role_of_app_role("all"), "app");
        assert_eq!(fleet_role_of_app_role("api"), "app");
        assert_eq!(release_or_null(Some(" Unknown ")), None);
        assert_eq!(
            release_or_null(Some(" 18.8.0 ")),
            Some("18.8.0".to_string())
        );
        Ok(())
    }

    #[test]
    fn the_running_processes_are_this_one_what_the_hash_holds_and_the_runners() -> TestResult {
        let now = at("2026-12-16T09:30:00Z")?;
        let own = process_seen_now(
            "app",
            "app-7c9d",
            Some("18.8.0"),
            Some("abc123"),
            Some(at("2026-12-16T08:00:00Z")?),
            now,
        );
        let entries: HashMap<String, String> = [
            entry(&json!({ "role": "probe", "hostname": "probe-1", "version": "18.8.0", "lastSeenAt": "2026-12-16T09:29:00Z" }))?,
            entry(&json!({ "role": "probe", "hostname": "probe-2", "version": "18.7.0", "lastSeenAt": "2026-12-16T09:28:00Z" }))?,
            // Stopped saying so an hour ago.
            entry(&json!({ "role": "worker", "hostname": "worker-old", "version": "18.7.0", "lastSeenAt": "2026-12-16T08:30:00Z" }))?,
            // Forgotten after a day.
            entry(&json!({ "role": "worker", "hostname": "worker-gone", "lastSeenAt": "2026-12-14T08:30:00Z" }))?,
            // This process, as it said itself a minute ago: listed as it says itself now.
            entry(&json!({ "role": "app", "hostname": "app-7c9d", "version": "18.7.0", "lastSeenAt": "2026-12-16T09:29:00Z" }))?,
            // Under another process's field, or no process.
            (r#"["app","someone-else"]"#.to_string(), json!({ "role": "app", "hostname": "app-x", "lastSeenAt": "2026-12-16T09:29:00Z" }).to_string()),
            (r#"["app","broken"]"#.to_string(), "{not json".to_string()),
        ]
        .into_iter()
        .collect();
        let runners = vec![process_seen_now(
            "runner",
            "runner-1",
            Some("18.8.0"),
            None,
            None,
            at("2026-12-16T09:29:45Z")?,
        )
        .ok_or("a runner")?];
        let answer = running_processes_answer(
            FleetReading {
                entries: Ok(entries),
                own,
                runners,
                valkey: server_release("# Server\r\nredis_version:7.2.4\r\nserver_name:valkey\r\nvalkey_version:8.1.1\r\n"),
            },
            now,
        );
        assert_eq!(answer["source"], "fleet");
        assert_eq!(answer["unavailableReason"], Value::Null);
        let listed: Vec<(String, String)> = answer["processes"]
            .as_array()
            .ok_or("processes")?
            .iter()
            .map(|process| {
                (
                    process["role"].as_str().unwrap_or_default().to_string(),
                    process["hostname"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            vec![
                ("app".to_string(), "app-7c9d".to_string()),
                ("probe".to_string(), "probe-1".to_string()),
                ("probe".to_string(), "probe-2".to_string()),
                ("runner".to_string(), "runner-1".to_string()),
            ]
        );
        assert_eq!(answer["processes"][0]["version"], "18.8.0");
        assert_eq!(answer["processes"][0]["gitSha"], "abc123");
        assert_eq!(
            answer["processes"][0]["lastSeenAt"],
            "2026-12-16T09:30:00.000Z"
        );
        assert_eq!(
            answer["processes"][0]["startedAt"],
            "2026-12-16T08:00:00.000Z"
        );
        assert_eq!(answer["stoppedReporting"][0]["hostname"], "worker-old");
        assert_eq!(answer["stoppedReporting"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            answer["versions"],
            json!([
                { "version": "18.8.0", "processes": 3 },
                { "version": "18.7.0", "processes": 1 },
            ])
        );
        assert_eq!(answer["isMixedVersions"], true);
        assert_eq!(answer["isTruncated"], false);
        assert_eq!(answer["reportEverySeconds"], 60);
        assert_eq!(answer["staleAfterSeconds"], 180);
        assert_eq!(
            answer["valkey"],
            json!({ "engine": "valkey", "version": "8.1.1" })
        );
        Ok(())
    }

    #[test]
    fn without_valkey_this_process_is_listed_alone_and_says_why() -> TestResult {
        let now = at("2026-12-16T09:30:00Z")?;
        let answer = running_processes_answer(
            FleetReading {
                entries: Err(
                    "Valkey could not be read (connect to redis://default:s3cret@valkey:6379 failed), so the other OneUptime processes cannot be listed."
                        .to_string(),
                ),
                own: process_seen_now("worker", "worker-1", Some("unknown"), None, None, now),
                runners: vec![process_seen_now("runner", "runner-1", None, None, None, now)
                    .ok_or("a runner")?],
                valkey: None,
            },
            now,
        );
        assert_eq!(answer["source"], "this-process");
        assert_eq!(answer["processes"].as_array().map(Vec::len), Some(1));
        assert_eq!(answer["processes"][0]["role"], "worker");
        assert_eq!(answer["processes"][0]["version"], Value::Null);
        assert_eq!(answer["versions"], json!([]));
        assert_eq!(answer["isMixedVersions"], false);
        assert_eq!(answer["valkey"], Value::Null);
        let reason = answer["unavailableReason"].as_str().ok_or("a reason")?;
        assert!(!reason.contains("s3cret"), "{reason}");
        assert!(reason.starts_with("Valkey could not be read"), "{reason}");
        Ok(())
    }

    #[test]
    fn the_server_says_which_it_is_and_its_release() {
        assert_eq!(
            server_release("redis_version:7.2.4\nvalkey_version:8.0.1\n"),
            Some(json!({ "engine": "valkey", "version": "8.0.1" }))
        );
        assert_eq!(
            server_release("# Server\nredis_version:7.4.1\n"),
            Some(json!({ "engine": "redis", "version": "7.4.1" }))
        );
        assert_eq!(
            server_release("redis_version:7.2.4\nserver_name:Valkey\n"),
            Some(json!({ "engine": "valkey", "version": "7.2.4" }))
        );
        assert_eq!(server_release("# Server\nuptime_in_seconds:10\n"), None);
    }

    #[test]
    fn more_processes_than_are_listed_keep_the_newest() -> TestResult {
        let now = at("2026-12-16T09:30:00Z")?;
        let processes: Vec<FleetProcess> = (0..FLEET_PROCESS_MAX_LISTED + 2)
            .filter_map(|index| {
                let seen = now - chrono::Duration::milliseconds(index as i64);
                process_seen_now(
                    "worker",
                    &format!("worker-{index:04}"),
                    None,
                    None,
                    None,
                    seen,
                )
            })
            .collect();
        let answer = summarize(processes, now, SOURCE_FLEET, None);
        assert!(answer.is_truncated);
        assert_eq!(answer.processes.len(), FLEET_PROCESS_MAX_LISTED);
        assert_eq!(
            answer.processes.first().map(|p| p.hostname.as_str()),
            Some("worker-0000")
        );
        assert!(!answer.processes.iter().any(|p| p.hostname == "worker-0501"));
        Ok(())
    }

    #[test]
    fn a_process_says_itself_as_the_node_release_writes_it() -> TestResult {
        let now = at("2026-12-16T09:30:00.123456Z")?;
        let report = FleetProcessReport {
            role: "worker".to_string(),
            hostname: " oneuptime-worker-7c9d ".to_string(),
            version: Some("19.0.0".to_string()),
            git_sha: Some("unknown".to_string()),
            started_at: Some(at("2026-12-16T07:00:00Z")?),
        };
        let process = report.seen(now).ok_or("a process")?;
        assert_eq!(process.field(), r#"["worker","oneuptime-worker-7c9d"]"#);
        assert_eq!(
            serde_json::to_value(&process)?,
            json!({
                "role": "worker",
                "hostname": "oneuptime-worker-7c9d",
                "version": "19.0.0",
                "gitSha": null,
                "startedAt": "2026-12-16T07:00:00.000Z",
                "lastSeenAt": "2026-12-16T09:30:00.123Z",
            })
        );
        // What it writes reads back as the same process.
        let written = serde_json::to_string(&process)?;
        assert_eq!(parse_entry(&process.field(), &written, now), Some(process));

        let nameless = FleetProcessReport {
            hostname: "  ".to_string(),
            ..report
        };
        assert_eq!(nameless.seen(now), None);
        assert_eq!(FLEET_PROCESSES_KEY_TTL.as_secs(), 90_720);
        Ok(())
    }

    #[test]
    fn what_is_no_process_seen_in_the_last_day_is_forgotten_but_the_readers_own() -> TestResult {
        let now = at("2026-12-16T09:30:00Z")?;
        let (fresh, fresh_value) = entry(&json!({
            "role": "app", "hostname": "app-1", "lastSeenAt": "2026-12-16T09:29:00Z",
        }))?;
        let (stopped, stopped_value) = entry(&json!({
            "role": "app", "hostname": "app-2", "lastSeenAt": "2026-12-15T10:00:00Z",
        }))?;
        let (gone, gone_value) = entry(&json!({
            "role": "app", "hostname": "app-3", "lastSeenAt": "2026-12-15T09:00:00Z",
        }))?;
        let entries: HashMap<String, String> = [
            (fresh.clone(), fresh_value),
            (stopped.clone(), stopped_value.clone()),
            (gone.clone(), gone_value),
            ("not-a-process".to_string(), "{".to_string()),
            // Written under another process's field.
            (r#"["app","app-9"]"#.to_string(), stopped_value),
            (r#"["app","app-own"]"#.to_string(), "{".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            forgotten_fields(&entries, Some(r#"["app","app-own"]"#), now),
            vec![
                gone,
                r#"["app","app-9"]"#.to_string(),
                "not-a-process".to_string(),
            ]
        );
        assert_eq!(forgotten_fields(&entries, None, now).len(), 4);
        assert!(!forgotten_fields(&entries, None, now).contains(&fresh));
        assert!(!forgotten_fields(&entries, None, now).contains(&stopped));
        Ok(())
    }
}
