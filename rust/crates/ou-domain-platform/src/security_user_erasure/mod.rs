//! Security Events user-vault erasure worker (`SecurityUserErasure.ts`, #10908, #11044, #11130,
//! #11160, #11230, #11231, #11447, #11535, #12246, #12590, #12609).
//!
//! Moves every open `SecurityUserErasureRequest` (`Pending` / `InProgress`) through its exact
//! Node lifecycle:
//!
//! 1. `Pending`: waits [`SUPPRESSION_SETTLE_MS`] so every process refreshes
//!    its [`get_erased_tokens`](ou_telemetry::security_vault::get_erased_tokens) and refuses the tokens at ingest/lookup, then atomically claims
//!    `Pending -> InProgress`.
//! 2. `InProgress` tell (`run_erasure`):
//!    - `Names`: collects names from `userToErase` spellings, `namesToErase`, ClickHouse vault
//!      rows, and ClickHouse events (stretch-by-stretch);
//!    - `Records`: discovers correlation values, persists encrypted `namesToErase`, rewrites
//!      Postgres detections, cases, entity risk, AI actions, playbook runs, alerts/incidents
//!      fingerprints + STIX indicators + confidence + re-derived priority/severity;
//!    - `Events`: rewrites threat-intel stamps and counts named events stretch-by-stretch, then
//!      puts Hash tokens back into `SecurityEventItemV1Local` and deletes `SecurityUserVaultV1Local`
//!      rows.
//! 3. Subsequent ticks: waits while `system.mutations` shows pending mutations, runs resumable
//!    stretch verification (`check_now`), and runs resumable Detection Findings passes
//!    (`continue_findings`).
//! 4. `Completed`: after a final Detection Findings pass started at least
//!    [`DETECTION_TURN_SETTLE_MS`] after clean confirmation finds 0 changes, confirms ClickHouse
//!    clean one last time, runs one final Postgres sweep, marks `Completed`, and wipes
//!    `userToErase` & `namesToErase`.
//! 5. `Failed`: retries with linear backoff (`attempts * RETRY_BACKOFF_MS`) up to
//!    [`MAX_ERASURE_ATTEMPTS`], then marks `Failed`, wipes `userToErase` & `namesToErase`, and
//!    emails the project's owners.

pub mod events;
pub mod findings;
pub mod mutations;
pub mod progress;
pub mod records;
pub mod rederive;
pub mod threat_stamps;
pub mod unnaming;

use crate::security_data_hooks::security_record_hooks::{
    compute_scrub_hash_token, get_erasure_spellings,
};
use chrono::{DateTime, Utc};
use events::{
    can_plan_stretch_from, count_events_by_hour, count_named_events, count_vault_rows_of_tokens,
    erase_vault_tokens, find_named_pairs, find_vault_entries_of_tokens, plan_events_stretch,
    unname_events, SecurityEventsByHour, SecurityEventsStretch, MAX_EVENT_HOURS_PER_READ,
    SECURITY_EVENTS_LOCAL_TABLE, SECURITY_USER_VAULT_LOCAL_TABLE,
};
use findings::scan_findings;
use mutations::is_any_pending;
use ou_crypto::{encrypt, try_read_stored_value, CryptoError};
use ou_db_ch::{ClickHouseClient, ClickHouseError, QuerySettings, TimeoutOverflowMode};
use ou_runtime::job_failures::one_failed;
use ou_security::log_parsers::scrubbed::is_current_scrub_hash_token;
use ou_telemetry::security_vault::ERASED_TOKENS_CACHE_TTL;
use ou_workers::execution::JobDeadline;
use ou_workers::owed_notices::{Notice as _, ProjectOwnersEmail};
use ou_workers::ExecutorDeps;
use progress::{
    get_events_unnamed, iso_millis, parse_time_ms, read_erasure_progress,
    to_stored_erasure_progress, SecurityUserErasureCheckPass, SecurityUserErasureFindingsPass,
    SecurityUserErasureProgress, SecurityUserErasureTellPass, SecurityUserErasureTellStep,
};
use records::{find_correlation_values, rewrite_fingerprints, unname_records};
use serde_json::Value;
use sqlx::Row;
use std::collections::BTreeMap;
use threat_stamps::{has_stamps_left, rewrite_stamps, MAX_STAMPS_PER_RUN};
use unnaming::ErasedName;
use uuid::Uuid;

/// Maximum failed runs before marking `Failed` (`MAX_ERASURE_ATTEMPTS`).
pub const MAX_ERASURE_ATTEMPTS: i32 = 5;

/// Max open requests processed in one tick (`MAX_ERASURE_REQUESTS_PER_RUN`).
pub const MAX_ERASURE_REQUESTS_PER_RUN: i64 = 50;

/// Settle delay after filing before first deletion (`SUPPRESSION_SETTLE_MS`, 2 min).
pub const SUPPRESSION_SETTLE_MS: i64 = 2 * ERASED_TOKENS_CACHE_TTL.as_millis() as i64;

/// Wait before re-telling ClickHouse if still not clean (`RESUBMIT_AFTER_MS`, 30 min).
pub const RESUBMIT_AFTER_MS: i64 = 30 * 60 * 1000;

/// Linear retry backoff multiplier per attempt (`RETRY_BACKOFF_MS`, 10 min).
pub const RETRY_BACKOFF_MS: i64 = 10 * 60 * 1000;

/// Settle delay after ClickHouse is clean before final findings pass (`DETECTION_TURN_SETTLE_MS`, 12m30s).
pub const DETECTION_TURN_SETTLE_MS: i64 = 12 * 60 * 1000 + 30 * 1000;

/// Max execution time per stretch read (`ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS`, 2 min).
pub const ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS: u32 = 2 * 60;

/// Max events read per stretch (`ERASURE_CHECK_EVENTS_PER_READ`).
pub const ERASURE_CHECK_EVENTS_PER_READ: u64 = 10 * 1000 * 1000;

/// Remaining deadline room required to start another stretch (`ERASURE_CHECK_ROOM_MS`, 6 min).
pub const ERASURE_CHECK_ROOM_MS: i64 = 3 * (ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS as i64) * 1000;

/// Default ClickHouse cluster name when `CLICKHOUSE_CLUSTER_NAME` is unset.
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";

/// Max length of `failureReason` column (`ColumnLength.LongText`).
const MAX_FAILURE_REASON_LEN: usize = 500;

/// Tunable runtime parameters for [`process_open_requests_with_options`].
#[derive(Debug, Clone)]
pub struct SecurityUserErasureOptions {
    /// Current wall clock time.
    pub now: DateTime<Utc>,
    /// Job execution deadline.
    pub deadline: JobDeadline,
    /// `Pending` settle delay (production: [`SUPPRESSION_SETTLE_MS`]).
    pub suppression_settle_ms: i64,
    /// Clean-to-final-pass settle delay (production: [`DETECTION_TURN_SETTLE_MS`]).
    pub detection_turn_settle_ms: i64,
    /// Re-tell delay if ClickHouse stays dirty (production: [`RESUBMIT_AFTER_MS`]).
    pub resubmit_after_ms: i64,
    /// Per-attempt retry backoff (production: [`RETRY_BACKOFF_MS`]).
    pub retry_backoff_ms: i64,
    /// Events read per stretch (production: [`ERASURE_CHECK_EVENTS_PER_READ`]).
    pub events_per_read: u64,
    /// Whether ClickHouse mutations run with `mutations_sync = 1` (production: `false`).
    pub sync_mutations: bool,
}

impl Default for SecurityUserErasureOptions {
    fn default() -> Self {
        Self {
            now: Utc::now(),
            deadline: JobDeadline::none(),
            suppression_settle_ms: SUPPRESSION_SETTLE_MS,
            detection_turn_settle_ms: DETECTION_TURN_SETTLE_MS,
            resubmit_after_ms: RESUBMIT_AFTER_MS,
            retry_backoff_ms: RETRY_BACKOFF_MS,
            events_per_read: ERASURE_CHECK_EVENTS_PER_READ,
            sync_mutations: false,
        }
    }
}

/// Summary returned by [`process_open_requests`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ErasureRunSummary {
    /// Total open requests inspected.
    pub requests_processed: u64,
    /// Requests transitioned to `Completed` during this tick.
    pub requests_completed: u64,
    /// Requests that failed an attempt during this tick.
    pub requests_failed: u64,
}

/// Counts stored on a `SecurityUserErasureRequest`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ErasureCounts {
    /// Vault rows deleted.
    pub vault_entries_deleted: u64,
    /// Events + findings unnamed.
    pub events_unnamed: u64,
    /// Cases unnamed.
    pub cases_unnamed: u64,
    /// AI proposals + waiting playbook runs withdrawn/cancelled.
    pub proposals_withdrawn: u64,
}

#[derive(Debug, Clone)]
struct OpenErasureRequest {
    id: Uuid,
    project_id: Uuid,
    user_to_erase: Option<String>,
    names_to_erase: Option<String>,
    progress: Option<Value>,
    tokens: Vec<String>,
    status: String,
    requested_at: Option<DateTime<Utc>>,
    attempts: i32,
    counts: ErasureCounts,
    failure_reason: Option<String>,
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErasureCheck {
    Clean,
    NotClean,
    Later,
}

#[derive(Debug)]
enum RequestError {
    ReadTimeout(String),
    Other(String),
}

impl RequestError {
    fn message(&self) -> &str {
        match self {
            Self::ReadTimeout(m) | Self::Other(m) => m,
        }
    }

    fn is_read_timeout(&self) -> bool {
        matches!(self, Self::ReadTimeout(_))
    }
}

fn check_read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(ERASURE_CHECK_READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

fn is_clickhouse_timeout(err: &ClickHouseError) -> bool {
    if err.is_timeout() {
        return true;
    }
    let msg = err.to_string().to_lowercase();
    msg.contains("timeout_exceeded") || msg.contains("max_execution_time")
}

fn has_room_for(deadline: &JobDeadline, room_ms: i64) -> bool {
    if deadline.has_passed() {
        return false;
    }
    match deadline.remaining_ms(Utc::now()) {
        None => true,
        Some(rem_ms) => i64::try_from(rem_ms).unwrap_or(i64::MAX) >= room_ms,
    }
}

fn distinct_names(names: Vec<ErasedName>) -> Vec<ErasedName> {
    let mut seen: BTreeMap<(String, String), ErasedName> = BTreeMap::new();
    for name in names {
        let named = name.named.trim().to_string();
        let hashed = name.hashed.trim().to_string();
        if !named.is_empty() && !hashed.is_empty() && named != hashed {
            seen.insert(
                (named.clone(), hashed.clone()),
                ErasedName { named, hashed },
            );
        }
    }
    seen.into_values().collect()
}

fn decode_encrypted(
    raw: Option<&str>,
    encryption_secret: &str,
    previous_secret: Option<&str>,
) -> Result<String, CryptoError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(String::new());
    };
    try_read_stored_value(raw, encryption_secret, previous_secret)
}

fn read_request_names(
    request: &OpenErasureRequest,
    encryption_secret: &str,
    previous_secret: Option<&str>,
) -> Result<Vec<ErasedName>, RequestError> {
    let decoded = decode_encrypted(
        request.names_to_erase.as_deref(),
        encryption_secret,
        previous_secret,
    )
    .map_err(|err| {
        RequestError::Other(format!(
            "The erasure request's encrypted names could not be read: {err}"
        ))
    })?;
    if decoded.is_empty() {
        return Ok(Vec::new());
    }
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&decoded) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(named) = obj.get("named").and_then(Value::as_str) else {
            continue;
        };
        let Some(hashed) = obj.get("hashed").and_then(Value::as_str) else {
            continue;
        };
        if !named.trim().is_empty() && !hashed.trim().is_empty() && named != hashed {
            out.push(ErasedName {
                named: named.to_string(),
                hashed: hashed.to_string(),
            });
        }
    }
    Ok(out)
}

fn encode_request_names(names: &[ErasedName], encryption_secret: &str) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let json_text = serde_json::to_string(names).ok()?;
    Some(encrypt(&json_text, encryption_secret))
}

fn typed_names(
    request: &OpenErasureRequest,
    encryption_secret: &str,
    previous_secret: Option<&str>,
) -> Result<Vec<ErasedName>, RequestError> {
    let user = decode_encrypted(
        request.user_to_erase.as_deref(),
        encryption_secret,
        previous_secret,
    )
    .map_err(|err| {
        RequestError::Other(format!(
            "The erasure request's encrypted user could not be read: {err}"
        ))
    })?;
    if user.is_empty() {
        return Ok(Vec::new());
    }
    let project_str = request.project_id.to_string();
    Ok(get_erasure_spellings(&user)
        .into_iter()
        .map(|spelling| ErasedName {
            hashed: compute_scrub_hash_token(&project_str, &spelling, encryption_secret),
            named: spelling,
        })
        .collect())
}

fn get_kept_names(
    request: &OpenErasureRequest,
    encryption_secret: &str,
    previous_secret: Option<&str>,
) -> Result<Vec<ErasedName>, RequestError> {
    let mut all = typed_names(request, encryption_secret, previous_secret)?;
    all.extend(read_request_names(
        request,
        encryption_secret,
        previous_secret,
    )?);
    Ok(distinct_names(all))
}

fn did_last_run_fail(request: &OpenErasureRequest) -> bool {
    request
        .failure_reason
        .as_deref()
        .is_some_and(|r| !r.trim().is_empty())
}

fn is_backing_off(request: &OpenErasureRequest, now: DateTime<Utc>, retry_backoff_ms: i64) -> bool {
    if !did_last_run_fail(request) {
        return false;
    }
    let attempts = i64::from(request.attempts.max(1));
    let updated_ms = request.updated_at.map_or(0, |dt| dt.timestamp_millis());
    updated_ms.saturating_add(attempts.saturating_mul(retry_backoff_ms)) > now.timestamp_millis()
}

fn truncate_failure_reason(reason: &str) -> String {
    if reason.chars().count() <= MAX_FAILURE_REASON_LEN {
        reason.to_string()
    } else {
        reason.chars().take(MAX_FAILURE_REASON_LEN).collect()
    }
}

fn clickhouse_cluster(deps: &ExecutorDeps) -> Result<String, String> {
    let cluster = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());
    if !cluster
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!(
            "CLICKHOUSE_CLUSTER_NAME must be letters, digits, '_', '-' and '.', not {cluster:?}"
        ));
    }
    Ok(cluster)
}

/// Processes all open `SecurityUserErasureRequest` rows with production Node defaults.
#[cfg(any(test, feature = "testkit"))]
pub async fn process_open_requests(deps: &ExecutorDeps) -> Result<ErasureRunSummary, String> {
    process_open_requests_with_options(deps, &SecurityUserErasureOptions::default()).await
}

/// Processes all open `SecurityUserErasureRequest` rows with explicit `options` (for tests and
/// deadline-bounded cron ticks).
pub async fn process_open_requests_with_options(
    deps: &ExecutorDeps,
    options: &SecurityUserErasureOptions,
) -> Result<ErasureRunSummary, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "userToErase", "namesToErase", "progress", "tokens",
                  "status", "requestedAt", "attempts", "vaultEntriesDeleted", "eventsUnnamed",
                  "casesUnnamed", "proposalsWithdrawn", "failureReason", "updatedAt"
           FROM "SecurityUserErasureRequest"
           WHERE "deletedAt" IS NULL
             AND "status" IN ('Pending', 'InProgress', 'Running')
           ORDER BY "requestedAt" ASC NULLS FIRST, "createdAt" ASC
           LIMIT $1"#,
    )
    .bind(MAX_ERASURE_REQUESTS_PER_RUN)
    .fetch_all(&deps.pool)
    .await
    .map_err(|e| format!("Failed to fetch open SecurityUserErasureRequest rows: {e}"))?;

    let mut summary = ErasureRunSummary::default();
    for row in rows {
        if options.deadline.has_passed() {
            break;
        }
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let tokens_val: Option<Value> = row.try_get("tokens").ok().flatten();
        let tokens = tokens_val
            .and_then(|v| v.as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|item| item.as_str().map(ToString::to_string))
                    .filter(|tok| is_current_scrub_hash_token(tok))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let status: String = row
            .try_get::<Option<String>, _>("status")
            .ok()
            .flatten()
            .unwrap_or_default();
        let normalized_status = if status == "Running" {
            "InProgress".to_string()
        } else {
            status
        };

        let request = OpenErasureRequest {
            id,
            project_id,
            user_to_erase: row.try_get("userToErase").ok().flatten(),
            names_to_erase: row.try_get("namesToErase").ok().flatten(),
            progress: row.try_get("progress").ok().flatten(),
            tokens,
            status: normalized_status,
            requested_at: row.try_get("requestedAt").ok().flatten(),
            attempts: row
                .try_get::<Option<i32>, _>("attempts")
                .ok()
                .flatten()
                .unwrap_or(0),
            counts: ErasureCounts {
                vault_entries_deleted: u64::try_from(
                    row.try_get::<Option<i32>, _>("vaultEntriesDeleted")
                        .ok()
                        .flatten()
                        .unwrap_or(0)
                        .max(0),
                )
                .unwrap_or(0),
                events_unnamed: u64::try_from(
                    row.try_get::<Option<i32>, _>("eventsUnnamed")
                        .ok()
                        .flatten()
                        .unwrap_or(0)
                        .max(0),
                )
                .unwrap_or(0),
                cases_unnamed: u64::try_from(
                    row.try_get::<Option<i32>, _>("casesUnnamed")
                        .ok()
                        .flatten()
                        .unwrap_or(0)
                        .max(0),
                )
                .unwrap_or(0),
                proposals_withdrawn: u64::try_from(
                    row.try_get::<Option<i32>, _>("proposalsWithdrawn")
                        .ok()
                        .flatten()
                        .unwrap_or(0)
                        .max(0),
                )
                .unwrap_or(0),
            },
            failure_reason: row.try_get("failureReason").ok().flatten(),
            updated_at: row.try_get("updatedAt").ok().flatten(),
        };

        summary.requests_processed = summary.requests_processed.saturating_add(1);
        match process_request(deps, &request, options).await {
            ProcessOutcome::Done => {}
            ProcessOutcome::Completed => {
                summary.requests_completed = summary.requests_completed.saturating_add(1);
            }
            ProcessOutcome::Failed => {
                summary.requests_failed = summary.requests_failed.saturating_add(1);
            }
        }
    }

    Ok(summary)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessOutcome {
    Done,
    Completed,
    Failed,
}

async fn process_request(
    deps: &ExecutorDeps,
    request: &OpenErasureRequest,
    options: &SecurityUserErasureOptions,
) -> ProcessOutcome {
    if is_backing_off(request, options.now, options.retry_backoff_ms) {
        return ProcessOutcome::Done;
    }

    let result = process_request_inner(deps, request, options).await;
    match result {
        Ok(completed) => {
            if completed {
                ProcessOutcome::Completed
            } else {
                ProcessOutcome::Done
            }
        }
        Err(err) => {
            if options.deadline.has_passed() && !err.is_read_timeout() {
                tracing::info!(
                    request_id = %request.id,
                    "SecurityUserErasure: stopped when run deadline expired; a later run carries on"
                );
                return ProcessOutcome::Done;
            }
            record_failure(deps, request, err.message(), options.now).await;
            ProcessOutcome::Failed
        }
    }
}

async fn process_request_inner(
    deps: &ExecutorDeps,
    request: &OpenErasureRequest,
    options: &SecurityUserErasureOptions,
) -> Result<bool, RequestError> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err(RequestError::Other(
            "ClickHouse client is unavailable; cannot erase security user events or vault entries."
                .to_string(),
        ));
    };
    let ch = ch.reading_from_primary();
    let cluster = clickhouse_cluster(deps).map_err(RequestError::Other)?;

    if request.status == "Pending" {
        let requested_ms = request.requested_at.map_or(0, |dt| dt.timestamp_millis());
        if requested_ms.saturating_add(options.suppression_settle_ms)
            > options.now.timestamp_millis()
        {
            return Ok(false);
        }

        let claimed = sqlx::query(
            r#"UPDATE "SecurityUserErasureRequest"
               SET "status" = 'InProgress', "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Pending'
               RETURNING "_id""#,
        )
        .bind(request.id)
        .bind(options.now)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|e| RequestError::Other(format!("Failed to claim Pending request: {e}")))?;

        if claimed.is_none() {
            return Ok(false);
        }
        return run_erasure(deps, &ch, &cluster, request, options).await;
    }

    if request.status != "InProgress" {
        return Ok(false);
    }

    let mut progress = read_erasure_progress(request.progress.as_ref());

    if did_last_run_fail(request) || progress.tell.is_some() {
        return run_erasure(deps, &ch, &cluster, request, options).await;
    }

    let changed_tables = [SECURITY_EVENTS_LOCAL_TABLE, SECURITY_USER_VAULT_LOCAL_TABLE];
    let max_age_secs = u64::try_from((options.resubmit_after_ms / 1000).max(1)).unwrap_or(1800);
    if is_any_pending(
        &ch,
        &cluster,
        &changed_tables,
        &request.tokens,
        max_age_secs,
    )
    .await
    {
        return Ok(false);
    }

    let told_at = progress
        .told_at
        .as_deref()
        .map(|s| parse_time_ms(Some(s)))
        .filter(|&ms| ms > 0)
        .unwrap_or_else(|| request.updated_at.map_or(0, |dt| dt.timestamp_millis()));
    let is_time_to_tell_again =
        told_at.saturating_add(options.resubmit_after_ms) <= options.now.timestamp_millis();
    let mut is_clean = progress.clean_since.is_some();
    let mut is_checked_now = false;

    if !is_clean
        && (is_time_to_tell_again
            || parse_time_ms(progress.checked_at.as_deref()) <= told_at
            || progress.check.is_some())
    {
        let found = check_now(deps, &ch, request, &mut progress, told_at, options).await?;
        is_checked_now = found != ErasureCheck::Later;
        is_clean = found == ErasureCheck::Clean;

        if found == ErasureCheck::NotClean && is_time_to_tell_again {
            return run_erasure(deps, &ch, &cluster, request, options).await;
        }
    }

    let enc = deps.service.encryption_secret();
    let prev = deps.env.previous_encryption_secret();
    let names = get_kept_names(request, enc, prev.as_deref())?;

    continue_findings(
        &FindingsContinuation {
            deps,
            ch: &ch,
            cluster: &cluster,
            request,
            counts: request.counts,
            is_clean,
            should_confirm_clean: is_clean && !is_checked_now,
            told_at,
            options,
        },
        &names,
        &mut progress,
    )
    .await
}

struct FindingsContinuation<'a> {
    deps: &'a ExecutorDeps,
    ch: &'a ClickHouseClient,
    cluster: &'a str,
    request: &'a OpenErasureRequest,
    counts: ErasureCounts,
    is_clean: bool,
    should_confirm_clean: bool,
    told_at: i64,
    options: &'a SecurityUserErasureOptions,
}

async fn run_erasure_names_step(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    request: &OpenErasureRequest,
    options: &SecurityUserErasureOptions,
    counts: ErasureCounts,
    progress: &mut SecurityUserErasureProgress,
    names: Vec<ErasedName>,
) -> Result<(bool, Vec<ErasedName>), RequestError> {
    let enc = deps.service.encryption_secret();
    let mut found = names;
    let vault_entries = find_vault_entries_of_tokens(ch, request.project_id, &request.tokens)
        .await
        .map_err(|e| RequestError::Other(format!("findEntriesOfTokens: {e}")))?;
    for entry in vault_entries {
        found.push(ErasedName {
            named: entry.user,
            hashed: entry.token,
        });
    }

    let is_read = read_tell_stretches(
        ch,
        request,
        progress,
        options,
        |stretch, _prog| {
            let tokens = request.tokens.clone();
            let project_id = request.project_id;
            async move {
                find_named_pairs(
                    ch,
                    project_id,
                    &tokens,
                    Some(stretch),
                    &check_read_settings(),
                )
                .await
            }
        },
        |pairs, prog| {
            for pair in pairs {
                found.push(ErasedName {
                    named: pair.named,
                    hashed: pair.hashed,
                });
            }
            let distinct = distinct_names(found.clone());
            let pool = &deps.pool;
            let req_id = request.id;
            let now = options.now;
            let prog_snapshot = prog.clone();
            async move {
                mark_in_progress(
                    pool,
                    req_id,
                    counts,
                    Some(&distinct),
                    Some(&prog_snapshot),
                    enc,
                    now,
                )
                .await
            }
        },
    )
    .await?;

    let distinct = distinct_names(found);
    if is_read {
        if let Some(tell) = progress.tell.as_mut() {
            tell.step = SecurityUserErasureTellStep::Records;
            tell.read_from = None;
        }
    }
    Ok((is_read, distinct))
}

async fn run_erasure_records_step(
    deps: &ExecutorDeps,
    request: &OpenErasureRequest,
    options: &SecurityUserErasureOptions,
    counts: &mut ErasureCounts,
    progress: &mut SecurityUserErasureProgress,
    mut names: Vec<ErasedName>,
) -> Result<Vec<ErasedName>, RequestError> {
    let enc = deps.service.encryption_secret();
    let corr = find_correlation_values(&deps.pool, enc, request.project_id, &names)
        .await
        .map_err(RequestError::Other)?;
    names.extend(corr);
    names = distinct_names(names);

    mark_in_progress(
        &deps.pool,
        request.id,
        *counts,
        Some(&names),
        Some(progress),
        enc,
        options.now,
    )
    .await
    .map_err(RequestError::Other)?;

    let rec_counts = unname_records(
        &deps.pool,
        &deps.service,
        enc,
        request.project_id,
        &names,
        options.now,
        &options.deadline,
    )
    .await
    .map_err(RequestError::Other)?;

    counts.cases_unnamed = counts.cases_unnamed.saturating_add(rec_counts.cases);
    counts.proposals_withdrawn = counts
        .proposals_withdrawn
        .saturating_add(rec_counts.proposals);
    if let Some(tell) = progress.tell.as_mut() {
        tell.step = SecurityUserErasureTellStep::Events;
        tell.read_from = None;
    }

    mark_in_progress(
        &deps.pool,
        request.id,
        *counts,
        None,
        Some(progress),
        enc,
        options.now,
    )
    .await
    .map_err(RequestError::Other)?;

    Ok(names)
}

struct ErasureStepCtx<'a> {
    deps: &'a ExecutorDeps,
    ch: &'a ClickHouseClient,
    cluster: &'a str,
    request: &'a OpenErasureRequest,
    options: &'a SecurityUserErasureOptions,
}

async fn run_erasure_events_step(
    ctx: &ErasureStepCtx<'_>,
    counts: ErasureCounts,
    progress: &mut SecurityUserErasureProgress,
    names: &[ErasedName],
) -> Result<bool, RequestError> {
    let ErasureStepCtx {
        deps,
        ch,
        cluster,
        request,
        options,
    } = *ctx;
    let enc = deps.service.encryption_secret();
    read_tell_stretches(
        ch,
        request,
        progress,
        options,
        |stretch, prog| {
            let tokens = request.tokens.clone();
            let project_id = request.project_id;
            let names_ref = names.to_vec();
            let current_stamps = prog.tell.as_ref().map_or(0, |t| t.stamps) as usize;
            let sync_mutations = options.sync_mutations;
            async move {
                let rewritten_stamps = if current_stamps < MAX_STAMPS_PER_RUN {
                    rewrite_stamps(
                        ch,
                        cluster,
                        enc,
                        project_id,
                        &tokens,
                        &names_ref,
                        Some(stretch),
                        MAX_STAMPS_PER_RUN - current_stamps,
                        &check_read_settings(),
                        sync_mutations,
                    )
                    .await?
                } else {
                    0
                };
                let named = count_named_events(
                    ch,
                    project_id,
                    &tokens,
                    Some(stretch),
                    &check_read_settings(),
                )
                .await?;
                Ok((rewritten_stamps, named))
            }
        },
        |(rewritten_stamps, named), prog| {
            if let Some(tell) = prog.tell.as_mut() {
                tell.stamps = tell.stamps.saturating_add(rewritten_stamps);
                tell.named_events = tell.named_events.saturating_add(named);
            }
            let pool = &deps.pool;
            let req_id = request.id;
            let now = options.now;
            let prog_snapshot = prog.clone();
            async move {
                mark_in_progress(pool, req_id, counts, None, Some(&prog_snapshot), enc, now).await
            }
        },
    )
    .await
}

async fn run_erasure(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    cluster: &str,
    request: &OpenErasureRequest,
    options: &SecurityUserErasureOptions,
) -> Result<bool, RequestError> {
    let enc = deps.service.encryption_secret();
    let prev = deps.env.previous_encryption_secret();
    let mut progress = read_erasure_progress(request.progress.as_ref());
    let mut counts = request.counts;

    if progress.tell.is_none() {
        progress.tell = Some(SecurityUserErasureTellPass {
            started_at: iso_millis(options.now),
            step: SecurityUserErasureTellStep::Names,
            read_from: None,
            named_events: 0,
            stamps: 0,
        });
        mark_progress(&deps.pool, request.id, &progress, None, options.now)
            .await
            .map_err(RequestError::Other)?;
    }

    let mut names = get_kept_names(request, enc, prev.as_deref())?;

    if progress
        .tell
        .as_ref()
        .is_some_and(|t| t.step == SecurityUserErasureTellStep::Names)
    {
        let (is_read, next_names) =
            run_erasure_names_step(deps, ch, request, options, counts, &mut progress, names)
                .await?;
        names = next_names;
        if !is_read {
            return Ok(false);
        }
    }

    if progress
        .tell
        .as_ref()
        .is_some_and(|t| t.step == SecurityUserErasureTellStep::Records)
    {
        names = run_erasure_records_step(deps, request, options, &mut counts, &mut progress, names)
            .await?;
    }

    let is_read = run_erasure_events_step(
        &ErasureStepCtx {
            deps,
            ch,
            cluster,
            request,
            options,
        },
        counts,
        &mut progress,
        &names,
    )
    .await?;

    if !is_read {
        return Ok(false);
    }

    let (stamps, events_count) = progress
        .tell
        .as_ref()
        .map_or((0, 0), |t| (t.stamps, t.named_events));

    unname_events(
        ch,
        cluster,
        request.project_id,
        &request.tokens,
        options.sync_mutations,
    )
    .await
    .map_err(|e| RequestError::Other(format!("unnameEvents: {e}")))?;

    let vault_rows = count_vault_rows_of_tokens(ch, request.project_id, &request.tokens)
        .await
        .map_err(|e| RequestError::Other(format!("countRowsOfTokens: {e}")))?;

    erase_vault_tokens(
        ch,
        cluster,
        request.project_id,
        &request.tokens,
        options.sync_mutations,
    )
    .await
    .map_err(|e| RequestError::Other(format!("eraseTokens: {e}")))?;

    progress.told_at = Some(iso_millis(options.now));
    progress.tell = None;
    progress.check = None;
    progress.named_events = progress.named_events.max(events_count);
    counts.events_unnamed = counts.events_unnamed.max(get_events_unnamed(&progress));
    counts.vault_entries_deleted = counts.vault_entries_deleted.max(vault_rows);

    mark_in_progress(
        &deps.pool,
        request.id,
        counts,
        None,
        Some(&progress),
        enc,
        options.now,
    )
    .await
    .map_err(RequestError::Other)?;

    let is_clean = events_count == 0 && vault_rows == 0 && stamps == 0;
    let told_at = options.now.timestamp_millis();

    continue_findings(
        &FindingsContinuation {
            deps,
            ch,
            cluster,
            request,
            counts,
            is_clean,
            should_confirm_clean: false,
            told_at,
            options,
        },
        &names,
        &mut progress,
    )
    .await
}

async fn read_tell_stretches<T, ReadFn, ReadFut, KeepFn, KeepFut>(
    ch: &ClickHouseClient,
    request: &OpenErasureRequest,
    progress: &mut SecurityUserErasureProgress,
    options: &SecurityUserErasureOptions,
    mut read_stretch: ReadFn,
    mut keep: KeepFn,
) -> Result<bool, RequestError>
where
    ReadFn: FnMut(SecurityEventsStretch, &SecurityUserErasureProgress) -> ReadFut,
    ReadFut: std::future::Future<Output = Result<T, ClickHouseError>>,
    KeepFn: FnMut(T, &mut SecurityUserErasureProgress) -> KeepFut,
    KeepFut: std::future::Future<Output = Result<(), String>>,
{
    let mut by_hour: Option<SecurityEventsByHour> = None;
    loop {
        if !has_room_for(&options.deadline, ERASURE_CHECK_ROOM_MS) {
            return Ok(false);
        }
        let from_ms = progress
            .tell
            .as_ref()
            .and_then(|t| t.read_from.as_deref())
            .map(|s| parse_time_ms(Some(s)))
            .filter(|&ms| ms > 0);

        if by_hour
            .as_ref()
            .is_none_or(|bh| !can_plan_stretch_from(bh, from_ms))
        {
            let fetched = count_events_by_hour(
                ch,
                request.project_id,
                from_ms,
                MAX_EVENT_HOURS_PER_READ,
                &check_read_settings(),
            )
            .await
            .map_err(|e| {
                if is_clickhouse_timeout(&e) {
                    RequestError::ReadTimeout(
                        "Telling ClickHouse to take the person out of Security Events ran out of its time limit before it read a stretch of the project's events.".to_string(),
                    )
                } else {
                    RequestError::Other(format!("countEventsByHour: {e}"))
                }
            })?;
            by_hour = Some(fetched);
        }

        let stretch = match &by_hour {
            Some(bh) => plan_events_stretch(from_ms, bh, options.events_per_read),
            None => SecurityEventsStretch {
                from_ms,
                to_ms: None,
            },
        };

        let value = read_stretch(stretch, progress).await.map_err(|e| {
            if is_clickhouse_timeout(&e) {
                RequestError::ReadTimeout(
                    "Telling ClickHouse to take the person out of Security Events ran out of its time limit before it read a stretch of the project's events.".to_string(),
                )
            } else {
                RequestError::Other(format!("tell stretch read failed: {e}"))
            }
        })?;

        if let Some(to_ms) = stretch.to_ms {
            if let Some(dt) = DateTime::from_timestamp_millis(to_ms) {
                if let Some(tell) = progress.tell.as_mut() {
                    tell.read_from = Some(iso_millis(dt));
                }
            }
            keep(value, progress).await.map_err(RequestError::Other)?;
        } else {
            keep(value, progress).await.map_err(RequestError::Other)?;
            return Ok(true);
        }
    }
}

async fn check_now(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    request: &OpenErasureRequest,
    progress: &mut SecurityUserErasureProgress,
    told_at: i64,
    options: &SecurityUserErasureOptions,
) -> Result<ErasureCheck, RequestError> {
    if !has_room_for(&options.deadline, ERASURE_CHECK_ROOM_MS) {
        return Ok(ErasureCheck::Later);
    }
    if progress.told_at.is_none() {
        if let Some(dt) = DateTime::from_timestamp_millis(told_at) {
            progress.told_at = Some(iso_millis(dt));
        }
    }

    let found = read_check(deps, ch, request, progress, options).await?;
    if found == ErasureCheck::Later {
        return Ok(ErasureCheck::Later);
    }

    progress.check = None;
    progress.checked_at = Some(iso_millis(options.now));
    mark_progress(&deps.pool, request.id, progress, None, options.now)
        .await
        .map_err(RequestError::Other)?;
    Ok(found)
}

async fn read_check(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    request: &OpenErasureRequest,
    progress: &mut SecurityUserErasureProgress,
    options: &SecurityUserErasureOptions,
) -> Result<ErasureCheck, RequestError> {
    if request.tokens.is_empty() {
        return Ok(ErasureCheck::Clean);
    }

    if progress.check.is_none() {
        let vault_rows = count_vault_rows_of_tokens(ch, request.project_id, &request.tokens)
            .await
            .map_err(|e| RequestError::Other(format!("isVaultClean: {e}")))?;
        if vault_rows > 0 {
            return Ok(ErasureCheck::NotClean);
        }
        progress.check = Some(SecurityUserErasureCheckPass {
            started_at: iso_millis(options.now),
            read_from: None,
        });
    }

    let enc = deps.service.encryption_secret();
    let prev = deps.env.previous_encryption_secret();
    let names = get_kept_names(request, enc, prev.as_deref())?;
    let mut by_hour: Option<SecurityEventsByHour> = None;

    loop {
        let from_ms = progress
            .check
            .as_ref()
            .and_then(|c| c.read_from.as_deref())
            .map(|s| parse_time_ms(Some(s)))
            .filter(|&ms| ms > 0);

        if by_hour
            .as_ref()
            .is_none_or(|bh| !can_plan_stretch_from(bh, from_ms))
        {
            let fetched = count_events_by_hour(
                ch,
                request.project_id,
                from_ms,
                MAX_EVENT_HOURS_PER_READ,
                &check_read_settings(),
            )
            .await
            .map_err(|e| {
                if is_clickhouse_timeout(&e) {
                    RequestError::ReadTimeout(
                        "The check that nothing in Security Events still names the person ran out of its time limit before it read a stretch of the project's events.".to_string(),
                    )
                } else {
                    RequestError::Other(format!("check countEventsByHour: {e}"))
                }
            })?;
            by_hour = Some(fetched);
        }

        let stretch = match &by_hour {
            Some(bh) => plan_events_stretch(from_ms, bh, options.events_per_read),
            None => SecurityEventsStretch {
                from_ms,
                to_ms: None,
            },
        };

        let named = count_named_events(
            ch,
            request.project_id,
            &request.tokens,
            Some(stretch),
            &check_read_settings(),
        )
        .await
        .map_err(|e| {
            if is_clickhouse_timeout(&e) {
                RequestError::ReadTimeout(
                    "The check that nothing in Security Events still names the person ran out of its time limit before it read a stretch of the project's events.".to_string(),
                )
            } else {
                RequestError::Other(format!("check countNamedEvents: {e}"))
            }
        })?;
        if named > 0 {
            return Ok(ErasureCheck::NotClean);
        }

        let stamps_left = has_stamps_left(
            ch,
            enc,
            request.project_id,
            &request.tokens,
            &names,
            Some(stretch),
            &check_read_settings(),
        )
        .await
        .map_err(|e| {
            if is_clickhouse_timeout(&e) {
                RequestError::ReadTimeout(
                    "The check that nothing in Security Events still names the person ran out of its time limit before it read a stretch of the project's events.".to_string(),
                )
            } else {
                RequestError::Other(format!("check hasStampsLeft: {e}"))
            }
        })?;
        if stamps_left {
            return Ok(ErasureCheck::NotClean);
        }

        let Some(to_ms) = stretch.to_ms else {
            return Ok(ErasureCheck::Clean);
        };

        if let Some(dt) = DateTime::from_timestamp_millis(to_ms) {
            if let Some(check) = progress.check.as_mut() {
                check.read_from = Some(iso_millis(dt));
            }
        }
        mark_progress(&deps.pool, request.id, progress, None, options.now)
            .await
            .map_err(RequestError::Other)?;

        if !has_room_for(&options.deadline, ERASURE_CHECK_ROOM_MS) {
            return Ok(ErasureCheck::Later);
        }
    }
}

fn can_start_final_pass(
    progress: &SecurityUserErasureProgress,
    is_clean: bool,
    now: DateTime<Utc>,
    detection_turn_settle_ms: i64,
) -> bool {
    if !is_clean {
        return false;
    }
    let Some(clean_since) = progress.clean_since.as_deref() else {
        return false;
    };
    parse_time_ms(Some(clean_since)).saturating_add(detection_turn_settle_ms)
        <= now.timestamp_millis()
}

fn start_pass(
    number: u64,
    progress: &SecurityUserErasureProgress,
    is_clean: bool,
    options: &SecurityUserErasureOptions,
) -> SecurityUserErasureFindingsPass {
    SecurityUserErasureFindingsPass {
        number,
        started_at: iso_millis(options.now),
        after: None,
        changed: 0,
        unnamed: 0,
        is_final: can_start_final_pass(
            progress,
            is_clean,
            options.now,
            options.detection_turn_settle_ms,
        ),
        ended_at: None,
    }
}

async fn continue_findings(
    ctx: &FindingsContinuation<'_>,
    names: &[ErasedName],
    progress: &mut SecurityUserErasureProgress,
) -> Result<bool, RequestError> {
    let FindingsContinuation {
        deps,
        ch,
        cluster,
        request,
        counts,
        is_clean,
        told_at: _,
        options,
        ..
    } = *ctx;
    let clean_since = if is_clean {
        progress
            .clean_since
            .clone()
            .or_else(|| Some(iso_millis(options.now)))
    } else {
        None
    };
    let is_clean_since_new = clean_since != progress.clean_since;
    progress.clean_since = clean_since;

    let enc = deps.service.encryption_secret();
    let mut kept = names.to_vec();

    if names.is_empty() {
        if is_clean {
            return finish_request(ctx, &kept, progress).await;
        }
        if is_clean_since_new {
            let events_unnamed = counts.events_unnamed.max(get_events_unnamed(progress));
            mark_progress(
                &deps.pool,
                request.id,
                progress,
                Some(events_unnamed),
                options.now,
            )
            .await
            .map_err(RequestError::Other)?;
        }
        return Ok(false);
    }

    let current = match progress.findings.clone() {
        Some(pass) if pass.ended_at.is_some() => {
            if pass.is_final && pass.changed == 0 && is_clean {
                return finish_request(ctx, &kept, progress).await;
            }
            if !can_start_final_pass(
                progress,
                is_clean,
                options.now,
                options.detection_turn_settle_ms,
            ) {
                if is_clean_since_new {
                    let events_unnamed = counts.events_unnamed.max(get_events_unnamed(progress));
                    mark_progress(
                        &deps.pool,
                        request.id,
                        progress,
                        Some(events_unnamed),
                        options.now,
                    )
                    .await
                    .map_err(RequestError::Other)?;
                }
                return Ok(false);
            }
            start_pass(pass.number.saturating_add(1), progress, is_clean, options)
        }
        Some(pass) => pass,
        None => start_pass(1, progress, is_clean, options),
    };

    let started_changed = current.changed;
    let started_unnamed = current.unnamed;
    let start_after = current.after.clone();
    progress.findings = Some(current);

    let step = scan_findings(
        ch,
        cluster,
        enc,
        request.project_id,
        names,
        &request.tokens,
        start_after,
        &options.deadline,
        options.sync_mutations,
        |correlation_values| {
            let mut merged = kept.clone();
            merged.extend(correlation_values);
            let more = distinct_names(merged);
            let grew = more.len() > kept.len();
            if grew {
                kept = more.clone();
            }
            let pool = &deps.pool;
            let req_id = request.id;
            let now = options.now;
            async move {
                if grew {
                    mark_names(pool, req_id, &more, enc, now).await?;
                }
                Ok(())
            }
        },
        |scanned| {
            if let Some(pass) = progress.findings.as_mut() {
                pass.after = scanned.after.clone();
                pass.changed = started_changed.saturating_add(scanned.changed);
                pass.unnamed = started_unnamed.saturating_add(scanned.unnamed);
            }
            let events_unnamed = counts.events_unnamed.max(get_events_unnamed(progress));
            let prog_snapshot = progress.clone();
            let pool = &deps.pool;
            let service = &deps.service;
            let project_id = request.project_id;
            let req_id = request.id;
            let now = options.now;
            let deadline = options.deadline.clone();
            async move {
                if !scanned.correlation_values.is_empty() {
                    let _ = rewrite_fingerprints(
                        pool,
                        service,
                        enc,
                        project_id,
                        &scanned.correlation_values,
                        now,
                        &deadline,
                    )
                    .await?;
                }
                mark_progress(pool, req_id, &prog_snapshot, Some(events_unnamed), now).await
            }
        },
    )
    .await
    .map_err(RequestError::Other)?;

    if !step.is_at_end {
        return Ok(false);
    }

    let (is_final_clean, pass_unnamed) = if let Some(pass) = progress.findings.as_mut() {
        pass.ended_at = Some(iso_millis(options.now));
        (pass.is_final && pass.changed == 0 && is_clean, pass.unnamed)
    } else {
        (false, 0)
    };
    progress.unnamed_findings = progress.unnamed_findings.max(pass_unnamed);

    if is_final_clean {
        return finish_request(ctx, &kept, progress).await;
    }

    let events_unnamed = counts.events_unnamed.max(get_events_unnamed(progress));
    mark_progress(
        &deps.pool,
        request.id,
        progress,
        Some(events_unnamed),
        options.now,
    )
    .await
    .map_err(RequestError::Other)?;
    Ok(false)
}

async fn finish_request(
    ctx: &FindingsContinuation<'_>,
    names: &[ErasedName],
    progress: &mut SecurityUserErasureProgress,
) -> Result<bool, RequestError> {
    let FindingsContinuation {
        deps,
        ch,
        request,
        counts,
        should_confirm_clean,
        told_at,
        options,
        ..
    } = *ctx;
    if should_confirm_clean {
        let found = check_now(deps, ch, request, progress, told_at, options).await?;
        if found != ErasureCheck::Clean {
            if found == ErasureCheck::NotClean {
                progress.clean_since = None;
            }
            let events_unnamed = counts.events_unnamed.max(get_events_unnamed(progress));
            mark_progress(
                &deps.pool,
                request.id,
                progress,
                Some(events_unnamed),
                options.now,
            )
            .await
            .map_err(RequestError::Other)?;
            return Ok(false);
        }
    }

    let events_unnamed = counts.events_unnamed.max(get_events_unnamed(progress));
    mark_progress(
        &deps.pool,
        request.id,
        progress,
        Some(events_unnamed),
        options.now,
    )
    .await
    .map_err(RequestError::Other)?;

    let enc = deps.service.encryption_secret();
    let rec_counts = unname_records(
        &deps.pool,
        &deps.service,
        enc,
        request.project_id,
        names,
        options.now,
        &options.deadline,
    )
    .await
    .map_err(RequestError::Other)?;

    let final_counts = ErasureCounts {
        vault_entries_deleted: counts.vault_entries_deleted,
        events_unnamed,
        cases_unnamed: counts.cases_unnamed.saturating_add(rec_counts.cases),
        proposals_withdrawn: counts
            .proposals_withdrawn
            .saturating_add(rec_counts.proposals),
    };
    mark_completed(&deps.pool, request.id, final_counts, options.now)
        .await
        .map_err(RequestError::Other)?;

    tracing::info!(
        request_id = %request.id,
        "SecurityUserErasure: erasure request is complete"
    );
    Ok(true)
}

async fn mark_in_progress(
    pool: &sqlx::PgPool,
    request_id: Uuid,
    counts: ErasureCounts,
    names: Option<&[ErasedName]>,
    progress: Option<&SecurityUserErasureProgress>,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let encoded_names = names.map(|n| encode_request_names(n, encryption_secret));
    let stored_progress = progress.map(to_stored_erasure_progress);
    sqlx::query(
        r#"UPDATE "SecurityUserErasureRequest"
           SET "status" = 'InProgress',
               "failureReason" = NULL,
               "vaultEntriesDeleted" = $2,
               "eventsUnnamed" = $3,
               "casesUnnamed" = $4,
               "proposalsWithdrawn" = $5,
               "namesToErase" = CASE WHEN $6 THEN $7 ELSE "namesToErase" END,
               "progress" = CASE WHEN $8 THEN $9 ELSE "progress" END,
               "updatedAt" = $10,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(request_id)
    .bind(i32::try_from(counts.vault_entries_deleted).unwrap_or(i32::MAX))
    .bind(i32::try_from(counts.events_unnamed).unwrap_or(i32::MAX))
    .bind(i32::try_from(counts.cases_unnamed).unwrap_or(i32::MAX))
    .bind(i32::try_from(counts.proposals_withdrawn).unwrap_or(i32::MAX))
    .bind(encoded_names.is_some())
    .bind(encoded_names.flatten())
    .bind(stored_progress.is_some())
    .bind(stored_progress)
    .bind(now)
    .execute(pool)
    .await
    .map_err(|e| format!("markInProgress {request_id}: {e}"))?;
    Ok(())
}

async fn mark_names(
    pool: &sqlx::PgPool,
    request_id: Uuid,
    names: &[ErasedName],
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let encoded = encode_request_names(names, encryption_secret);
    sqlx::query(
        r#"UPDATE "SecurityUserErasureRequest"
           SET "namesToErase" = $2,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(request_id)
    .bind(encoded)
    .bind(now)
    .execute(pool)
    .await
    .map_err(|e| format!("markNames {request_id}: {e}"))?;
    Ok(())
}

async fn mark_progress(
    pool: &sqlx::PgPool,
    request_id: Uuid,
    progress: &SecurityUserErasureProgress,
    events_unnamed: Option<u64>,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let stored = to_stored_erasure_progress(progress);
    sqlx::query(
        r#"UPDATE "SecurityUserErasureRequest"
           SET "progress" = $2,
               "eventsUnnamed" = CASE WHEN $3 THEN $4 ELSE "eventsUnnamed" END,
               "updatedAt" = $5,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(request_id)
    .bind(stored)
    .bind(events_unnamed.is_some())
    .bind(events_unnamed.map(|v| i32::try_from(v).unwrap_or(i32::MAX)))
    .bind(now)
    .execute(pool)
    .await
    .map_err(|e| format!("markProgress {request_id}: {e}"))?;
    Ok(())
}

async fn mark_completed(
    pool: &sqlx::PgPool,
    request_id: Uuid,
    counts: ErasureCounts,
    now: DateTime<Utc>,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "SecurityUserErasureRequest"
           SET "status" = 'Completed',
               "completedAt" = $6,
               "userToErase" = NULL,
               "namesToErase" = NULL,
               "failureReason" = NULL,
               "vaultEntriesDeleted" = $2,
               "eventsUnnamed" = $3,
               "casesUnnamed" = $4,
               "proposalsWithdrawn" = $5,
               "updatedAt" = $6,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(request_id)
    .bind(i32::try_from(counts.vault_entries_deleted).unwrap_or(i32::MAX))
    .bind(i32::try_from(counts.events_unnamed).unwrap_or(i32::MAX))
    .bind(i32::try_from(counts.cases_unnamed).unwrap_or(i32::MAX))
    .bind(i32::try_from(counts.proposals_withdrawn).unwrap_or(i32::MAX))
    .bind(now)
    .execute(pool)
    .await
    .map_err(|e| format!("markCompleted {request_id}: {e}"))?;
    Ok(())
}

async fn record_failure(
    deps: &ExecutorDeps,
    request: &OpenErasureRequest,
    reason: &str,
    now: DateTime<Utc>,
) {
    let attempts = request.attempts.saturating_add(1);
    let truncated = truncate_failure_reason(reason);
    tracing::error!(
        request_id = %request.id,
        attempts,
        max_attempts = MAX_ERASURE_ATTEMPTS,
        reason = %truncated,
        "SecurityUserErasure: erasure request failed"
    );
    one_failed("erasure requests", &truncated);

    if attempts < MAX_ERASURE_ATTEMPTS {
        if let Err(error) = sqlx::query(
            r#"UPDATE "SecurityUserErasureRequest"
               SET "status" = 'InProgress',
                   "attempts" = $2,
                   "failureReason" = $3,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(request.id)
        .bind(attempts)
        .bind(&truncated)
        .bind(now)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(
                request_id = %request.id,
                attempts,
                %error,
                "SecurityUserErasure: could not persist retry attempt counter"
            );
        }
        return;
    }

    if let Err(err) = record_final_failure(&deps.pool, request, attempts, reason, now).await {
        tracing::error!(
            request_id = %request.id,
            error = %err,
            "SecurityUserErasure: could not record Failed status"
        );
    }
}

/// The request failed for good: written on it with what its project's owners are owed, who are to
/// see to it.
async fn record_final_failure(
    pool: &sqlx::PgPool,
    request: &OpenErasureRequest,
    attempts: i32,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        r#"UPDATE "SecurityUserErasureRequest"
           SET "status" = 'Failed',
               "completedAt" = $4,
               "attempts" = $2,
               "userToErase" = NULL,
               "namesToErase" = NULL,
               "failureReason" = $3,
               "updatedAt" = $4,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(request.id)
    .bind(attempts)
    .bind(truncate_failure_reason(reason))
    .bind(now)
    .execute(&mut *transaction)
    .await?;
    let html = format!(
        "An erasure request in Security Events (id {}) failed {} times and has been marked as failed. Last error: {}. \
         The user vault still refuses the person's tokens, so it never names them again, but some of what named them may remain. \
         Review it under Security Events > Settings > Erasure Requests, and file the request again to retry: erasure requests carry a compliance deadline.",
        request.id, MAX_ERASURE_ATTEMPTS, reason
    );
    let email = ProjectOwnersEmail {
        project_id: request.project_id,
        subject: "A Security Events erasure request could not be completed".to_string(),
        html,
    };
    let name = format!("security-user-erasure:{}", request.id);
    email.owed(name).write_on(&mut transaction).await?;
    transaction.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration as StdDuration;

    #[test]
    fn helpers_handle_deadlines_encryption_fallbacks_truncation_and_timeouts() {
        assert!(!has_room_for(
            &JobDeadline::with_timeout(StdDuration::ZERO),
            1_000
        ));
        assert!(has_room_for(&JobDeadline::none(), 1_000));
        assert!(has_room_for(
            &JobDeadline::with_timeout(StdDuration::from_secs(60)),
            1_000
        ));

        assert_eq!(decode_encrypted(None, "sec", None), Ok(String::new()));
        assert_eq!(decode_encrypted(Some("  "), "sec", None), Ok(String::new()));
        assert_eq!(
            decode_encrypted(Some("plain-text"), "sec", None),
            Ok("plain-text".to_string())
        );
        let encrypted_user =
            ou_crypto::encrypt_with_salt("alice@example.com", "old-sec", b"erase-s1");
        assert_eq!(
            decode_encrypted(Some(&encrypted_user), "new-sec", Some("old-sec")),
            Ok("alice@example.com".to_string())
        );
        assert!(decode_encrypted(Some(&encrypted_user), "wrong-sec", None).is_err());
        assert!(encode_request_names(&[], "sec").is_none());

        let long_reason = "x".repeat(MAX_FAILURE_REASON_LEN + 25);
        assert_eq!(
            truncate_failure_reason(&long_reason).chars().count(),
            MAX_FAILURE_REASON_LEN
        );
        assert_eq!(truncate_failure_reason("short"), "short");

        let req_malformed = OpenErasureRequest {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            user_to_erase: None,
            names_to_erase: Some(
                serde_json::json!([
                    "not-an-obj",
                    {"named": "a"},
                    {"hashed": "b"},
                    {"named": "same", "hashed": "same"},
                    {"named": "alice", "hashed": "[HASHED:0123456789abcdef]"}
                ])
                .to_string(),
            ),
            progress: None,
            tokens: Vec::new(),
            status: "InProgress".to_string(),
            requested_at: None,
            attempts: 1,
            counts: ErasureCounts::default(),
            failure_reason: None,
            updated_at: None,
        };
        let parsed_names = read_request_names(&req_malformed, "sec", None).unwrap_or_default();
        assert_eq!(parsed_names.len(), 1);
        assert_eq!(parsed_names[0].named, "alice");
        assert!(typed_names(&req_malformed, "sec", None).is_ok_and(|names| names.is_empty()));

        // Unreadable ciphertext must fail instead of falling back to searching telemetry for
        // the ciphertext string itself (#21823).
        let mut req_unreadable = req_malformed.clone();
        req_unreadable.user_to_erase = Some(encrypted_user);
        assert!(get_kept_names(&req_unreadable, "wrong-sec", None).is_err());

        let timeout_err = RequestError::ReadTimeout("t".to_string());
        assert!(timeout_err.is_read_timeout());
        assert_eq!(timeout_err.message(), "t");
        let other_err = RequestError::Other("o".to_string());
        assert!(!other_err.is_read_timeout());
        assert!(is_clickhouse_timeout(&ClickHouseError::Http(
            "TIMEOUT_EXCEEDED: max_execution_time".to_string(),
        )));
    }
}
