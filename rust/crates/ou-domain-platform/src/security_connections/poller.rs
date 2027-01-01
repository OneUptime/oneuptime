//! One run of a connection (`SecurityEventConnectionPoller.ts`): its product read over a window,
//! what it returned stored once, its alerts' cases opened, and how it went written on the
//! connection.
//!
//! An alert is stored only once it is in line for its case. A run that cannot put it there fails,
//! and the next one reads it again.
//!
//! ClickHouse does not keep an event's id unique, so a product's records are looked up before they
//! are stored, and one project's reads of one product take turns under a lock: two connections to
//! the same product cannot both miss what the other is storing.

use super::cases;
use super::connection::Connection;
use super::crowdsec_own_address::{find_own_address_bans, mark_findings, CrowdSecOwnAddressBan};
use super::run::{
    LateSweepResult, RunOptions, RunResult, RunStatus, RunType, CONNECTION_ID_ATTRIBUTE,
    CONNECTION_PROVIDER_ATTRIBUTE,
};
use super::windows::{plan_poll_cursor, run_window, FetchEnding, Progress, RunWindow};
use super::SecurityConnections;
use crate::security_data_hooks::common::now;
use crate::security_entity_risk::recorder::NotedRisk;
use crate::security_event_dedupe::{
    find_existing_event_uids, lookup_of, DedupeError, DedupeSource, LookupOptions,
};
use crate::security_event_rows::{
    build_security_event_row, telemetry_service_from_name, turn_to_write,
};
use crate::security_threats_waiting::WAITING_FOR_CASE_KEY;
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::LockRequest;
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{ClickHouseClient, ClickHouseInsertSettings};
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::redaction::error_text;
use ou_security_connectors::{
    iso, CheckStatus, ConnectorCheck, ConnectorDefinition, ConnectorError, ConnectorSettings,
    FetchOptions, FetchPurpose, FetchResult, FetchWindow, SecurityEventConnector, TestOptions,
};
use ou_security_rules::real_time;
use ou_wire::{storable_json, storable_text};
use serde_json::{json, Map, Number, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The lock one project's reads of one product take (`SECURITY_EVENT_SOURCE_LOCK_NAMESPACE`).
pub const SOURCE_LOCK_NAMESPACE: &str = "SecurityEventConnectionSource";
/// The most requests of a fetch whose connector has no bounds of its own.
pub const MAX_FETCH_REQUESTS: u64 = 20;
/// The most records of one.
pub const MAX_EVENTS_PER_RUN: usize = 10_000;
/// How long one request may take.
pub const POLL_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The most records kept for a person to look at.
const MAX_SAMPLES: usize = 25;

/// The numbers among a product's own diagnostics that are no counts of records: of two reads the
/// greater one stands for both.
const NOT_ADDED: [&str; 2] = ["curatedRulesWithDetections", "maxLagMinutes"];

const LATE_SWEEP_CHECK: (&str, &str) = ("late-sweep", "Read late records");

/// What another read of the same product under way means for this one.
const STILL_RUNNING: &str = "Another poll or import for this source is still running in this project. This run was skipped; polling continues on the next scheduled tick.";

/// Why a run stopped: the connector's error, or OneUptime's own.
pub(super) enum RunError {
    Connector(ConnectorError),
    Dedupe(DedupeError),
    Own(String),
}

impl RunError {
    pub(super) fn message(&self) -> String {
        error_text(&match self {
            Self::Connector(error) => error.to_string(),
            Self::Dedupe(error) => error.to_string(),
            Self::Own(error) => error.clone(),
        })
    }
}

impl From<ConnectorError> for RunError {
    fn from(error: ConnectorError) -> Self {
        Self::Connector(error)
    }
}

impl From<DedupeError> for RunError {
    fn from(error: DedupeError) -> Self {
        Self::Dedupe(error)
    }
}

impl From<String> for RunError {
    fn from(error: String) -> Self {
        Self::Own(error)
    }
}

/// A step of a run, as its failure is named.
struct Phase {
    name: String,
    started: Instant,
}

impl Phase {
    fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            started: Instant::now(),
        }
    }

    fn check(&self, key: &str, status: CheckStatus, message: String) -> ConnectorCheck {
        ConnectorCheck::new(key, self.name.clone(), status, self.started, message)
    }
}

/// Runs `options` on `connection` (`executeConnection`). A poll and an import take the source's
/// lock and read the connection again under it, so they go on from where the one before them got
/// to; a test and a preview store nothing, and take none.
///
/// A run that could not read the product is an `Ok` that says so. `Err` is for one that never
/// started: nothing is written on the connection.
///
/// # Errors
///
/// When the source is busy, the connection is gone, or what was asked cannot be read.
pub async fn execute_connection(
    runs: &SecurityConnections,
    connection: &Connection,
    options: RunOptions,
) -> Result<RunResult, String> {
    let Some(provider) = connection.provider else {
        return Err("Security event connection has an unsupported provider.".to_string());
    };
    if matches!(options.run_type, RunType::Test | RunType::Preview) {
        return execute_unlocked(runs, connection, options).await;
    }
    let semaphore = runs.semaphore();
    let mut request = LockRequest::new(
        SOURCE_LOCK_NAMESPACE,
        format!("{}:{provider}", connection.project_id),
    );
    request.lock_timeout = Some(Duration::from_secs(30));
    request.acquire_timeout = Some(Duration::from_secs(10));
    request.retry_interval = Some(Duration::from_millis(100));
    let lock = semaphore.lock(request).await.map_err(|error| {
        if error.is_timeout() {
            STILL_RUNNING.to_string()
        } else {
            error.to_string()
        }
    })?;
    let result = async {
        let current = Connection::read(&runs.deps.service, connection.id)
            .await?
            .filter(|current| current.project_id == connection.project_id)
            .ok_or("Security event connection no longer exists in this project.")?;
        execute_unlocked(runs, &current, options).await
    }
    .await;
    if let Err(error) = semaphore.release(&lock).await {
        tracing::error!(connection_id = %connection.id, error = %error, "SecurityEventConnectionPoller: the source's lock could not be released, and runs out on its own");
    }
    result
}

/// What a fetch may take once the connector's own bounds are laid over the poller's
/// (`resolveFetchBudget`).
fn fetch_options(
    connector: &dyn SecurityEventConnector,
    connection: &Connection,
    purpose: FetchPurpose,
) -> FetchOptions {
    let budget = connector.fetch_budget();
    FetchOptions {
        max_requests: budget.max_requests.unwrap_or(MAX_FETCH_REQUESTS),
        max_events: budget.max_events.unwrap_or(MAX_EVENTS_PER_RUN),
        request_timeout: POLL_REQUEST_TIMEOUT,
        sample_limit: MAX_SAMPLES,
        purpose,
        max_duration: budget.max_duration,
        poll_interval_in_minutes: u32::try_from(connection.poll_interval_in_minutes)
            .unwrap_or(u32::MAX),
    }
}

async fn execute_unlocked(
    runs: &SecurityConnections,
    connection: &Connection,
    options: RunOptions,
) -> Result<RunResult, String> {
    let provider = connection
        .provider
        .ok_or("Security event connection has an unsupported provider.")?;
    let definition = provider.definition();
    let window = run_window(
        Progress {
            provider,
            cursor: connection.cursor.as_deref(),
            last_poll_result: &connection.last_poll_result,
        },
        options,
        now(),
    )?;
    let started = Instant::now();
    let mut result = RunResult {
        run_type: options.run_type,
        provider: provider.as_str().to_string(),
        run_id: options.run_id.map(|id| id.to_string()),
        status: RunStatus::Running,
        started_at: iso(now()),
        completed_at: String::new(),
        duration_ms: 0,
        window_start: iso(window.read.start),
        window_end: iso(window.read.end),
        fetched_count: 0,
        ingested_count: 0,
        duplicate_count: 0,
        rejected_count: 0,
        failed_count: 0,
        complete: true,
        request_count: 0,
        warnings: window.warnings.clone(),
        samples: Vec::new(),
        checks: Vec::new(),
        event_time_start: None,
        event_time_end: None,
        error: None,
        chunk_minutes: None,
        next_chunk_minutes: None,
        forced_advance: None,
        overlap_floor: None,
        late_sweep: None,
        provider_details: None,
    };
    let mut phase = Phase::new("Validate configuration");
    let mut ending = FetchEnding::default();
    let run = Run {
        runs,
        connection,
        definition,
        options,
        window: &window,
    };

    match run.read(&mut phase, &mut ending, &mut result).await {
        Ok(()) => {
            result.status = if !result.complete {
                RunStatus::Partial
            } else if options.run_type == RunType::Test || result.fetched_count > 0 {
                RunStatus::Success
            } else {
                RunStatus::Empty
            };
        }
        Err(error) => {
            ending.duplicate_check_timed_out =
                matches!(error, RunError::Dedupe(DedupeError::TimedOut));
            record_failure(&error, &phase, &mut result);
        }
    }

    let completed_at = now();
    result.completed_at = iso(completed_at);
    result.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let cursor = if options.run_type == RunType::Poll {
        plan_poll_cursor(&window, &mut result, ending)
    } else {
        None
    };
    for warning in &result.warnings {
        tracing::warn!(connection_id = %connection.id, "SecurityEventConnectionPoller: {warning}");
    }
    write_outcome(runs, connection, &result, cursor, completed_at).await?;
    Ok(result)
}

/// A run that stopped: failed, its steps so far kept, and the step that failed named. A product
/// read in several passes says which of them ran, so the failure is the pass's and not the whole
/// read's, and what the passes before it had read is kept.
fn record_failure(error: &RunError, phase: &Phase, result: &mut RunResult) {
    result.status = RunStatus::Failed;
    result.complete = false;
    let message = error.message();
    result.error = Some(message.clone());
    let mut failure = phase.check("failure", CheckStatus::Fail, message);
    if let RunError::Connector(error) = error {
        for check in error.checks() {
            if check.status == CheckStatus::Fail {
                // Passes run in order, so the last that failed is the one that stopped the read.
                failure.name.clone_from(&check.name);
                failure.remediation.clone_from(&check.remediation);
            } else {
                result.checks.push(check.clone());
            }
        }
        if let Some(summary) = error.summary() {
            for warning in &summary.warnings {
                if !result.warnings.contains(warning) {
                    result.warnings.push(warning.clone());
                }
            }
            result.request_count = summary.request_count;
            result.fetched_count = summary.fetched_count;
            result.provider_details.clone_from(&summary.details);
        }
    }
    result.checks.push(failure);
}

/// Writes what came of a run on its connection: of a poll, all of it; of an import, that events
/// came in.
async fn write_outcome(
    runs: &SecurityConnections,
    connection: &Connection,
    result: &RunResult,
    cursor: Option<DateTime<Utc>>,
    completed_at: DateTime<Utc>,
) -> Result<(), String> {
    let ingested_at = (result.ingested_count > 0).then_some(completed_at);
    let written = match result.run_type {
        RunType::Poll => {
            let last_error = result.error.clone().or_else(|| {
                (!result.complete).then(|| match result.warnings.join(" ") {
                    warnings if warnings.is_empty() => "Poll incomplete.".to_string(),
                    warnings => warnings,
                })
            });
            sqlx::query(
                r#"UPDATE "SecurityEventConnection"
                   SET "lastPolledAt" = $2, "lastError" = $4,
                       "lastPollResult" = $3 || jsonb_strip_nulls(jsonb_build_object(
                           $8::text, "lastPollResult"->$8)),
                       "cursor" = COALESCE($5, "cursor"),
                       "lastSuccessfulPollAt" = COALESCE($6, "lastSuccessfulPollAt"),
                       "lastEventIngestedAt" = COALESCE($7, "lastEventIngestedAt"),
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(connection.id)
            .bind(completed_at)
            .bind(&*storable_json(&json!(result)))
            .bind(
                last_error
                    .as_deref()
                    .map(|error| storable_text(error).into_owned()),
            )
            .bind(cursor.map(iso))
            .bind(result.complete.then_some(completed_at))
            .bind(ingested_at)
            // How many alerts wait for their cases is written with the cases.
            .bind(WAITING_FOR_CASE_KEY)
            .execute(&runs.deps.pool)
            .await
        }
        RunType::Backfill if ingested_at.is_some() => {
            sqlx::query(
                r#"UPDATE "SecurityEventConnection"
                   SET "lastEventIngestedAt" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
            )
            .bind(connection.id)
            .bind(ingested_at)
            .execute(&runs.deps.pool)
            .await
        }
        _ => return Ok(()),
    };
    written
        .map(|_| ())
        .map_err(|error| format!("What the run found could not be written: {error}"))
}

/// What a run read of its window.
struct Fetched {
    window: FetchResult,
    /// The ids of an import's records that no poll has read yet.
    unread: HashSet<String>,
    left: Left,
}

/// Adds what was read `next` of a window to `read`.
fn add_to(read: &mut FetchResult, next: FetchResult) {
    read.events.extend(next.events);
    read.fetched_count += next.fetched_count;
    read.rejected_count += next.rejected_count;
    read.failed_count += next.failed_count;
    read.request_count += next.request_count;
    read.complete &= next.complete;
    for warning in next.warnings {
        if !read.warnings.contains(&warning) {
            read.warnings.push(warning);
        }
    }
    read.samples.extend(next.samples);
    read.checks.extend(next.checks);
    if let Some(details) = next.details {
        add_details(read.details.get_or_insert_with(Map::new), details);
    }
}

/// Adds a read's `next` diagnostics to those of the read before it: the counts are added, and what
/// is no number is as the later read says.
fn add_details(to: &mut Map<String, Value>, next: Map<String, Value>) {
    for (key, value) in next {
        let Some(kept) = to.get_mut(&key) else {
            to.insert(key, value);
            continue;
        };
        match (kept, value) {
            (Value::Object(kept), Value::Object(value)) => add_details(kept, value),
            (Value::Number(kept), Value::Number(value)) => {
                *kept = match (kept.as_u64(), value.as_u64()) {
                    (Some(one), Some(other)) if NOT_ADDED.contains(&key.as_str()) => {
                        Number::from(one.max(other))
                    }
                    (Some(one), Some(other)) => Number::from(one.saturating_add(other)),
                    _ => value,
                };
            }
            (kept, value) => *kept = value,
        }
    }
}

/// What a fetch left of its bounds, for the late sweep after it.
struct Left {
    options: FetchOptions,
    is_spent: bool,
}

struct Run<'a> {
    runs: &'a SecurityConnections,
    connection: &'a Connection,
    definition: &'static ConnectorDefinition,
    options: RunOptions,
    window: &'a RunWindow,
}

impl Run<'_> {
    async fn read(
        &self,
        phase: &mut Phase,
        ending: &mut FetchEnding,
        result: &mut RunResult,
    ) -> Result<(), RunError> {
        let definition = self.definition;
        let connector = self.runs.connector_of(
            definition.provider,
            self.connection.project_id,
            Some(self.connection.id),
            self.options.run_type == RunType::Test,
        );
        let settings = self.connection.settings()?;
        connector.validate_settings(&settings)?;
        result.checks.push(phase.check(
            "configuration",
            CheckStatus::Pass,
            format!(
                "The {} configuration and credentials are present and well formed.",
                definition.title
            ),
        ));
        let purpose = match self.options.run_type {
            RunType::Test => {
                *phase = Phase::new(format!("Check access to {}", definition.title));
                return self.test(connector.as_ref(), &settings, result).await;
            }
            RunType::Poll => FetchPurpose::Poll,
            RunType::Preview => FetchPurpose::Preview,
            RunType::Backfill => FetchPurpose::Backfill,
        };

        let records = format!("{}s", definition.imported_record_name);
        *phase = Phase::new(format!("Read {records} from {}", definition.title));
        let options = fetch_options(connector.as_ref(), self.connection, purpose);
        let Fetched {
            window: fetched,
            unread,
            left,
        } = self.fetch(connector.as_ref(), &settings, options).await?;
        result.fetched_count = fetched.fetched_count;
        result.rejected_count = fetched.rejected_count;
        result.failed_count = fetched.failed_count;
        result.request_count = fetched.request_count;
        result.samples = fetched.samples;
        result.samples.truncate(MAX_SAMPLES);
        result.warnings.extend(fetched.warnings);
        result.provider_details = fetched.details;
        // What is no record of the product's will be none however often it is read, so it does not
        // hold the cursor; one that could not be made into an event may be, so its window is read
        // again, shorter each time until it is moved past.
        result.complete = fetched.complete && fetched.failed_count == 0;
        ending.resume_after = fetched.resume_after.filter(|_| !fetched.complete);
        ending.only_records_failed = fetched.complete && fetched.failed_count > 0;
        if fetched.rejected_count > 0 {
            result.warnings.push(format!(
                "{} returned records were discarded because they do not look like {} {records}.",
                fetched.rejected_count, definition.title
            ));
        }
        if fetched.failed_count > 0 {
            result.warnings.push(format!(
                "{} records could not be normalized and were not imported.",
                fetched.failed_count
            ));
        }
        result.checks.extend(fetched.checks);
        // Never a pass for a window that was not read to its end: it would say nothing is missing
        // while records are.
        let (status, was_cut_short) = if fetched.failed_count > 0 {
            (CheckStatus::Fail, !fetched.complete)
        } else if fetched.rejected_count > 0 || !fetched.complete {
            (CheckStatus::Warn, !fetched.complete)
        } else {
            (CheckStatus::Pass, false)
        };
        result.checks.push(phase.check(
            "read",
            status,
            format!(
                "{} {records} recognized; {} rejected; {} failed; {} request{}.{}",
                fetched.events.len(),
                fetched.rejected_count,
                fetched.failed_count,
                fetched.request_count,
                if fetched.request_count == 1 { "" } else { "s" },
                if was_cut_short {
                    " The window was not read completely; the warnings say what stopped the read."
                } else {
                    ""
                }
            ),
        ));
        if self.options.run_type == RunType::Preview {
            return Ok(());
        }

        *phase = Phase::new("Import records");
        // An import's alerts are history, events and no cases, but for those that no poll has read
        // yet: stored, they are imported already for the next one.
        let (new, others): (Vec<_>, Vec<_>) = fetched
            .events
            .into_iter()
            .partition(|event| unread.contains(&event.event_uid));
        self.store(new, true, result).await?;
        let new = result.ingested_count;
        let opens_cases = self.options.run_type == RunType::Poll;
        self.store(others, opens_cases, result).await?;
        let of_new = if new > 0 {
            format!(" No poll had read {new} of them yet: the alerts among those open cases as a poll's do.")
        } else {
            String::new()
        };
        result.checks.push(phase.check(
            "import",
            CheckStatus::Pass,
            format!(
                "{} imported; {} already imported.{of_new}",
                result.ingested_count, result.duplicate_count
            ),
        ));
        let sweep = self.window.poll.as_ref().and_then(|poll| poll.late_sweep);
        if let Some(sweep) = sweep {
            self.sweep_late(connector, &settings, sweep, left, result)
                .await;
        }
        Ok(())
    }

    /// Reads the run's window. What an import's holds that no poll has read yet is read first and
    /// by itself, as only the product tells when it made what. Of a connection that is not enabled
    /// everything is history: it is not polled.
    async fn fetch(
        &self,
        connector: &dyn SecurityEventConnector,
        settings: &ConnectorSettings,
        options: FetchOptions,
    ) -> Result<Fetched, ConnectorError> {
        let started = Instant::now();
        let after = |fetched: &FetchResult| {
            let (requests, records) = (fetched.request_count, fetched.fetched_count);
            left_of(options, requests, records, started.elapsed())
        };
        let is_polled = self.connection.is_enabled;
        let Some(unread) = self.window.unread.filter(|_| is_polled) else {
            let window = connector
                .fetch_events(settings, self.window.read, &options)
                .await?;
            let left = after(&window);
            return Ok(Fetched {
                window,
                unread: HashSet::new(),
                left,
            });
        };
        let mut window = connector.fetch_events(settings, unread, &options).await?;
        for check in &mut window.checks {
            check.name.push_str(" (not polled yet)");
        }
        let ids: HashSet<String> = (window.events.iter())
            .map(|event| event.event_uid.clone())
            .collect();
        let before = FetchWindow {
            end: unread.start,
            ..self.window.read
        };
        let left = after(&window);
        if before.start < before.end {
            if left.is_spent {
                window.complete = false;
                window.warnings.push(format!(
                    "What no poll has read yet took this run's whole budget, so the {}s from {} to {} were not read. Import them by themselves.",
                    self.definition.imported_record_name, iso(before.start), iso(before.end)
                ));
            } else {
                let options = FetchOptions {
                    purpose: options.purpose,
                    sample_limit: options.sample_limit,
                    ..left.options
                };
                let read = connector.fetch_events(settings, before, &options).await?;
                add_to(&mut window, read);
            }
        }
        let left = after(&window);
        Ok(Fetched {
            window,
            unread: ids,
            left,
        })
    }

    async fn test(
        &self,
        connector: &dyn SecurityEventConnector,
        settings: &ConnectorSettings,
        result: &mut RunResult,
    ) -> Result<(), RunError> {
        let tested = connector
            .test_connection(
                settings,
                &TestOptions {
                    request_timeout: POLL_REQUEST_TIMEOUT,
                    skip_availability: true,
                },
            )
            .await;
        let failed = tested
            .checks
            .iter()
            .find(|check| check.status == CheckStatus::Fail)
            .map(|check| format!("{}: {}", check.name, check.message));
        result.checks.extend(tested.checks);
        match failed {
            Some(failed) => Err(RunError::Own(failed)),
            None => Ok(()),
        }
    }

    /// Reads what came before the window again, for records the product made readable late
    /// (`sweepLateRecords`), within what the window left of the fetch's bounds. It is an addition:
    /// what stops it is a warning of its own, and never holds the cursor; the next sweep reads what
    /// is still in its reach.
    async fn sweep_late(
        &self,
        connector: Arc<dyn SecurityEventConnector>,
        settings: &ConnectorSettings,
        sweep: FetchWindow,
        left: Left,
        result: &mut RunResult,
    ) {
        let phase = Phase::new(LATE_SWEEP_CHECK.1);
        let records = format!("{}s", self.definition.imported_record_name);
        let (from, to) = (iso(sweep.start), iso(sweep.end));
        let mut swept = LateSweepResult {
            window_start: from.clone(),
            window_end: to.clone(),
            ..LateSweepResult::default()
        };
        if left.is_spent {
            let message = format!("The window took this poll's whole budget, so the {records} from {from} to {to} were not read again for ones made readable late.");
            result.warnings.push(message.clone());
            result
                .checks
                .push(phase.check(LATE_SWEEP_CHECK.0, CheckStatus::Warn, message));
            result.late_sweep = Some(swept);
            return;
        }
        let (ingested, duplicates) = (result.ingested_count, result.duplicate_count);
        let read = async {
            let fetched = connector
                .fetch_events(settings, sweep, &left.options)
                .await
                .inspect_err(|error| {
                    if let Some(summary) = error.summary() {
                        swept.fetched_count = summary.fetched_count;
                        swept.request_count = summary.request_count;
                    }
                })?;
            swept.fetched_count = fetched.fetched_count;
            swept.request_count = fetched.request_count;
            swept.complete = fetched.complete && fetched.failed_count == 0;
            self.store(fetched.events, true, result).await?;
            Ok::<_, RunError>((fetched.warnings, fetched.failed_count, fetched.complete))
        }
        .await;
        result.fetched_count += swept.fetched_count;
        result.request_count += swept.request_count;
        swept.ingested_count = result.ingested_count - ingested;
        swept.duplicate_count = result.duplicate_count - duplicates;
        let (status, message) = match read {
            Ok((warnings, failed, is_whole)) => {
                result.warnings.extend(
                    warnings
                        .into_iter()
                        .map(|warning| format!("Late sweep: {warning}")),
                );
                let not_made = if failed > 0 {
                    format!(" {failed} could not be normalized.")
                } else {
                    String::new()
                };
                let stopped = if is_whole {
                    ""
                } else {
                    " The sweep stopped before reading all of it; the warnings say why."
                };
                (
                    if swept.complete {
                        CheckStatus::Pass
                    } else {
                        CheckStatus::Warn
                    },
                    format!("Read the {records} from {from} to {to} again, for ones {} made readable late: {} read, {} imported, {} imported before.{not_made}{stopped}", self.definition.title, swept.fetched_count, swept.ingested_count, swept.duplicate_count),
                )
            }
            Err(error) => {
                let message = error.message();
                swept.complete = false;
                swept.error = Some(message.clone());
                result.warnings.push(format!("The {records} from {from} to {to} were not read again for ones made readable late: {message} The window itself was read and imported."));
                (CheckStatus::Warn, message)
            }
        };
        result
            .checks
            .push(phase.check(LATE_SWEEP_CHECK.0, status, message));
        result.late_sweep = Some(swept);
    }

    /// Stores the records that are not stored yet, and opens the cases of the alerts among them
    /// (`ingest`).
    async fn store(
        &self,
        events: Vec<NormalizedEvent>,
        opens_cases: bool,
        result: &mut RunResult,
    ) -> Result<(), RunError> {
        let mut seen: HashSet<String> = HashSet::new();
        let read = events.len();
        let unique: Vec<NormalizedEvent> = events
            .into_iter()
            .filter(|event| seen.insert(event.event_uid.clone()))
            .collect();
        result.duplicate_count += (read - unique.len()) as u64;
        if unique.is_empty() {
            return Ok(());
        }
        let clickhouse = self
            .runs
            .deps
            .clickhouse
            .as_ref()
            .ok_or_else(|| "The analytics database is not reachable.".to_string())?;
        let (runs, connection, definition) = (self.runs, self.connection, self.definition);
        let looked_up = unique.len();
        let NewEvents { fresh, rows, .. } =
            new_events_of(runs, connection, definition, clickhouse, unique).await?;
        result.duplicate_count += (looked_up - fresh.len()) as u64;
        if fresh.is_empty() {
            return Ok(());
        }
        let mut line = cases::line_of(runs, connection);
        if opens_cases {
            cases::put_in_line(&mut line, connection, definition, &fresh, &rows).await?;
        }
        // Judged by the project's real-time rules a few seconds from now, once they can be read.
        real_time::screen(&runs.deps.pool, connection.project_id, &rows).await?;
        // Every finding of the batch, as Node's `recordRisk` reads them, once it holds an alert.
        let risk = if opens_cases && fresh.iter().any(cases::is_alert) {
            cases::note_risk(runs, connection, definition, &fresh).await
        } else {
            NotedRisk::default()
        };
        insert_at_once(clickhouse, &rows).await?;
        result.ingested_count += rows.len() as u64;
        if opens_cases {
            cases::open_cases(runs, &mut line, risk).await;
        }
        let times = |pick: fn(String, String) -> String, so_far: Option<String>| {
            fresh
                .iter()
                .zip(&rows)
                .map(|(event, row)| stored_time(event, row))
                .chain(so_far)
                .reduce(pick)
        };
        result.event_time_start = times(std::cmp::min, result.event_time_start.take());
        result.event_time_end = times(std::cmp::max, result.event_time_end.take());
        Ok(())
    }
}

/// The records of a batch that are not stored yet, ready to be.
pub(super) struct NewEvents {
    /// The records.
    pub(super) fresh: Vec<NormalizedEvent>,
    /// Their rows.
    pub(super) rows: Vec<Value>,
    /// Decisions CrowdSec took on the project's own addresses, already stamped onto `fresh`.
    pub(super) own_address_bans: Vec<CrowdSecOwnAddressBan>,
}

/// Looks `events` up and makes those that are not there ready to be stored as the connection's
/// (`lookUpAndInsert`): a poll's records and the alerts a product sends through its connection
/// alike. [`insert_at_once`] stores them, once their alerts are in line for their cases and the
/// rules that run in real time are told of them.
pub(super) async fn new_events_of(
    runs: &SecurityConnections,
    connection: &Connection,
    definition: &'static ConnectorDefinition,
    clickhouse: &ClickHouseClient,
    events: Vec<NormalizedEvent>,
) -> Result<NewEvents, RunError> {
    let project_id = connection.project_id;
    let cluster = runs.cluster();
    let source = DedupeSource {
        project_id,
        vendor_name: definition.vendor_name,
        product_name: definition.product_name,
        cluster: &cluster,
    };
    let lookup = lookup_of(&events, &LookupOptions::at(now()));
    let existing = find_existing_event_uids(clickhouse, &source, &lookup, None, false).await?;
    let mut fresh: Vec<NormalizedEvent> = events
        .into_iter()
        .filter(|event| !existing.ids.contains(&event.event_uid))
        .collect();
    if fresh.is_empty() {
        return Ok(NewEvents {
            fresh,
            rows: Vec::new(),
            own_address_bans: Vec::new(),
        });
    }
    let service =
        telemetry_service_from_name(&runs.deps.pool, project_id, definition.product_name).await?;
    crate::threat_intel::enricher::enrich_normalized_events(clickhouse, project_id, &mut fresh)
        .await;
    let mut own_address_bans =
        if connection.provider == Some(ou_security_connectors::Provider::CrowdSec) {
            find_own_address_bans(runs, project_id, &fresh).await?
        } else {
            Vec::new()
        };
    if !own_address_bans.is_empty() {
        mark_findings(&mut fresh, &mut own_address_bans);
    }
    let stored_at = now();
    let rows: Vec<Value> = fresh
        .iter_mut()
        .map(|event| {
            event.vendor_name = definition.vendor_name.to_string();
            event.product_name = definition.product_name.to_string();
            for (key, value) in [
                (CONNECTION_ID_ATTRIBUTE, connection.id.to_string()),
                (
                    CONNECTION_PROVIDER_ATTRIBUTE,
                    definition.provider.to_string(),
                ),
            ] {
                event
                    .attributes
                    .insert(key.to_string(), Value::String(value));
            }
            build_security_event_row(event, project_id, &service, stored_at)
        })
        .collect();
    Ok(NewEvents {
        fresh,
        rows,
        own_address_bans,
    })
}

/// When an event is stored as having happened: its own time, or when it was stored for one a row
/// does not keep.
fn stored_time(event: &NormalizedEvent, row: &Value) -> String {
    row.get("time")
        .and_then(Value::as_str)
        .and_then(|time| ou_db_ch::parse_datetime_str(time).ok())
        .map_or_else(|| iso(event.time), iso)
}

/// Stores `rows` and waits until they can be read: the source's lock must not be given back while
/// the next read of it would not find them.
pub(super) async fn insert_at_once(
    clickhouse: &ClickHouseClient,
    rows: &[Value],
) -> Result<(), String> {
    let settings = ClickHouseInsertSettings {
        async_insert: false,
        additional_settings: BTreeMap::from([(
            "insert_distributed_sync".to_string(),
            "1".to_string(),
        )]),
        ..ClickHouseInsertSettings::default()
    };
    for chunk in rows.chunks(1000) {
        let mut body = String::new();
        for row in chunk {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        let _turn = turn_to_write(chunk).await;
        // The next read of the source starts where the last one stored did.
        let stored = clickhouse.insert_json_each_row_bytes_with_settings(
            "SecurityEventItemV1",
            body.as_bytes(),
            &settings,
        );
        of_kept_rows(stored)
            .await
            .map_err(|error| format!("The security events could not be stored: {error}"))?;
    }
    Ok(())
}

/// What is left of `options` after a fetch that took as much.
fn left_of(options: FetchOptions, requests: u64, records: u64, took: Duration) -> Left {
    let max_requests = options.max_requests.saturating_sub(requests);
    let records = usize::try_from(records).unwrap_or(usize::MAX);
    let max_events = options.max_events.saturating_sub(records);
    let max_duration = options.max_duration.map(|most| most.saturating_sub(took));
    Left {
        is_spent: max_requests == 0
            || max_events == 0
            || max_duration.is_some_and(|left| left.is_zero()),
        options: FetchOptions {
            max_requests,
            max_events,
            max_duration,
            sample_limit: 0,
            purpose: FetchPurpose::LateSweep,
            ..options
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{add_to, insert_at_once, FetchResult};
    use crate::security_event_rows::tests::histories_are_written_one_after_the_other;
    use serde_json::{json, Value};

    #[tokio::test]
    async fn the_histories_of_several_products_are_written_one_after_the_other(
    ) -> Result<(), Box<dyn std::error::Error>> {
        histories_are_written_one_after_the_other(|clickhouse, rows| async move {
            insert_at_once(&clickhouse, &rows).await
        })
        .await
    }

    #[test]
    fn two_reads_of_one_import_are_told_as_one() {
        let read = |fetched_count: u64, complete: bool, details: Value| FetchResult {
            fetched_count,
            complete,
            request_count: 2,
            warnings: vec!["The rule list was not read.".to_string()],
            details: details.as_object().cloned(),
            ..FetchResult::default()
        };
        let mut both = read(
            3,
            true,
            json!({
                "basis": "CREATED_TIME",
                "sourceCounts": { "alerts": 2, "curated": 1 },
                "creationLag": { "measured": 3, "maxLagMinutes": 61 },
            }),
        );
        let older = json!({
            "basis": "DETECTION_TIME",
            "sourceCounts": { "alerts": 4 },
            "creationLag": { "measured": 4, "maxLagMinutes": 7 },
            "zonesRead": ["example.com"],
        });
        add_to(&mut both, read(4, false, older));

        assert_eq!(
            (both.fetched_count, both.request_count, both.complete),
            (7, 4, false)
        );
        assert_eq!(both.warnings, ["The rule list was not read."]);
        let told = json!({
            "basis": "DETECTION_TIME",
            "sourceCounts": { "alerts": 6, "curated": 1 },
            "creationLag": { "measured": 7, "maxLagMinutes": 61 },
            "zonesRead": ["example.com"],
        });
        assert_eq!(both.details.map(Value::Object), Some(told));
    }
}
