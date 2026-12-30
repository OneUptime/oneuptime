//! Power BI's metadata scan of a tenant's workspaces (Node's `Bi/PowerBiScanner.ts`, at
//! `9d77202ce4e`, #9552, #9697, #9901).
//!
//! Microsoft's scanner APIs, as its "Run metadata scanning" guide runs them:
//!
//! 1. `admin/workspaces/modified` lists the workspaces to scan: every one of the tenant's, or
//!    with `modifiedSince` only those changed since then.
//! 2. `admin/workspaces/getInfo` starts a scan of at most 100 workspaces: 500 an hour, and at
//!    most 16 at once.
//! 3. `admin/workspaces/scanStatus/{id}` says how it goes: polled at 3, 5, 10, 20 seconds, then
//!    every 30 seconds until the read's wait runs out (20 minutes for the hourly read, 4 minutes
//!    for Read Now).
//! 4. `admin/workspaces/scanResult/{id}` is the scan, kept by Power BI for 24 hours.
//!
//! A scan still running when the read stops waiting is kept by its id so the next read picks it
//! up instead of scanning its workspaces again.

use crate::data_observability::bi::request_error::BiRequestError;
use crate::data_observability::js::{clamp_utf16, date_parse, js_trim};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_sandbox::js::value::number_to_js_string;
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Each dataset's lineage, its data sources, its tables and the queries behind them
/// (`POWER_BI_SCAN_QUERY`).
pub const POWER_BI_SCAN_QUERY: &str =
    "lineage=True&datasourceDetails=True&datasetSchema=True&datasetExpressions=True";

/// The most workspaces one scan takes (`MAX_WORKSPACES_PER_SCAN`).
pub const MAX_WORKSPACES_PER_SCAN: usize = 100;
/// The most scans Power BI runs at once for a caller (`MAX_SIMULTANEOUS_SCANS`).
pub const MAX_SIMULTANEOUS_SCANS: usize = 16;

/// The waits before each ask of a scan's status (`POWER_BI_SCAN_POLL_DELAYS_IN_MS`): sooner
/// first, then every 30 seconds.
pub const POWER_BI_SCAN_POLL_DELAYS_IN_MS: &[u64] = &[3_000, 5_000, 10_000, 20_000, 30_000];
/// The waits before each ask of a picked-up scan's status (`PICKED_UP_SCAN_POLL_DELAYS_IN_MS`):
/// at once, then every 30 seconds.
pub const PICKED_UP_SCAN_POLL_DELAYS_IN_MS: &[u64] = &[0, 30_000];

/// How long the hourly read waits for its scans (`POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS`).
pub const POWER_BI_SCHEDULED_SCAN_WAIT_IN_MS: u64 = 20 * 60 * 1000;
/// How long a Read Now waits for its scans (`POWER_BI_ASKED_SCAN_WAIT_IN_MS`).
pub const POWER_BI_ASKED_SCAN_WAIT_IN_MS: u64 = 4 * 60 * 1000;

/// The longest wait a 429's `Retry-After` is waited out for (`MAX_POWER_BI_RETRY_WAIT_IN_MS`).
pub const MAX_POWER_BI_RETRY_WAIT_IN_MS: u64 = 60 * 1000;
/// How many times a 429 is retried (`MAX_POWER_BI_RETRIES`).
pub const MAX_POWER_BI_RETRIES: usize = 3;
/// The wait for a 429 that names none (`POWER_BI_RETRY_WAIT_IN_MS`).
pub const POWER_BI_RETRY_WAIT_IN_MS: u64 = 30 * 1000;

/// Why a scan of the read's own never started: every place held one still running
/// (`POWER_BI_SCANS_FULL_REASON`).
pub const POWER_BI_SCANS_FULL_REASON: &str =
    "The read stopped waiting while Power BI was still running the 16 scans it allows at once.";

const MAX_ID_LENGTH: usize = 100;
const MAX_REASON_LENGTH: usize = 300;

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

fn encode(text: &str) -> String {
    utf8_percent_encode(text, URI_COMPONENT).to_string()
}

/// What the scanner asks Power BI, through the tool's own requests (`PowerBiScannerApi`).
#[async_trait]
pub trait PowerBiScannerApi: Send + Sync {
    /// GET a path under Power BI's API root.
    async fn get(&self, path: &str) -> Result<Value, BiRequestError>;
    /// POST JSON to a path under Power BI's API root.
    async fn post(&self, path: &str, body: &Value) -> Result<Value, BiRequestError>;
}

/// How the scanner waits between polls and reads the clock (`PowerBiScanTiming`).
#[async_trait]
pub trait PowerBiScanTiming: Send + Sync {
    /// Waits `ms` milliseconds.
    async fn wait(&self, ms: u64);
    /// Current time in milliseconds since the Unix epoch.
    fn clock_ms(&self) -> i64;
}

/// Real wall-clock timing using `tokio::time::sleep` and `Utc::now()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealScanTiming;

#[async_trait]
impl PowerBiScanTiming for RealScanTiming {
    async fn wait(&self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    fn clock_ms(&self) -> i64 {
        Utc::now().timestamp_millis()
    }
}

/// One completed scan chunk (`PowerBiScanChunk`).
#[derive(Debug, Clone, PartialEq)]
pub struct PowerBiScanChunk {
    /// The workspaces this scan was asked to give.
    pub workspace_ids: Vec<String>,
    /// Power BI's `scanResult` JSON object.
    pub result: Map<String, Value>,
    /// When the scan started (ISO).
    pub started_at: String,
}

/// Workspaces whose scan failed or never started (`PowerBiUnscanned`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerBiUnscanned {
    /// The workspaces not scanned.
    pub workspace_ids: Vec<String>,
    /// Why.
    pub reason: String,
}

/// A scan the read stopped waiting for, kept so the next read picks it up (`PowerBiPendingScan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerBiPendingScan {
    /// Power BI's scan id.
    pub scan_id: String,
    /// The workspaces it is to give.
    pub workspace_ids: Vec<String>,
    /// When it started (ISO).
    pub started_at: String,
}

/// What became of one of a read's scans (`PowerBiScanOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub enum PowerBiScanOutcome {
    /// The scan succeeded and its result was read.
    Scanned(PowerBiScanChunk),
    /// The scan failed or never started.
    Unscanned(PowerBiUnscanned),
    /// The scan was still running when the read stopped waiting.
    Running(PowerBiPendingScan),
}

impl PowerBiScanOutcome {
    /// The workspace ids this outcome covers.
    pub fn workspace_ids(&self) -> &[String] {
        match self {
            Self::Scanned(chunk) => &chunk.workspace_ids,
            Self::Unscanned(unscanned) => &unscanned.workspace_ids,
            Self::Running(pending) => &pending.workspace_ids,
        }
    }
}

/// The outcomes of all scans in one read (`PowerBiScanRun`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PowerBiScanRun {
    /// Every scan's outcome, in the order the scans started: those picked up first, then the
    /// read's own.
    pub outcomes: Vec<PowerBiScanOutcome>,
    /// Completed chunks, in that order.
    pub scanned: Vec<PowerBiScanChunk>,
    /// Failed or unstarted scans, in that order.
    pub unscanned: Vec<PowerBiUnscanned>,
    /// Scans still running, in that order.
    pub running: Vec<PowerBiPendingScan>,
}

/// Errors from asking Power BI during scanning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerBiScanError {
    /// Power BI returned 429 and asked to wait longer than a read waits (`PowerBiLimitError`).
    Limit(String),
    /// A scan's status said `Failed` (`PowerBiScanFailedError`).
    ScanFailed(String),
    /// A request error from Power BI.
    Request(BiRequestError),
}

impl PowerBiScanError {
    /// Human-readable message, cut to `MAX_REASON_LENGTH`.
    pub fn reason(&self) -> String {
        let msg = match self {
            Self::Limit(msg) | Self::ScanFailed(msg) => msg.as_str(),
            Self::Request(err) => err.message.as_str(),
        };
        clamp_utf16(msg, MAX_REASON_LENGTH).into_owned()
    }

    /// Full untruncated message.
    pub fn message(&self) -> &str {
        match self {
            Self::Limit(msg) | Self::ScanFailed(msg) => msg.as_str(),
            Self::Request(err) => err.message.as_str(),
        }
    }

    /// Whether the scan is known to be gone (`isScanGone`): failed, or a 4xx other than 429.
    fn is_scan_gone(&self) -> bool {
        match self {
            Self::ScanFailed(_) => true,
            Self::Request(err) => {
                matches!(err.status_code, Some(code) if (400..500).contains(&code) && code != 429)
            }
            Self::Limit(_) => false,
        }
    }
}

impl std::fmt::Display for PowerBiScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for PowerBiScanError {}

fn read_text(value: Option<&Value>, max_length: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number_to_js_string(number.as_f64().unwrap_or(f64::NAN)),
        _ => return String::new(),
    };
    clamp_utf16(js_trim(&text), max_length).into_owned()
}

fn read_object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn minutes(ms: u64) -> String {
    let count = ((ms as f64) / 60_000.0).round().max(1.0) as u64;
    if count == 1 {
        "1 minute".to_string()
    } else {
        format!("{count} minutes")
    }
}

/// Formats `PowerBiLimitError`'s message.
pub fn limit_error_message(retry_after_ms: Option<u64>) -> String {
    match retry_after_ms.filter(|&ms| ms > 0) {
        Some(ms) => format!(
            "Power BI asked for fewer requests for {} (its scanner takes 500 scans an hour, and 30 lists of workspaces); the next read goes on.",
            minutes(ms)
        ),
        None => "Power BI asked for fewer requests (its scanner takes 500 scans an hour, and 30 lists of workspaces); the next read goes on.".to_string(),
    }
}

fn scan_failed_message(reason: &str) -> String {
    if reason.is_empty() {
        "Power BI's workspace scan failed.".to_string()
    } else {
        format!("Power BI's workspace scan failed: {reason}")
    }
}

/// A request, asked again after the wait a 429 names (`askPowerBi`), a minute at most and three
/// times at most; a longer wait is [`PowerBiScanError::Limit`].
pub async fn ask_power_bi<T, F, Fut>(
    mut request: F,
    timing: &dyn PowerBiScanTiming,
) -> Result<T, PowerBiScanError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, BiRequestError>>,
{
    let mut retry = 0;
    loop {
        match request().await {
            Ok(value) => return Ok(value),
            Err(error) => {
                if !error.is_too_many_requests() {
                    return Err(PowerBiScanError::Request(error));
                }
                let wait_ms = error.retry_after_ms.unwrap_or(POWER_BI_RETRY_WAIT_IN_MS);
                if retry >= MAX_POWER_BI_RETRIES || wait_ms > MAX_POWER_BI_RETRY_WAIT_IN_MS {
                    return Err(PowerBiScanError::Limit(limit_error_message(
                        error.retry_after_ms,
                    )));
                }
                timing.wait(wait_ms).await;
                retry += 1;
            }
        }
    }
}

/// The workspaces to scan, by id (`listPowerBiWorkspaces`): every one of the tenant's but
/// personal ones, or those changed since `modified_since`.
pub async fn list_power_bi_workspaces(
    api: &dyn PowerBiScannerApi,
    modified_since: Option<DateTime<Utc>>,
    timing: &dyn PowerBiScanTiming,
) -> Result<Vec<String>, PowerBiScanError> {
    let query = match modified_since {
        Some(since) => format!(
            "excludePersonalWorkspaces=true&modifiedSince={}",
            encode(&since.to_rfc3339_opts(SecondsFormat::Millis, true))
        ),
        None => "excludePersonalWorkspaces=true".to_string(),
    };
    let path = format!("/admin/workspaces/modified?{query}");
    let listed = ask_power_bi(|| api.get(&path), timing).await?;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    if let Some(items) = listed.as_array() {
        for value in items {
            let id = read_text(read_object(Some(value)).get("id"), MAX_ID_LENGTH).to_lowercase();
            if !id.is_empty() && seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

/// What a read could not scan, in a warning (`describeUnscannedWorkspaces`).
pub fn describe_unscanned_workspaces(unscanned: &[PowerBiUnscanned]) -> Option<String> {
    let count: usize = unscanned
        .iter()
        .map(|entry| entry.workspace_ids.len())
        .sum();
    if count == 0 {
        return None;
    }
    let reason = unscanned
        .first()
        .map(|u| u.reason.as_str())
        .unwrap_or_default();
    Some(if count == 1 {
        format!(
            "1 workspace was not scanned this time: {reason} The next read scans it again, and until then it shows what was read before."
        )
    } else {
        format!(
            "{count} workspaces were not scanned this time: {reason} The next read scans them again, and until then they show what was read before."
        )
    })
}

/// The scans still running when the read stopped waiting, in a warning (`describeRunningScans`).
pub fn describe_running_scans(
    running: &[PowerBiPendingScan],
    wait_in_ms: u64,
    is_first_read: bool,
) -> Option<String> {
    let count: usize = running.iter().map(|scan| scan.workspace_ids.len()).sum();
    if count == 0 {
        return None;
    }
    let ws_phrase = if count == 1 {
        "1 workspace".to_string()
    } else {
        format!("{count} workspaces")
    };
    let still_scanning = format!(
        "Power BI was still scanning {ws_phrase} when the read stopped waiting after {}.",
        minutes(wait_in_ms)
    );
    if is_first_read {
        let scans_phrase = if count == 1 {
            "that scan once Power BI has finished it"
        } else {
            "those scans once Power BI has finished them"
        };
        return Some(format!(
            "{still_scanning} The next read reads {scans_phrase}, rather than scanning again."
        ));
    }
    Some(if count == 1 {
        format!(
            "{still_scanning} The next read reads that scan once Power BI has finished it, and until then the workspace shows what was read before."
        )
    } else {
        format!(
            "{still_scanning} The next read reads those scans once Power BI has finished them, and until then the workspaces show what was read before."
        )
    })
}

/// What a read's scans leave for the next read, by each workspace's newest scan
/// (`settlePowerBiScans`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettledPowerBiScans {
    /// Workspaces to scan anew, with why.
    pub unscanned: Vec<PowerBiUnscanned>,
    /// Scans to pick up, each with only the workspaces no later scan was started for.
    pub running: Vec<PowerBiPendingScan>,
}

/// Computes what a read's scan outcomes leave for the next read (`settlePowerBiScans`).
pub fn settle_power_bi_scans(outcomes: &[PowerBiScanOutcome]) -> SettledPowerBiScans {
    let mut newest: HashMap<&str, usize> = HashMap::new();
    for (index, outcome) in outcomes.iter().enumerate() {
        for id in outcome.workspace_ids() {
            newest.insert(id.as_str(), index);
        }
    }
    let mut unscanned = Vec::new();
    let mut running = Vec::new();
    for (index, outcome) in outcomes.iter().enumerate() {
        let mut seen = HashSet::new();
        let own: Vec<String> = outcome
            .workspace_ids()
            .iter()
            .filter(|id| seen.insert(id.as_str()) && newest.get(id.as_str()) == Some(&index))
            .cloned()
            .collect();
        if own.is_empty() {
            continue;
        }
        match outcome {
            PowerBiScanOutcome::Unscanned(entry) => unscanned.push(PowerBiUnscanned {
                workspace_ids: own,
                reason: entry.reason.clone(),
            }),
            PowerBiScanOutcome::Running(scan) => running.push(PowerBiPendingScan {
                scan_id: scan.scan_id.clone(),
                workspace_ids: own,
                started_at: scan.started_at.clone(),
            }),
            PowerBiScanOutcome::Scanned(_) => {}
        }
    }
    SettledPowerBiScans { unscanned, running }
}

/// The workspaces in scans of at most [`MAX_WORKSPACES_PER_SCAN`] (`chunkWorkspaces`).
pub fn chunk_workspaces(workspace_ids: &[String]) -> Vec<Vec<String>> {
    workspace_ids
        .chunks(MAX_WORKSPACES_PER_SCAN)
        .map(|chunk| chunk.to_vec())
        .collect()
}

#[derive(Debug, Clone)]
enum ScanTask {
    PickUp {
        scan: PowerBiPendingScan,
        gives: Vec<String>,
    },
    Start(Vec<String>),
}

struct PoolState {
    tasks: Vec<ScanTask>,
    outcomes: Vec<Option<PowerBiScanOutcome>>,
    next: usize,
    limit: Option<String>,
}

async fn ask_get(
    api: &dyn PowerBiScannerApi,
    path: &str,
    timing: &dyn PowerBiScanTiming,
) -> Result<Map<String, Value>, PowerBiScanError> {
    let value = ask_power_bi(|| api.get(path), timing).await?;
    Ok(read_object(Some(&value)))
}

async fn follow_scan(
    api: &dyn PowerBiScannerApi,
    scan_id: &str,
    delays: &[u64],
    deadline: i64,
    timing: &dyn PowerBiScanTiming,
) -> Result<bool, PowerBiScanError> {
    for asked in 0.. {
        let delay = delays[asked.min(delays.len().saturating_sub(1))];
        if timing.clock_ms() + delay as i64 > deadline {
            return Ok(false);
        }
        if delay > 0 {
            timing.wait(delay).await;
        }
        let path = format!("/admin/workspaces/scanStatus/{}", encode(scan_id));
        let status = ask_get(api, &path, timing).await?;
        let state = read_text(status.get("status"), MAX_ID_LENGTH);
        if state == "Succeeded" {
            return Ok(true);
        }
        if state == "Failed" {
            let reason = read_text(
                read_object(status.get("error")).get("message"),
                MAX_REASON_LENGTH,
            );
            return Err(PowerBiScanError::ScanFailed(scan_failed_message(&reason)));
        }
    }
    Ok(false)
}

async fn result_of(
    api: &dyn PowerBiScannerApi,
    scan_id: &str,
    timing: &dyn PowerBiScanTiming,
) -> Result<Map<String, Value>, PowerBiScanError> {
    let path = format!("/admin/workspaces/scanResult/{}", encode(scan_id));
    ask_get(api, &path, timing).await
}

/// Every workspace scanned, at most [`MAX_SIMULTANEOUS_SCANS`] scans at once (`runPowerBiScans`):
/// first the scans earlier reads stopped waiting for, then the read's own, each workspace in one.
pub async fn run_power_bi_scans(
    api: &dyn PowerBiScannerApi,
    workspace_ids: &[String],
    pick_up: &[PowerBiPendingScan],
    timing: &dyn PowerBiScanTiming,
    wait_in_ms: u64,
) -> PowerBiScanRun {
    let fresh: HashSet<&str> = workspace_ids.iter().map(String::as_str).collect();
    let mut sorted_pick_ups: Vec<PowerBiPendingScan> = pick_up.to_vec();
    sorted_pick_ups.sort_by(|a, b| {
        let a_ms = date_parse(&a.started_at).unwrap_or(0);
        let b_ms = date_parse(&b.started_at).unwrap_or(0);
        a_ms.cmp(&b_ms)
    });

    let mut tasks: Vec<ScanTask> = Vec::new();
    for scan in sorted_pick_ups {
        let gives: Vec<String> = scan
            .workspace_ids
            .iter()
            .filter(|id| !fresh.contains(id.as_str()))
            .cloned()
            .collect();
        tasks.push(ScanTask::PickUp { scan, gives });
    }
    for chunk in chunk_workspaces(workspace_ids) {
        tasks.push(ScanTask::Start(chunk));
    }

    let initial_tasks = tasks.len();
    let worker_count = MAX_SIMULTANEOUS_SCANS.min(initial_tasks);
    let deadline = timing.clock_ms() + wait_in_ms as i64;
    let state = Mutex::new(PoolState {
        outcomes: vec![None; initial_tasks],
        tasks,
        next: 0,
        limit: None,
    });

    let worker = || async {
        loop {
            let taken = {
                let mut guard = state.lock();
                if guard.next >= guard.tasks.len() {
                    None
                } else {
                    let index = guard.next;
                    guard.next += 1;
                    Some((index, guard.tasks[index].clone()))
                }
            };
            let Some((index, task)) = taken else {
                break;
            };

            let outcome = match task {
                ScanTask::PickUp { scan, gives } => {
                    let running = PowerBiScanOutcome::Running(PowerBiPendingScan {
                        scan_id: scan.scan_id.clone(),
                        workspace_ids: gives.clone(),
                        started_at: scan.started_at.clone(),
                    });
                    match follow_scan(
                        api,
                        &scan.scan_id,
                        PICKED_UP_SCAN_POLL_DELAYS_IN_MS,
                        deadline,
                        timing,
                    )
                    .await
                    {
                        Ok(false) => running,
                        Ok(true) => {
                            if gives.is_empty() {
                                PowerBiScanOutcome::Scanned(PowerBiScanChunk {
                                    workspace_ids: Vec::new(),
                                    result: Map::new(),
                                    started_at: scan.started_at,
                                })
                            } else {
                                match result_of(api, &scan.scan_id, timing).await {
                                    Ok(result) => PowerBiScanOutcome::Scanned(PowerBiScanChunk {
                                        workspace_ids: gives,
                                        result,
                                        started_at: scan.started_at,
                                    }),
                                    Err(err) => {
                                        if let PowerBiScanError::Limit(ref reason) = err {
                                            state.lock().limit = Some(reason.clone());
                                        }
                                        if !err.is_scan_gone() {
                                            running
                                        } else {
                                            if !gives.is_empty() {
                                                let mut guard = state.lock();
                                                guard.tasks.push(ScanTask::Start(gives.clone()));
                                                guard.outcomes.push(None);
                                            }
                                            PowerBiScanOutcome::Unscanned(PowerBiUnscanned {
                                                workspace_ids: gives,
                                                reason: err.reason(),
                                            })
                                        }
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            if let PowerBiScanError::Limit(ref reason) = err {
                                state.lock().limit = Some(reason.clone());
                            }
                            if !err.is_scan_gone() {
                                running
                            } else {
                                if !gives.is_empty() {
                                    let mut guard = state.lock();
                                    guard.tasks.push(ScanTask::Start(gives.clone()));
                                    guard.outcomes.push(None);
                                }
                                PowerBiScanOutcome::Unscanned(PowerBiUnscanned {
                                    workspace_ids: gives,
                                    reason: err.reason(),
                                })
                            }
                        }
                    }
                }
                ScanTask::Start(chunk) => {
                    let existing_limit = state.lock().limit.clone();
                    if let Some(reason) = existing_limit {
                        PowerBiScanOutcome::Unscanned(PowerBiUnscanned {
                            workspace_ids: chunk,
                            reason: clamp_utf16(&reason, MAX_REASON_LENGTH).into_owned(),
                        })
                    } else {
                        let post_path = format!("/admin/workspaces/getInfo?{POWER_BI_SCAN_QUERY}");
                        let body = json!({ "workspaces": chunk });
                        let mut started: Option<PowerBiPendingScan> = None;
                        let step_result: Result<PowerBiScanOutcome, PowerBiScanError> = async {
                            let answer = read_object(Some(
                                &ask_power_bi(|| api.post(&post_path, &body), timing).await?,
                            ));
                            let scan_id = read_text(answer.get("id"), MAX_ID_LENGTH);
                            if scan_id.is_empty() {
                                return Err(PowerBiScanError::Request(BiRequestError::unanswered(
                                    "Power BI started no workspace scan.",
                                )));
                            }
                            let started_at =
                                DateTime::<Utc>::from_timestamp_millis(timing.clock_ms())
                                    .unwrap_or_else(Utc::now)
                                    .to_rfc3339_opts(SecondsFormat::Millis, true);
                            let pending = PowerBiPendingScan {
                                scan_id: scan_id.clone(),
                                workspace_ids: chunk.clone(),
                                started_at: started_at.clone(),
                            };
                            started = Some(pending.clone());
                            if !follow_scan(
                                api,
                                &scan_id,
                                POWER_BI_SCAN_POLL_DELAYS_IN_MS,
                                deadline,
                                timing,
                            )
                            .await?
                            {
                                return Ok(PowerBiScanOutcome::Running(pending));
                            }
                            let result = result_of(api, &scan_id, timing).await?;
                            Ok(PowerBiScanOutcome::Scanned(PowerBiScanChunk {
                                workspace_ids: chunk.clone(),
                                result,
                                started_at,
                            }))
                        }
                        .await;

                        match step_result {
                            Ok(outcome) => outcome,
                            Err(err) => {
                                if let PowerBiScanError::Limit(ref reason) = err {
                                    state.lock().limit = Some(reason.clone());
                                }
                                // Started, and not known to be gone: Power BI may still finish it.
                                if let Some(pending) = started.filter(|_| !err.is_scan_gone()) {
                                    PowerBiScanOutcome::Running(pending)
                                } else {
                                    PowerBiScanOutcome::Unscanned(PowerBiUnscanned {
                                        workspace_ids: chunk,
                                        reason: err.reason(),
                                    })
                                }
                            }
                        }
                    }
                }
            };

            let is_running = matches!(outcome, PowerBiScanOutcome::Running(_));
            {
                let mut guard = state.lock();
                if let Some(slot) = guard.outcomes.get_mut(index) {
                    *slot = Some(outcome);
                }
            }
            // A scan left running still holds one of Power BI's 16 concurrent slots.
            if is_running {
                break;
            }
        }
    };

    futures::future::join_all((0..worker_count).map(|_| worker())).await;

    let final_state = state.into_inner();
    let mut run = PowerBiScanRun::default();
    for (task, outcome_opt) in final_state.tasks.into_iter().zip(final_state.outcomes) {
        let outcome = outcome_opt.unwrap_or_else(|| match task {
            ScanTask::PickUp { scan, gives } => PowerBiScanOutcome::Running(PowerBiPendingScan {
                scan_id: scan.scan_id,
                workspace_ids: gives,
                started_at: scan.started_at,
            }),
            ScanTask::Start(chunk) => PowerBiScanOutcome::Unscanned(PowerBiUnscanned {
                workspace_ids: chunk,
                reason: POWER_BI_SCANS_FULL_REASON.to_string(),
            }),
        });
        match &outcome {
            PowerBiScanOutcome::Scanned(chunk) => run.scanned.push(chunk.clone()),
            PowerBiScanOutcome::Unscanned(unscanned) => run.unscanned.push(unscanned.clone()),
            PowerBiScanOutcome::Running(pending) => run.running.push(pending.clone()),
        }
        run.outcomes.push(outcome);
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    struct FakeTiming {
        now_ms: AtomicI64,
    }

    #[async_trait]
    impl PowerBiScanTiming for FakeTiming {
        async fn wait(&self, ms: u64) {
            self.now_ms.fetch_add(ms as i64, Ordering::SeqCst);
        }

        fn clock_ms(&self) -> i64 {
            self.now_ms.load(Ordering::SeqCst)
        }
    }

    struct FakeScannerApi {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl PowerBiScannerApi for FakeScannerApi {
        async fn get(&self, path: &str) -> Result<Value, BiRequestError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if path.contains("workspaces/modified") {
                if n == 0 {
                    return Err(BiRequestError::answered("429", 429, Some(1_000)));
                }
                return Ok(json!([
                    {"id": "WS-1"},
                    {"id": "ws-1"},
                    {"id": "ws-2"},
                    {"id": 123}
                ]));
            }
            if path.contains("scanStatus/gone-scan") {
                return Err(BiRequestError::answered("404 gone", 404, None));
            }
            if path.contains("scanStatus/still-running") {
                return Ok(json!({"status": "Running"}));
            }
            if path.contains("scanStatus/failed-scan") {
                return Ok(json!({"status": "Failed", "error": {"message": "corrupt workspace"}}));
            }
            if path.contains("scanStatus/result-gone") {
                return Ok(json!({"status": "Succeeded"}));
            }
            if path.contains("scanResult/result-gone") {
                return Err(BiRequestError::answered("404 expired", 404, None));
            }
            if path.contains("scanStatus/limit-scan") {
                return Err(BiRequestError::answered("429 limit", 429, Some(120_000)));
            }
            if path.contains("scanStatus/") {
                return Ok(json!({"status": "Succeeded"}));
            }
            if path.contains("scanResult/") {
                return Ok(json!({"workspaces": []}));
            }
            Ok(json!({}))
        }

        async fn post(&self, _path: &str, body: &Value) -> Result<Value, BiRequestError> {
            let ws = body
                .get("workspaces")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            match ws {
                "ws-empty-id" => Ok(json!({})),
                "ws-fail" => Ok(json!({"id": "failed-scan"})),
                "ws-limit" => Err(BiRequestError::answered("429", 429, Some(300_000))),
                _ => Ok(json!({"id": format!("scan-{ws}")})),
            }
        }
    }

    #[tokio::test]
    async fn covers_scanner_errors_warnings_retries_and_scan_lifecycle() {
        // Error helpers & Display.
        let lim = PowerBiScanError::Limit(limit_error_message(Some(60_000)));
        assert!(lim.message().contains("1 minute"));
        assert!(!lim.is_scan_gone());
        assert!(format!("{lim}").contains("1 minute"));
        assert!(limit_error_message(Some(180_000)).contains("3 minutes"));
        assert!(limit_error_message(None).contains("500 scans"));

        let sf = PowerBiScanError::ScanFailed(scan_failed_message(""));
        assert!(sf.is_scan_gone());
        assert_eq!(sf.message(), "Power BI's workspace scan failed.");
        assert!(scan_failed_message("boom").contains("boom"));
        assert!(
            PowerBiScanError::Request(BiRequestError::answered("404", 404, None)).is_scan_gone()
        );
        assert!(
            !PowerBiScanError::Request(BiRequestError::answered("429", 429, None)).is_scan_gone()
        );
        assert!(
            !PowerBiScanError::Request(BiRequestError::answered("500", 500, None)).is_scan_gone()
        );

        // Warning formatters (0, 1, many; first read vs repeat).
        assert_eq!(describe_unscanned_workspaces(&[]), None);
        assert!(describe_unscanned_workspaces(&[PowerBiUnscanned {
            workspace_ids: vec!["w1".into()],
            reason: "denied".into(),
        }])
        .as_deref()
        .is_some_and(|w| w.contains("1 workspace")));
        assert!(describe_unscanned_workspaces(&[PowerBiUnscanned {
            workspace_ids: vec!["w1".into(), "w2".into()],
            reason: "denied".into(),
        }])
        .as_deref()
        .is_some_and(|w| w.contains("2 workspaces")));

        assert_eq!(describe_running_scans(&[], 60_000, true), None);
        let one = [PowerBiPendingScan {
            scan_id: "s1".into(),
            workspace_ids: vec!["w1".into()],
            started_at: "2026-01-01T00:00:00Z".into(),
        }];
        let two = [PowerBiPendingScan {
            scan_id: "s1".into(),
            workspace_ids: vec!["w1".into(), "w2".into()],
            started_at: "2026-01-01T00:00:00Z".into(),
        }];
        assert!(describe_running_scans(&one, 60_000, true)
            .as_deref()
            .is_some_and(|s| s.contains("that scan")));
        assert!(describe_running_scans(&two, 120_000, true)
            .as_deref()
            .is_some_and(|s| s.contains("those scans")));
        assert!(describe_running_scans(&one, 60_000, false)
            .as_deref()
            .is_some_and(|s| s.contains("the workspace shows")));
        assert!(describe_running_scans(&two, 120_000, false)
            .as_deref()
            .is_some_and(|s| s.contains("the workspaces show")));

        // RealScanTiming quick call.
        let rt = RealScanTiming;
        rt.wait(0).await;
        assert!(rt.clock_ms() > 0);

        let api = FakeScannerApi {
            calls: AtomicUsize::new(0),
        };
        let timing = FakeTiming {
            now_ms: AtomicI64::new(1_700_000_000_000),
        };

        // list_power_bi_workspaces retries 429 once and deduplicates IDs.
        let since = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .ok()
            .map(|d| d.with_timezone(&Utc));
        let listed = list_power_bi_workspaces(&api, since, &timing).await;
        assert_eq!(
            listed.ok(),
            Some(vec!["ws-1".into(), "ws-2".into(), "123".into()])
        );

        // ask_power_bi non-429 error and exceeding max retries.
        let err500: Result<(), PowerBiScanError> = ask_power_bi(
            || async { Err(BiRequestError::answered("500", 500, None)) },
            &timing,
        )
        .await;
        assert!(matches!(err500, Err(PowerBiScanError::Request(_))));
        let err_retries: Result<(), PowerBiScanError> = ask_power_bi(
            || async { Err(BiRequestError::answered("429", 429, Some(100))) },
            &timing,
        )
        .await;
        assert!(matches!(err_retries, Err(PowerBiScanError::Limit(_))));

        // run_power_bi_scans covering pick_up gone (re-queued as Start), pick_up result gone,
        // Start empty id, Start failed scan!
        let run1 = run_power_bi_scans(
            &api,
            &["ws-empty-id".into(), "ws-fail".into()],
            &[
                PowerBiPendingScan {
                    scan_id: "gone-scan".into(),
                    workspace_ids: vec!["ws-requeued".into()],
                    started_at: "2026-01-01T00:00:00Z".into(),
                },
                PowerBiPendingScan {
                    scan_id: "result-gone".into(),
                    workspace_ids: vec!["ws-res-requeued".into()],
                    started_at: "2026-01-01T00:01:00Z".into(),
                },
            ],
            &timing,
            120_000,
        )
        .await;
        assert!(run1
            .scanned
            .iter()
            .any(|c| c.workspace_ids == vec!["ws-requeued"]));
        assert!(run1
            .scanned
            .iter()
            .any(|c| c.workspace_ids == vec!["ws-res-requeued"]));
        assert!(!run1.unscanned.is_empty());

        // Separate pick_up still-running check (hits deadline -> stays Running).
        let run_slow = run_power_bi_scans(
            &api,
            &[],
            &[PowerBiPendingScan {
                scan_id: "still-running".into(),
                workspace_ids: vec!["ws-slow".into()],
                started_at: "2026-01-01T00:02:00Z".into(),
            }],
            &timing,
            35_000,
        )
        .await;
        assert!(run_slow
            .running
            .iter()
            .any(|r| r.scan_id == "still-running"));

        // Hit limit state in pick_up + subsequent Start sees existing_limit!
        let run2 = run_power_bi_scans(
            &api,
            &["ws-limit".into(), "ws-after".into()],
            &[PowerBiPendingScan {
                scan_id: "limit-scan".into(),
                workspace_ids: vec!["ws-lim-pick".into()],
                started_at: "2026-01-01T00:00:00Z".into(),
            }],
            &timing,
            60_000,
        )
        .await;
        assert!(!run2.running.is_empty());
        assert!(!run2.unscanned.is_empty());
    }
}
