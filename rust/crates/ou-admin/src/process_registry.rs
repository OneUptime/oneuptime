//! Every server process writes who it is and how it is, and how each of its
//! boots ended (#14998, the Node release's `ProcessRegistry.ts`, #12763).
//!
//! A server process starts this once its routes are mounted (`ou-app`). From
//! then on:
//!
//! - every [`PROCESS_REPORT_EVERY_MS`] it rewrites its view in one hash of the
//!   server's cache ([`PROCESS_VIEWS_KEY`]), under its host and role: its release, when
//!   it started, the memory it holds against its container's limit, and its
//!   last reports' longest stall ([`StallWatch`]);
//! - at its start it pushes a start onto a list of boots
//!   ([`PROCESS_BOOTS_KEY`], the newest [`BOOTS_KEPT_AT_MOST`]), with what
//!   the boot before it on the same host last reported - the view it is
//!   about to replace - so a boot that ended without a word can be told
//!   "probably out of memory";
//! - asked to stop, it pushes "stopped" and takes its view away, at once and
//!   before it exits (`ou-app` awaits it as it drains), so a stop, a rollout
//!   or a scale to zero is never read as a crash;
//! - a boot that fails pushes "failed to start", and a server that ends on
//!   an error "crashed", each with the error's first line, redacted as a log
//!   line is ([`record_fatal_end`]): through its registry when it runs one,
//!   else through a connection of its own, for a boot that failed before it
//!   connected. Once the cause is fixed, Health > Processes still says why the
//!   boots before failed.
//!
//! Without a Valkey the server's cache ends with its process, so `ou-app` copies
//! these two keys to PostgreSQL ([`PROCESS_REGISTRY_KEYS`]), and the next process
//! goes on with the copy: how this one ended is known after it has.
//!
//! Its view also says what it reads of its own settings ([`process_config`]):
//! the runtime checks OneUptime Health makes, a fingerprint of each setting
//! every process must share ([`settings_fingerprints`]), so a pod that runs
//! with another `ENCRYPTION_SECRET` is told apart without the secret, or an
//! unkeyed hash of it, ever leaving its process, and the settings of
//! OneUptime's own it runs with at another value than their default, never a
//! secret (`ou_config::settings_list::process_settings`), so Settings >
//! Configuration can say a value that differs between roles or pods (#12880).
//!
//! Health > Processes reads both ([`read_fleet`]), with the reading process's
//! own view taken live. None of it may hold a process up: every command is
//! bounded and a failed one is dropped; with the cache away the page says that
//! the processes cannot be read.
//!
//! This release's processes have no heap limit of their own, as a Node.js
//! process has: their views say no heap, and their memory against their
//! container's limit, where it has one.

use ou_runtime::faults::caught;
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheMode, CacheStructures, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::copied_values::PgCopiedValues;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;

use crate::health_history::iso;
use crate::process_health::{
    first_line, fleet, memory_percent, read_boot_record, read_view, ProcessBootEvent,
    ProcessBootRecord, ProcessConfig, ProcessFleet, ProcessPreviousBoot, ProcessSample,
    ProcessView, PROCESS_COMPARED_SETTINGS, PROCESS_REPORT_EVERY_MS, PROCESS_SAMPLES_KEPT,
    PROCESS_VIEW_KEPT_FOR_MS,
};
use crate::runtime_config::RuntimeConfigFacts;

/// The hash of every process's view, by host and role (`PROCESS_VIEWS_KEY`).
pub const PROCESS_VIEWS_KEY: &str = "process-registry:views";
/// The list of boots, newest first (`PROCESS_BOOTS_KEY`).
pub const PROCESS_BOOTS_KEY: &str = "process-registry:boots";
/// What the next process of a server reads of this one.
pub const PROCESS_REGISTRY_KEYS: [&str; 2] = [PROCESS_VIEWS_KEY, PROCESS_BOOTS_KEY];
/// The boots kept: a day of an install's restarts, or the last of a crash
/// loop (`BOOTS_KEPT_AT_MOST`).
pub const BOOTS_KEPT_AT_MOST: usize = 400;
/// What every fingerprint is made over, with the setting's name: fixed, so
/// the same value gives the same fingerprint in every process, a Node
/// release's too (`SETTINGS_FINGERPRINT_CONTEXT`).
pub const SETTINGS_FINGERPRINT_CONTEXT: &str = "oneuptime:process-settings:v1:";

/// How long the views outlive their last write.
const VIEWS_KEY_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// How long the boots outlive their last push: twice the day they are read for.
const BOOTS_KEY_TTL: Duration = Duration::from_secs(2 * 24 * 60 * 60);
/// No command here may take longer than this (`COMMAND_TIMEOUT_MS`).
const COMMAND_TIMEOUT: Duration = Duration::from_millis(1500);
/// A fatal end is recorded within this, or not at all (`FATAL_END_TIMEOUT_MS`).
pub const FATAL_END_TIMEOUT: Duration = Duration::from_millis(2000);
/// How often the stall watch looks at the clock.
const STALL_TICK: Duration = Duration::from_millis(100);
/// The settings that are secrets: each one's fingerprint is keyed with the
/// secret itself.
const SECRET_SETTINGS: [&str; 2] = ["ENCRYPTION_SECRET", "ONEUPTIME_SECRET"];

/// Where the views and the boots are kept: the Node release's keys, or a
/// test's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRegistryKeys {
    /// The hash of views.
    pub views: String,
    /// The list of boots.
    pub boots: String,
}

impl Default for ProcessRegistryKeys {
    fn default() -> Self {
        Self {
            views: PROCESS_VIEWS_KEY.to_string(),
            boots: PROCESS_BOOTS_KEY.to_string(),
        }
    }
}

/// Who this process is (`ProcessIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIdentity {
    /// Random, one per start of the process: 8 bytes in hex.
    pub boot_id: String,
    /// Its pod's name on Kubernetes (`POD_NAME`), else its machine's.
    pub hostname: String,
    /// Its `APP_ROLE`.
    pub role: String,
    /// The release it runs; "unknown" when it cannot say.
    pub version: String,
    /// `GIT_SHA`, the commit its image was built from.
    pub build: Option<String>,
    /// When it started.
    pub started_at: DateTime<Utc>,
}

impl ProcessIdentity {
    /// This process, as `env` says it runs `role`: a new boot id.
    pub fn new(role: &str, version: &str, env: &EnvSource, started_at: DateTime<Utc>) -> Self {
        let hostname = env
            .get_non_empty("POD_NAME")
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(crate::fleet_processes::machine_hostname);
        let version = version.trim();
        Self {
            boot_id: uuid::Uuid::new_v4()
                .simple()
                .to_string()
                .chars()
                .take(16)
                .collect(),
            hostname,
            role: role.to_string(),
            version: if version.is_empty() {
                "unknown".to_string()
            } else {
                version.to_string()
            },
            build: env
                .get_non_empty("GIT_SHA")
                .map(|sha| sha.trim().to_string())
                .filter(|sha| !sha.is_empty() && sha != "unknown")
                .map(|sha| sha.chars().take(100).collect()),
            started_at,
        }
    }

    /// The field of its host's view: its name and its role (`getViewField`).
    pub fn view_field(&self) -> String {
        format!("{}|{}", self.hostname, self.role)
    }

    /// How it ended at `at` on `error` (`recordFatalEnd`): the error's first
    /// line, redacted as a log line is.
    pub fn fatal_record(&self, end: FatalEnd, at: DateTime<Utc>, error: &str) -> ProcessBootRecord {
        ProcessBootRecord {
            error: first_line(error)
                .map(|line| ou_log_redaction::scrub_secrets_from_message(&line)),
            ..self.record(end.event(), at, None)
        }
    }

    fn record(
        &self,
        event: ProcessBootEvent,
        at: DateTime<Utc>,
        previous: Option<ProcessPreviousBoot>,
    ) -> ProcessBootRecord {
        ProcessBootRecord {
            boot_id: self.boot_id.clone(),
            hostname: self.hostname.clone(),
            role: self.role.clone(),
            version: self.version.clone(),
            started_at: iso(self.started_at),
            at: iso(at),
            event,
            error: None,
            previous,
        }
    }
}

/// How a process ended on an error (`ProcessEnd.FailedToStart`, `Crashed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatalEnd {
    /// Its boot failed.
    FailedToStart,
    /// It was serving, and ended on an error.
    Crashed,
}

impl FatalEnd {
    fn event(self) -> ProcessBootEvent {
        match self {
            Self::FailedToStart => ProcessBootEvent::FailedToStart,
            Self::Crashed => ProcessBootEvent::Crashed,
        }
    }
}

/// Each compared setting as the process reads it, its default included, so
/// a setting left unset and one set to its default agree (`readSetting`).
fn read_setting(env: &EnvSource, name: &str) -> String {
    let value = env.get(name).unwrap_or_default();
    match name {
        "ENCRYPTION_SECRET" if value.is_empty() => "secret".to_string(),
        "DATABASE_NAME" if value.is_empty() => "oneuptimedb".to_string(),
        "CLICKHOUSE_DATABASE" if value.is_empty() => "oneuptime".to_string(),
        "HTTP_PROTOCOL" => if value == "https" { "https" } else { "http" }.to_string(),
        "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY" => value.trim().to_string(),
        _ => value.to_string(),
    }
}

/// 64 bits of an HMAC-SHA256 of `message` keyed with `key`, in hex.
fn fingerprint(key: &[u8], message: &[u8]) -> String {
    ou_crypto::hmac_sha256_hex(key, message)
        .chars()
        .take(16)
        .collect()
}

/// A fingerprint of each setting every process must share
/// ([`PROCESS_COMPARED_SETTINGS`]), as the Node release made them
/// (`getSettingsFingerprints`): 64 bits of an HMAC-SHA256, equal in two
/// processes when the setting is. A secret's is keyed with the secret
/// itself, over a fixed text and the setting's name: it says nothing of the
/// secret to whoever does not hold it, and is no hash of it anyone can look
/// up. Neither a value nor an unkeyed hash of a secret is ever in it.
pub fn settings_fingerprints(env: &EnvSource) -> BTreeMap<String, String> {
    PROCESS_COMPARED_SETTINGS
        .iter()
        .map(|(name, _)| {
            let value = read_setting(env, name);
            let context = format!("{SETTINGS_FINGERPRINT_CONTEXT}{name}");
            let made = if SECRET_SETTINGS.contains(name) {
                fingerprint(value.as_bytes(), context.as_bytes())
            } else {
                fingerprint(context.as_bytes(), value.as_bytes())
            };
            ((*name).to_string(), made)
        })
        .collect()
}

/// What this process reads of its own settings (`getConfig`): the runtime
/// checks OneUptime Health makes, with a fingerprint of each setting every
/// process must share, and the settings of OneUptime's own it runs with at
/// another value than their default.
pub fn process_config(env: &EnvSource) -> ProcessConfig {
    let facts = RuntimeConfigFacts::from_env(env);
    ProcessConfig {
        is_tls_verify_disabled: facts.is_tls_verify_disabled,
        is_encryption_secret_shipped: facts.is_encryption_secret_shipped,
        is_development: facts.is_development,
        invalid_env_vars: invalid_env_vars(),
        fingerprints: settings_fingerprints(env),
        // What it runs with, for Settings > Configuration (#12880).
        settings: Some(ou_config::settings_list::process_settings(env)),
    }
}

/// The settings this process found invalid so far, by name: read again at
/// every report, as a setting found invalid after the start is in the next
/// one (`getEnvironmentConfigWarnings`).
fn invalid_env_vars() -> Vec<String> {
    let mut names = ou_config::invalid_settings();
    names.sort();
    names.dedup();
    names
}

/// The memory this process holds, its resident set (`VmRSS` of
/// `/proc/self/status`); `None` where it cannot be read.
pub fn resident_bytes() -> Option<u64> {
    resident_bytes_of(&std::fs::read_to_string("/proc/self/status").ok()?)
}

fn resident_bytes_of(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .trim()
        .strip_suffix("kB")?
        .trim()
        .parse::<u64>()
        .ok()
        .map(|kilobytes| kilobytes * 1024)
}

/// The memory limit of the container this process runs in, or `None` when
/// it has none - or none this process can read - as the Node release read
/// it (`MemoryUtil.getContainerMemoryLimitInBytes`): the `memory.max` of the
/// cgroup `/proc/self/cgroup` names, the one at the root of `/sys/fs/cgroup`,
/// then cgroup v1's limit. "max", and cgroup v1's 9223372036854771712, mean
/// none: a limit is digits only, fewer than 16 of them.
pub fn container_memory_limit_bytes(read: impl Fn(&str) -> Option<String>) -> Option<u64> {
    let own_cgroup = read("/proc/self/cgroup")
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("0::"))
                .map(|path| path.trim().to_string())
        })
        .unwrap_or_default();
    [
        format!("/sys/fs/cgroup{own_cgroup}/memory.max"),
        "/sys/fs/cgroup/memory.max".to_string(),
        "/sys/fs/cgroup/memory/memory.limit_in_bytes".to_string(),
    ]
    .iter()
    .filter_map(|path| read(path.as_str()))
    .find_map(|value| {
        let value = value.trim();
        (!value.is_empty() && value.len() < 16 && value.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| value.parse::<u64>().ok())
            .flatten()
            .filter(|limit| *limit > 0)
    })
}

/// The longest this process's runtime held a task up since it was last
/// asked (`EventLoopStalls`): a task that wakes every 100 ms notes how late
/// it woke. While every worker thread is busy, or one blocks, requests and
/// jobs wait as long.
#[derive(Debug, Default)]
pub struct StallWatch {
    longest_ms: AtomicU64,
}

impl StallWatch {
    /// Notes a stall of `stall`.
    pub fn note(&self, stall: Duration) {
        let ms = u64::try_from(stall.as_millis()).unwrap_or(u64::MAX);
        self.longest_ms.fetch_max(ms, Ordering::Relaxed);
    }

    /// The longest stall since the last time this was asked, in ms.
    pub fn take(&self) -> u64 {
        self.longest_ms.swap(0, Ordering::Relaxed)
    }

    /// Looks at the clock every [`STALL_TICK`], until the task is dropped.
    pub async fn watch(self: Arc<Self>) {
        loop {
            let due = tokio::time::Instant::now() + STALL_TICK;
            tokio::time::sleep_until(due).await;
            self.note(tokio::time::Instant::now().saturating_duration_since(due));
        }
    }
}

/// This process's own record in the server's cache (`ProcessRegistry`).
pub struct ProcessRegistry {
    identity: ProcessIdentity,
    config: ProcessConfig,
    cache: Arc<dyn CacheBackend>,
    keys: ProcessRegistryKeys,
    memory_limit_bytes: Option<u64>,
    stalls: Arc<StallWatch>,
    samples: Mutex<Vec<ProcessSample>>,
    stopped: tokio::sync::OnceCell<()>,
}

impl fmt::Debug for ProcessRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessRegistry")
            .field("identity", &self.identity)
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

/// The registry this process runs, once started: Health > Processes takes
/// its own view from it, live.
static RUNNING: OnceLock<Arc<ProcessRegistry>> = OnceLock::new();

/// The registry this process runs, once [`start`] started it.
pub fn running() -> Option<Arc<ProcessRegistry>> {
    RUNNING.get().cloned()
}

/// Whether this process is a server process, which keeps its record.
static RECORDS_ITSELF: AtomicBool = AtomicBool::new(false);

/// Says that this process is a server process, which keeps its record, as
/// the Node release's `App/Index.ts` alone started `ProcessRegistry`: the
/// `oneuptime` binary says so as it runs. A test's composition never does,
/// so tests leave no process in the Valkey they share, where it would be
/// read as one that keeps restarting.
pub fn record_this_process() {
    RECORDS_ITSELF.store(true, Ordering::Relaxed);
}

/// Whether [`record_this_process`] said this process is a server process.
pub fn records_itself() -> bool {
    RECORDS_ITSELF.load(Ordering::Relaxed)
}

/// Starts this process's record (`ProcessRegistry.start`), where
/// [`record_this_process`] said it is a server process: its start, then
/// its view every [`PROCESS_REPORT_EVERY_MS`] until `stop` resolves, then
/// "stopped". Once per process: a second call does nothing. Returns at
/// once; the writes go on in the background, and none can fail the boot.
pub fn start(registry: ProcessRegistry, stop: impl Future<Output = ()> + Send + 'static) {
    if !RECORDS_ITSELF.load(Ordering::Relaxed) {
        return;
    }
    let registry = Arc::new(registry);
    if RUNNING.set(Arc::clone(&registry)).is_err() {
        return;
    }
    tokio::spawn(registry.run(stop));
}

impl ProcessRegistry {
    /// The record of `identity`, written to `cache` under `keys`.
    pub fn new(
        identity: ProcessIdentity,
        config: ProcessConfig,
        cache: impl CacheBackend + 'static,
        keys: ProcessRegistryKeys,
    ) -> Self {
        Self {
            identity,
            config,
            cache: Arc::new(cache),
            keys,
            memory_limit_bytes: container_memory_limit_bytes(|path| {
                std::fs::read_to_string(path).ok()
            }),
            stalls: Arc::new(StallWatch::default()),
            samples: Mutex::new(Vec::new()),
            stopped: tokio::sync::OnceCell::new(),
        }
    }

    /// Who this process is.
    pub fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    /// The keys it writes under.
    pub fn keys(&self) -> &ProcessRegistryKeys {
        &self.keys
    }

    /// Its stall watch.
    pub fn stalls(&self) -> &Arc<StallWatch> {
        &self.stalls
    }

    /// This process's view as it stands at `now`: the reports taken so far,
    /// and the memory it holds now (`getOwnView`).
    pub fn own_view(&self, now: DateTime<Utc>) -> ProcessView {
        ProcessView {
            boot_id: self.identity.boot_id.clone(),
            hostname: self.identity.hostname.clone(),
            role: self.identity.role.clone(),
            version: self.identity.version.clone(),
            started_at: iso(self.identity.started_at),
            reported_at: iso(now),
            heap_used_bytes: None,
            heap_limit_bytes: None,
            rss_bytes: resident_bytes(),
            memory_limit_bytes: self.memory_limit_bytes,
            longest_gc_pause_ms: None,
            samples: self.samples.lock().clone(),
            build: self.identity.build.clone(),
            // Read at every report, as the Node release's `getConfig` was.
            config: Some(ProcessConfig {
                invalid_env_vars: invalid_env_vars(),
                ..self.config.clone()
            }),
        }
    }

    /// What this report adds: the memory the process holds now, against its
    /// container's limit, and the longest stall since the last report.
    fn take_sample(&self) {
        let mut samples = self.samples.lock();
        samples.push(ProcessSample {
            heap_percent: None,
            memory_percent: memory_percent(None, None, resident_bytes(), self.memory_limit_bytes),
            longest_stall_ms: self.stalls.take(),
        });
        let surplus = samples.len().saturating_sub(PROCESS_SAMPLES_KEPT);
        samples.drain(..surplus);
    }

    /// One report at `now` (`report`): the sample since the last one, then
    /// the view, written.
    pub async fn report(&self, now: DateTime<Utc>) -> Result<(), String> {
        if self.stopped.initialized() {
            return Ok(());
        }
        self.take_sample();
        let view = serde_json::to_string(&self.own_view(now)).map_err(|err| err.to_string())?;
        bounded(self.cache.hash_set_with_expiry(
            &self.keys.views,
            &self.identity.view_field(),
            &view,
            VIEWS_KEY_TTL,
        ))
        .await
    }

    /// The start at `now`, with what the boot before it on this host last
    /// reported: the view it is about to replace (`announceStart`).
    pub async fn announce_start(&self, now: DateTime<Utc>) -> Result<(), String> {
        let views = bounded(self.cache.hash_entries(&self.keys.views)).await?;
        let previous = views
            .get(&self.identity.view_field())
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .as_ref()
            .and_then(read_view)
            .filter(|before| before.boot_id != self.identity.boot_id)
            .map(|before| ProcessPreviousBoot {
                memory_percent: before.memory_percent(),
                boot_id: before.boot_id,
                version: before.version,
                started_at: before.started_at,
                reported_at: before.reported_at,
            });
        self.push(
            &self
                .identity
                .record(ProcessBootEvent::Started, now, previous),
        )
        .await
    }

    /// Asked to stop: "stopped", and the view taken away, once
    /// (`recordStopped`). A second call waits for the first, and a process
    /// that ended on an error said so already ([`Self::record_fatal_end`]).
    pub async fn record_stopped(&self) {
        let stopped = self
            .identity
            .record(ProcessBootEvent::Stopped, Utc::now(), None);
        self.end_with(stopped).await;
    }

    /// Ends on `error` (`recordFailedStart`, `recordCrash`): "failed to
    /// start" or "crashed" with the error's first line, and the view taken
    /// away, once. The stop that follows writes nothing more.
    pub async fn record_fatal_end(&self, end: FatalEnd, error: &str) {
        let ended = self.identity.fatal_record(end, Utc::now(), error);
        self.end_with(ended).await;
    }

    /// How this process ended, once: `record` pushed, and the view taken away.
    async fn end_with(&self, record: ProcessBootRecord) {
        self.stopped
            .get_or_init(|| async {
                if let Err(err) = self.push(&record).await {
                    tracing::debug!("Could not record how this process ends: {err}");
                }
                let field = [self.identity.view_field()];
                if let Err(err) = bounded(self.cache.hash_delete(&self.keys.views, &field)).await {
                    tracing::debug!("Could not take this process's view away: {err}");
                }
            })
            .await;
    }

    async fn push(&self, record: &ProcessBootRecord) -> Result<(), String> {
        push_boot(&self.cache, &self.keys, record).await
    }

    /// The start, then a report every [`PROCESS_REPORT_EVERY_MS`] until
    /// `stop`, then "stopped".
    pub async fn run(self: Arc<Self>, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        let watch = tokio::spawn(Arc::clone(&self.stalls).watch());
        if let Ok(Err(err)) = caught(self.announce_start(Utc::now())).await {
            tracing::debug!("Could not record this process's start: {err}");
        }
        let mut every = tokio::time::interval(Duration::from_millis(
            u64::try_from(PROCESS_REPORT_EVERY_MS).unwrap_or(10_000),
        ));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = &mut stop => break,
                _ = every.tick() => {
                    if let Ok(Err(err)) = caught(self.report(Utc::now())).await {
                        tracing::debug!("Could not write this process's view: {err}");
                    }
                }
            }
        }
        watch.abort();
        self.record_stopped().await;
    }
}

/// `record` pushed onto the boots, the newest [`BOOTS_KEPT_AT_MOST`] kept.
async fn push_boot(
    cache: &dyn CacheBackend,
    keys: &ProcessRegistryKeys,
    record: &ProcessBootRecord,
) -> Result<(), String> {
    let text = serde_json::to_string(record).map_err(|err| err.to_string())?;
    bounded(cache.list_push_front_kept(&keys.boots, &text, BOOTS_KEPT_AT_MOST, BOOTS_KEY_TTL)).await
}

/// Adds `record` to the copy of the boots in the database `pool` connects to: a process that
/// never came to have the server's own cache says there how it ended, where the next one reads it.
async fn push_boot_to_the_copy(
    pool: &PgPool,
    keys: &ProcessRegistryKeys,
    record: &ProcessBootRecord,
) -> Result<(), String> {
    let copies = PgCopiedValues::new(pool.clone());
    let own = LocalCacheBackend::new(10).with_a_copy_of([""]);
    let kept = copies.read_one(&keys.boots).await;
    own.take_back(kept.map_err(|err| err.to_string())?.into_iter().collect());
    push_boot(&own, keys, record).await?;
    let changed = own.changed();
    let written = copies.write(&changed).await;
    written.map_err(|err| err.to_string())
}

/// Whether this process said how it ended on an error already.
static FATAL_END_RECORDED: AtomicBool = AtomicBool::new(false);

/// Records that this server process ends on `error` (Node's
/// `ProcessRegistry.recordFailedStart` and `recordCrash`, #12763), where
/// [`record_this_process`] said it is one, and once: through its registry
/// when it runs one, else, for a boot that failed before it connected, through
/// a Valkey connection of its own, made from `env`, or without a Valkey in the
/// database `pool` connects to. At most [`FATAL_END_TIMEOUT`]; a record that
/// cannot be written is dropped, and never what fails the exit.
pub async fn record_fatal_end(
    env: &EnvSource,
    pool: &PgPool,
    role: &str,
    version: &str,
    end: FatalEnd,
    error: &str,
) {
    if !records_itself() || FATAL_END_RECORDED.swap(true, Ordering::Relaxed) {
        return;
    }
    record_fatal_end_under(
        env,
        pool,
        &ProcessRegistryKeys::default(),
        running(),
        ProcessIdentity::new(role, version, env, crate::own_work::process_started_at()),
        end,
        error,
    )
    .await;
}

/// [`record_fatal_end`] under `keys`: through `registry` when there is one, else as `identity`.
pub async fn record_fatal_end_under(
    env: &EnvSource,
    pool: &PgPool,
    keys: &ProcessRegistryKeys,
    registry: Option<Arc<ProcessRegistry>>,
    identity: ProcessIdentity,
    end: FatalEnd,
    error: &str,
) {
    let record = async {
        if let Some(registry) = registry {
            registry.record_fatal_end(end, error).await;
            return Ok(());
        }
        let ended = identity.fatal_record(end, Utc::now(), error);
        match CacheMode::from_env(env).map_err(|err| err.to_string())? {
            CacheMode::Valkey { url, tls } => {
                let valkey = ValkeyCacheBackend::connect_with_tls(&url, &tls).await;
                push_boot(&valkey.map_err(|err| err.to_string())?, keys, &ended).await
            }
            CacheMode::InProcess { .. } => push_boot_to_the_copy(pool, keys, &ended).await,
        }
    };
    match tokio::time::timeout(FATAL_END_TIMEOUT, record).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => tracing::debug!("Could not record how this process ends: {err}"),
        Err(_) => tracing::debug!("Could not record how this process ends in time"),
    }
}

/// `command` within [`COMMAND_TIMEOUT`], its error as text.
async fn bounded<T>(
    command: impl Future<Output = Result<T, ou_cache::CacheError>>,
) -> Result<T, String> {
    match tokio::time::timeout(COMMAND_TIMEOUT, command).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err(format!(
            "the cache did not answer within {} ms",
            COMMAND_TIMEOUT.as_millis()
        )),
    }
}

/// Every process, as the server's cache holds them under `keys`, with `own` - the
/// reading process's view, taken live - in place of what it last wrote
/// (`ProcessRegistry.read`). Views no process rewrote for an hour are taken
/// away. An error when the cache cannot be read: the page says the processes
/// cannot be listed, never that none runs.
pub async fn read_fleet(
    cache: &dyn CacheBackend,
    keys: &ProcessRegistryKeys,
    own: Option<ProcessView>,
    now: DateTime<Utc>,
    install_kind: &str,
) -> Result<ProcessFleet, String> {
    let last = i64::try_from(BOOTS_KEPT_AT_MOST).unwrap_or(i64::MAX) - 1;
    let (stored_views, stored_boots) = bounded(async {
        tokio::try_join!(
            cache.hash_entries(&keys.views),
            cache.list_range(&keys.boots, 0, last)
        )
    })
    .await?;
    let kept_since = now - chrono::Duration::milliseconds(PROCESS_VIEW_KEPT_FOR_MS);
    let mut views: Vec<ProcessView> = Vec::new();
    let mut forgotten: Vec<String> = Vec::new();
    for (field, text) in stored_views {
        let view = serde_json::from_str::<Value>(&text)
            .ok()
            .as_ref()
            .and_then(read_view)
            .filter(|view| {
                DateTime::parse_from_rfc3339(&view.reported_at)
                    .is_ok_and(|at| at.with_timezone(&Utc) >= kept_since)
            });
        match view {
            None => forgotten.push(field),
            Some(view) => {
                if own.as_ref().is_some_and(|own| own.boot_id == view.boot_id) {
                    continue;
                }
                views.push(view);
            }
        }
    }
    views.extend(own);
    if !forgotten.is_empty() {
        if let Err(err) = bounded(cache.hash_delete(&keys.views, &forgotten)).await {
            // Taken away on the next read.
            tracing::debug!("Could not forget the views no process rewrote: {err}");
        }
    }
    let records: Vec<ProcessBootRecord> = stored_boots
        .iter()
        .filter_map(|text| serde_json::from_str::<Value>(text).ok())
        .filter_map(|value| read_boot_record(&value))
        .collect();
    Ok(fleet(&views, &records, now, install_kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_health::process_findings;
    use ou_config::setup::InstallKind;

    #[test]
    fn the_fingerprints_are_the_node_releases_and_keyed_by_each_secret() {
        let env = EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", "first-secret"),
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
        ]);
        let made = settings_fingerprints(&env);
        assert_eq!(
            made.keys().map(String::as_str).collect::<Vec<_>>(),
            vec![
                "CLICKHOUSE_DATABASE",
                "DATABASE_NAME",
                "ENCRYPTION_SECRET",
                "HOST",
                "HTTP_PROTOCOL",
                "ONEUPTIME_SECRET",
                "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
            ]
        );
        assert!(made.values().all(|fingerprint| fingerprint.len() == 16
            && fingerprint.chars().all(|c| c.is_ascii_hexdigit())));
        // As the Node release's crypto.createHmac made them: a secret keys
        // its own, a setting is the message of one keyed with its name.
        assert_eq!(
            made.get("ENCRYPTION_SECRET").map(String::as_str),
            Some("179ed08ba59f3752")
        );
        assert_eq!(
            made.get("HOST").map(String::as_str),
            Some("5592d716c74bda04")
        );

        // Another secret, another fingerprint; the same, the same.
        let other = settings_fingerprints(&EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", "second-secret"),
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
        ]));
        assert_ne!(
            other.get("ENCRYPTION_SECRET"),
            made.get("ENCRYPTION_SECRET")
        );
        assert_eq!(other.get("HOST"), made.get("HOST"));
        // A setting left unset and one set to its default agree.
        let defaults = settings_fingerprints(&EnvSource::new());
        let set_to_defaults = settings_fingerprints(&EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", "secret"),
            ("DATABASE_NAME", "oneuptimedb"),
            ("CLICKHOUSE_DATABASE", "oneuptime"),
            ("HTTP_PROTOCOL", "http"),
        ]));
        assert_eq!(defaults, set_to_defaults);
        // Neither a value nor an unkeyed hash of one is in it.
        assert!(made
            .values()
            .all(|fingerprint| !fingerprint.contains("secret")));
    }

    #[test]
    fn a_container_limit_is_read_where_the_node_release_read_it() {
        let files = |entries: &'static [(&'static str, &'static str)]| {
            move |path: &str| {
                entries
                    .iter()
                    .find(|(name, _)| *name == path)
                    .map(|(_, text)| (*text).to_string())
            }
        };
        // cgroup v2, the process's own cgroup.
        assert_eq!(
            container_memory_limit_bytes(files(&[
                ("/proc/self/cgroup", "0::/kubepods/pod1/app\n"),
                (
                    "/sys/fs/cgroup/kubepods/pod1/app/memory.max",
                    "4294967296\n"
                ),
                ("/sys/fs/cgroup/memory.max", "max\n"),
            ])),
            Some(4_294_967_296)
        );
        // Its own namespace: the root's.
        assert_eq!(
            container_memory_limit_bytes(files(&[
                ("/proc/self/cgroup", "0::/\n"),
                ("/sys/fs/cgroup/memory.max", "2147483648"),
            ])),
            Some(2_147_483_648)
        );
        // "max" and cgroup v1's huge value are no limit.
        assert_eq!(
            container_memory_limit_bytes(files(&[
                ("/sys/fs/cgroup/memory.max", "max"),
                (
                    "/sys/fs/cgroup/memory/memory.limit_in_bytes",
                    "9223372036854771712"
                ),
            ])),
            None
        );
        assert_eq!(
            container_memory_limit_bytes(files(&[(
                "/sys/fs/cgroup/memory/memory.limit_in_bytes",
                "536870912"
            )])),
            Some(536_870_912)
        );
        assert_eq!(container_memory_limit_bytes(files(&[])), None);
    }

    #[test]
    fn the_resident_set_is_read_from_the_process_status() {
        assert_eq!(
            resident_bytes_of("Name:\toneuptime\nVmRSS:\t  614400 kB\nThreads:\t9\n"),
            Some(614_400 * 1024)
        );
        assert_eq!(resident_bytes_of("Name:\toneuptime\n"), None);
    }

    #[test]
    fn a_stall_is_the_longest_since_the_last_time_asked() {
        let watch = StallWatch::default();
        watch.note(Duration::from_millis(30));
        watch.note(Duration::from_millis(1200));
        watch.note(Duration::from_millis(40));
        assert_eq!(watch.take(), 1200);
        assert_eq!(watch.take(), 0);
    }

    #[test]
    fn a_process_near_its_containers_memory_limit_is_named_from_what_it_reports() {
        // Only Linux says what a process holds.
        let Some(held) = resident_bytes() else {
            return;
        };
        let env = EnvSource::from_pairs([("POD_NAME", "oneuptime-app-1")]);
        let now = Utc::now();
        let named_with = |limit: Option<u64>| {
            let mut registry = ProcessRegistry::new(
                ProcessIdentity::new("all", "18.8.0", &env, now),
                ProcessConfig::default(),
                LocalCacheBackend::new(10),
                ProcessRegistryKeys::default(),
            );
            registry.memory_limit_bytes = limit;
            for _ in 0..PROCESS_SAMPLES_KEPT {
                registry.take_sample();
            }
            let fleet = fleet(&[registry.own_view(now)], &[], now, "kubernetes");
            process_findings(&fleet, InstallKind::Kubernetes)
                .into_iter()
                .map(|found| found.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            named_with(Some(held)),
            ["process-heap-pressure-all-oneuptime-app-1"]
        );
        assert!(named_with(Some(held * 100)).is_empty());
        assert!(named_with(None).is_empty());
    }

    #[test]
    fn a_process_is_named_by_its_pod_and_its_role_with_a_boot_id_of_its_own() {
        let env = EnvSource::from_pairs([
            ("POD_NAME", " oneuptime-app-7c4b-1 "),
            ("GIT_SHA", "unknown"),
        ]);
        let started = Utc::now();
        let first = ProcessIdentity::new("all", "18.8.0", &env, started);
        let second = ProcessIdentity::new("all", "18.8.0", &env, started);
        assert_eq!(first.hostname, "oneuptime-app-7c4b-1");
        assert_eq!(first.view_field(), "oneuptime-app-7c4b-1|all");
        assert_eq!(first.build, None);
        assert_eq!(first.boot_id.len(), 16);
        assert_ne!(first.boot_id, second.boot_id);
        assert_eq!(
            ProcessIdentity::new("worker", " ", &env, started).version,
            "unknown"
        );
    }
}
