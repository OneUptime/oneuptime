//! Ingest-side Security Events address & user vault writers (`#16140`, Node parity with
//! `SecurityAddressVaultWriter.ts`, `SecurityUserVaultWriter.ts`, `HashedUserPairs.ts`,
//! `SecurityEventsReadTelemetry.ts`, and `SecurityUserErasedTokens.ts`).
//!
//! When a `Hash` scrub rule hides an IP address or user identifier in logs or traces that
//! Security Events reads, ingest captures the `(token, canonical_address)` or `(token, user)`
//! pairs and writes deduplicated rows to `SecurityAddressVaultV1` and `SecurityUserVaultV1`
//! after the scrubbed signal rows are committed.
//!
//! Fail toward privacy:
//! - Vaults are populated ONLY when an enabled rule hashes that kind AND Security Events reads
//!   the project's logs (or traces).
//! - Any user token belonging to a project's `SecurityUserErasureRequest` is never written again;
//!   if erased tokens cannot be read from PostgreSQL, every user vault write is refused.
//! - Vault write failures are logged and never fail or delay the parent telemetry ingest batch.

use crate::otlp_codec::{
    format_ch_datetime, LogItemV3, SecurityAddressVaultV1, SecurityUserVaultV1,
    TABLE_SECURITY_ADDRESS_VAULT_V1, TABLE_SECURITY_USER_VAULT_V1,
};
use crate::pipelines::{
    scrub_hash_token, scrub_match_as_it_reads, trim_js, CompiledScrubRule, ScrubActionType,
    ScrubPatternType,
};
use crate::wal_writer::WalBatchWriter;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_data_classifier::js::JsString;
use ou_data_classifier::percent_decoded_text::PercentDecodedText;
use ou_data_classifier::plus_as_space_text::PlusAsSpaceText;
use ou_db_ch::ClickHouseClient;
use ou_runtime::app_metrics::telemetry_ingest;
use ou_security::log_parsers::scrubbed::{
    find_all_hash_tokens, get_scrub_placeholder_kind, is_current_scrub_hash_token,
};
use ou_security::log_parsers::{
    matches_security_log_prefilter, parse_security_log_line, SecurityLogLine,
};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Maximum address vault entries kept per ingest batch (`MAX_VAULT_ENTRIES_PER_BATCH`).
pub const MAX_VAULT_ENTRIES_PER_BATCH: usize = 10_000;
/// Maximum user vault entries kept per ingest batch (`MAX_USER_VAULT_ENTRIES_PER_BATCH`).
pub const MAX_USER_VAULT_ENTRIES_PER_BATCH: usize = 10_000;
/// Maximum scrubbed log lines re-parsed for hashed users per batch (`MAX_USER_VAULT_LOG_LINES_PER_BATCH`).
pub const MAX_USER_VAULT_LOG_LINES_PER_BATCH: usize = 2_000;
/// Maximum user string length stored in `SecurityUserVaultV1` (`MAX_USER_VAULT_USER_LENGTH`).
pub const MAX_USER_VAULT_USER_LENGTH: usize = 512;
/// How long an already-written `(projectId, token)` is suppressed from re-writing (`15m`).
pub const VAULT_REWRITE_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Maximum remembered vault writes per cache (`MAX_REMEMBERED_VAULT_WRITES`).
pub const MAX_REMEMBERED_VAULT_WRITES: usize = 200_000;
/// Maximum concurrent asynchronous vault flushes (`MAX_VAULT_WRITES_IN_FLIGHT`).
pub const MAX_VAULT_WRITES_IN_FLIGHT: usize = 64;

/// Cache TTL for `SecurityEventsReadTelemetry` positive/negative answers (`60s`).
pub const SECURITY_EVENTS_READS_CACHE_TTL: Duration = Duration::from_secs(60);
/// Cache TTL for failed `SecurityEventsReadTelemetry` queries (`10s`, fail-closed `false`).
pub const SECURITY_EVENTS_READS_FAILURE_TTL: Duration = Duration::from_secs(10);
/// Cache TTL for `SecurityUserErasedTokens` reads (`60s`).
pub const ERASED_TOKENS_CACHE_TTL: Duration = Duration::from_secs(60);
/// Cache TTL for failed `SecurityUserErasedTokens` reads (`10s`, fail-closed `None`).
pub const ERASED_TOKENS_FAILURE_TTL: Duration = Duration::from_secs(10);
const MAX_CACHED_PROJECTS: usize = 10_000;

/// Span attribute keys where Security Events reads a span's user identity (`enduser.id`,
/// `user.id`, and LLM user-id attributes mirrored into `SpanItemV3.llm_user_id`).
pub const SPAN_USER_VAULT_ATTRIBUTE_KEYS: &[&str] = &[
    "enduser.id",
    "user.id",
    "litellm.metadata.user_api_key_user_id",
    "metadata.user_api_key_user_id",
    "traceloop.association.properties.user_id",
    "langfuse.user.id",
    "resource.user.id",
    "resource.enduser.id",
];

/// Signal being checked for Security Events telemetry scanning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityVaultSignal {
    /// Logs (OTLP logs, Syslog, Probe Syslog, Fluent).
    Log,
    /// Traces (OTLP spans).
    Trace,
}

impl SecurityVaultSignal {
    /// Counts the addresses and the users of these records that came to `outcome` on their way to
    /// the vaults: `written`, `failed`, `skipped` or `refused`.
    fn count(self, outcome: &str, addresses: usize, users: usize) {
        let signal = match self {
            Self::Log => "log",
            Self::Trace => "trace",
        };
        for (metric, key, count) in [
            (
                &telemetry_ingest::ADDRESS_VAULT_WRITE_COUNT,
                "oneuptime.security.address_vault.outcome",
                addresses,
            ),
            (
                &telemetry_ingest::USER_VAULT_WRITE_COUNT,
                "oneuptime.security.user_vault.outcome",
                users,
            ),
        ] {
            if count > 0 {
                let attributes = [("oneuptime.telemetry.signal", signal), (key, outcome)];
                metric.add(count as f64, &attributes);
            }
        }
    }
}

/// Whether any compiled rule hashes IP addresses (`hashesIpAddresses`).
pub fn hashes_ip_addresses(rules: &[CompiledScrubRule]) -> bool {
    rules.iter().any(|compiled| {
        compiled.rule.pattern_type == ScrubPatternType::IpAddress
            && compiled.rule.scrub_action == ScrubActionType::Hash
    })
}

/// Whether any compiled rule hashes values that can hide a user (`hashesUsers`):
/// any `Hash` rule other than `IpAddress`.
pub fn hashes_users(rules: &[CompiledScrubRule]) -> bool {
    rules.iter().any(|compiled| {
        compiled.rule.scrub_action == ScrubActionType::Hash
            && compiled.rule.pattern_type != ScrubPatternType::IpAddress
    })
}

/// Whether `user` is a valid `SecurityUserVaultV1.userValue` (`isUserVaultUser`):
/// non-empty after JS trim, at most 512 bytes/chars, and never a scrub placeholder
/// (`[REDACTED]`, a mask, or another `[HASHED:...]` token).
pub fn is_user_vault_user(user: &str) -> bool {
    let trimmed = trim_js(user);
    !trimmed.is_empty()
        && user.len() <= MAX_USER_VAULT_USER_LENGTH
        && get_scrub_placeholder_kind(user).is_none()
}

/// Whether the addresses and the users that `rules` hash are kept for Security Events: where some
/// rule hashes them, and Security Events reads the project's `signal`. `config_reads_signal` says
/// so where there is no database to ask.
pub(crate) async fn vault_capture_flags(
    pool: Option<&PgPool>,
    project_id: &str,
    signal: SecurityVaultSignal,
    rules: &[CompiledScrubRule],
    config_reads_signal: bool,
) -> (bool, bool) {
    let want_addresses = hashes_ip_addresses(rules);
    let want_users = hashes_users(rules);
    if !want_addresses && !want_users {
        return (false, false);
    }
    let reads = match pool {
        Some(pool) => reads_project_telemetry(pool, project_id, signal).await,
        None => config_reads_signal,
    };
    (reads && want_addresses, reads && want_users)
}

/// Where the rows of the vaults are written.
#[async_trait]
pub(crate) trait VaultStore: Send + Sync + fmt::Debug {
    /// Writes the lines of each table, which are all of `project_id`.
    async fn write(
        &self,
        project_id: &str,
        tables: Vec<(String, Vec<u8>, usize)>,
    ) -> Result<(), String>;
}

#[async_trait]
impl VaultStore for WalBatchWriter {
    async fn write(
        &self,
        project_id: &str,
        tables: Vec<(String, Vec<u8>, usize)>,
    ) -> Result<(), String> {
        self.commit_request_batches_for_project(project_id, tables)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// A server that takes no telemetry has no write-ahead log.
#[async_trait]
impl VaultStore for ClickHouseClient {
    async fn write(
        &self,
        _project_id: &str,
        tables: Vec<(String, Vec<u8>, usize)>,
    ) -> Result<(), String> {
        for (table, lines, _) in tables {
            self.insert_json_each_row_bytes(&table, &lines)
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

/// A row of a vault: a token, and what it stands for.
trait VaultRow: Clone {
    fn token(&self) -> &str;
}

impl VaultRow for SecurityAddressVaultV1 {
    fn token(&self) -> &str {
        &self.token
    }
}

impl VaultRow for SecurityUserVaultV1 {
    fn token(&self) -> &str {
        &self.token
    }
}

struct TimedBoolCache {
    entries: HashMap<(String, SecurityVaultSignal), (bool, Instant)>,
}

struct TimedErasedCache {
    entries: HashMap<String, (Option<HashSet<String>>, Instant)>,
}

struct RecentlyWrittenCache {
    entries: HashMap<(String, String), Instant>,
}

impl RecentlyWrittenCache {
    fn contains(&mut self, project_id: &str, token: &str, now: Instant) -> bool {
        let key = (project_id.to_string(), token.to_string());
        match self.entries.get(&key) {
            Some(&expires) if expires > now => true,
            Some(_) => {
                self.entries.remove(&key);
                false
            }
            None => false,
        }
    }

    fn remember(&mut self, project_id: &str, token: &str, now: Instant) {
        if self.entries.len() >= MAX_REMEMBERED_VAULT_WRITES {
            self.entries.retain(|_, &mut expires| expires > now);
            if self.entries.len() >= MAX_REMEMBERED_VAULT_WRITES {
                self.entries.clear();
            }
        }
        self.entries.insert(
            (project_id.to_string(), token.to_string()),
            now + VAULT_REWRITE_INTERVAL,
        );
    }
}

static READS_CACHE: LazyLock<Mutex<TimedBoolCache>> = LazyLock::new(|| {
    Mutex::new(TimedBoolCache {
        entries: HashMap::new(),
    })
});

static ERASED_CACHE: LazyLock<Mutex<TimedErasedCache>> = LazyLock::new(|| {
    Mutex::new(TimedErasedCache {
        entries: HashMap::new(),
    })
});

static RECENT_ADDRESS_WRITES: LazyLock<Mutex<RecentlyWrittenCache>> = LazyLock::new(|| {
    Mutex::new(RecentlyWrittenCache {
        entries: HashMap::new(),
    })
});

static RECENT_USER_WRITES: LazyLock<Mutex<RecentlyWrittenCache>> = LazyLock::new(|| {
    Mutex::new(RecentlyWrittenCache {
        entries: HashMap::new(),
    })
});

static IN_FLIGHT_VAULT_WRITES: AtomicUsize = AtomicUsize::new(0);

/// The rows whose token was not `written` lately, each token once.
fn not_written_lately<Row: VaultRow>(
    written: &Mutex<RecentlyWrittenCache>,
    project_id: &str,
    rows: &[Row],
) -> Vec<Row> {
    let (mut written, now) = (written.lock(), Instant::now());
    let mut seen: HashSet<&str> = HashSet::new();
    rows.iter()
        .filter(|row| seen.insert(row.token()) && !written.contains(project_id, row.token(), now))
        .cloned()
        .collect()
}

/// Keeps in mind that `rows` were `written`.
fn remember_written<Row: VaultRow>(
    written: &Mutex<RecentlyWrittenCache>,
    project_id: &str,
    rows: &[Row],
) {
    let (mut written, now) = (written.lock(), Instant::now());
    for row in rows {
        written.remember(project_id, row.token(), now);
    }
}

/// Clears all in-process security vault caches (reads, erased tokens, recently written dedup).
#[cfg(any(test, feature = "testkit"))]
pub fn clear_vault_caches() {
    READS_CACHE.lock().entries.clear();
    ERASED_CACHE.lock().entries.clear();
    RECENT_ADDRESS_WRITES.lock().entries.clear();
    RECENT_USER_WRITES.lock().entries.clear();
}

/// Forgets the erased tokens this process remembers of `project_id`, called when a request to
/// erase a person is filed.
pub fn forget_erased_tokens(project_id: &str) {
    ERASED_CACHE.lock().entries.remove(project_id);
}

async fn query_reads_logs(pool: &PgPool, project_uuid: Uuid) -> Result<bool, sqlx::Error> {
    let found: Option<String> = sqlx::query_scalar(
        r#"SELECT _id::text FROM "SecurityLogSource"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

async fn query_reads_traces(pool: &PgPool, project_uuid: Uuid) -> Result<bool, sqlx::Error> {
    let found: Option<String> = sqlx::query_scalar(
        r#"SELECT _id::text FROM "SecurityTelemetrySource"
           WHERE "projectId" = $1
             AND "kind" = 'traces'
             AND "isEnabled" = true
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await?;
    if found.is_some() {
        return Ok(true);
    }
    query_reads_logs(pool, project_uuid).await
}

/// Returns whether Security Events reads `project_id`'s logs or traces, cached for 60s
/// (10s fail-closed `false` on error, matching `SecurityEventsReadTelemetry.readsProjectTelemetry`).
pub async fn reads_project_telemetry(
    pool: &PgPool,
    project_id: &str,
    signal: SecurityVaultSignal,
) -> bool {
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return false;
    };
    let now = Instant::now();
    let cache_key = (project_id.to_string(), signal);
    {
        let mut cache = READS_CACHE.lock();
        if let Some(&(reads, expires)) = cache.entries.get(&cache_key) {
            if expires > now {
                return reads;
            }
            cache.entries.remove(&cache_key);
        }
    }

    let result = match signal {
        SecurityVaultSignal::Log => query_reads_logs(pool, project_uuid).await,
        SecurityVaultSignal::Trace => query_reads_traces(pool, project_uuid).await,
    };

    let (reads, ttl) = match result {
        Ok(value) => (value, SECURITY_EVENTS_READS_CACHE_TTL),
        Err(error) => {
            tracing::warn!(
                project_id,
                ?signal,
                %error,
                "SecurityEventsReadTelemetry: could not determine whether Security Events reads project telemetry; skipping vault writes for now"
            );
            (false, SECURITY_EVENTS_READS_FAILURE_TTL)
        }
    };

    let mut cache = READS_CACHE.lock();
    if cache.entries.len() >= MAX_CACHED_PROJECTS && !cache.entries.contains_key(&cache_key) {
        cache.entries.retain(|_, &mut (_, expires)| expires > now);
        if cache.entries.len() >= MAX_CACHED_PROJECTS {
            cache.entries.clear();
        }
    }
    cache.entries.insert(cache_key, (reads, now + ttl));
    reads
}

/// Returns the erased user hash tokens of `project_id` (`Some(set)`), or `None` if PostgreSQL
/// cannot be read (fail-closed: callers then keep nobody in the user vault and name nobody).
pub async fn get_erased_tokens(pool: &PgPool, project_id: &str) -> Option<HashSet<String>> {
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return None;
    };
    let now = Instant::now();
    {
        let mut cache = ERASED_CACHE.lock();
        if let Some((tokens, expires)) = cache.entries.get(project_id) {
            if *expires > now {
                return tokens.clone();
            }
            cache.entries.remove(project_id);
        }
    }

    let loaded = sqlx::query(
        r#"SELECT "tokens"
           FROM "SecurityUserErasureRequest"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await;

    let (value, ttl) = match loaded {
        Ok(rows) => {
            let mut set = HashSet::new();
            for row in rows {
                let raw: Option<Value> = row.try_get("tokens").ok().flatten();
                if let Some(arr) = raw.and_then(|v| v.as_array().cloned()) {
                    for item in arr {
                        if let Some(tok) = item.as_str() {
                            if is_current_scrub_hash_token(tok) {
                                set.insert(tok.to_string());
                            }
                        }
                    }
                }
            }
            (Some(set), ERASED_TOKENS_CACHE_TTL)
        }
        Err(error) => {
            tracing::warn!(
                project_id,
                %error,
                "SecurityUserErasedTokens: could not read the erased users of a project; the user vault names and keeps nobody of it for now"
            );
            (None, ERASED_TOKENS_FAILURE_TTL)
        }
    };

    let mut cache = ERASED_CACHE.lock();
    if cache.entries.len() >= MAX_CACHED_PROJECTS && !cache.entries.contains_key(project_id) {
        cache.entries.retain(|_, (_, expires)| *expires > now);
        if cache.entries.len() >= MAX_CACHED_PROJECTS {
            cache.entries.clear();
        }
    }
    cache
        .entries
        .insert(project_id.to_string(), (value.clone(), now + ttl));
    value
}

/// Derives `(token, user)` from `before` and `after` when `after` holds exactly one current
/// `[HASHED:<16-hex>]` token and hashing the displaced slice (in its raw or normalized forms)
/// with `(secret, project_id)` reproduces `token` (`HashedUserPairs.readHashedUserPair`).
pub fn read_hashed_user_pair(
    secret: &str,
    project_id: &str,
    before: &str,
    after: &str,
) -> Option<(String, String)> {
    if before.is_empty() {
        return None;
    }
    let tokens = find_all_hash_tokens(after);
    if tokens.len() != 1 {
        return None;
    }
    let token = &tokens[0];
    let at = after.find(token.as_str())?;
    let prefix = &after[..at];
    let suffix = &after[at + token.len()..];

    if before.len() <= prefix.len().saturating_add(suffix.len())
        || !before.starts_with(prefix)
        || !before.ends_with(suffix)
    {
        return None;
    }

    let hidden = &before[prefix.len()..before.len() - suffix.len()];
    let hidden_js = JsString::from(hidden);
    let percent_decoded = PercentDecodedText::readable_of(hidden_js.as_js()).to_string();
    let spaced = PlusAsSpaceText::readable_of(hidden_js.as_js()).to_string();

    let candidates = [
        hidden.to_string(),
        percent_decoded,
        scrub_match_as_it_reads(hidden, ScrubPatternType::Email),
        spaced.clone(),
        scrub_match_as_it_reads(hidden, ScrubPatternType::PhoneNumber),
        scrub_match_as_it_reads(hidden, ScrubPatternType::Custom),
        scrub_match_as_it_reads(&spaced, ScrubPatternType::Custom),
    ];

    let mut seen: HashSet<&str> = HashSet::new();
    for candidate in &candidates {
        if !seen.insert(candidate.as_str()) {
            continue;
        }
        if scrub_hash_token(secret, project_id, candidate) == *token {
            let trimmed = trim_js(candidate).to_string();
            if is_user_vault_user(&trimmed) {
                return Some((token.clone(), trimmed));
            }
            return None;
        }
    }

    None
}

/// Collects every distinct current `[HASHED:<16-hex>]` token present in a log row's body
/// or string attributes (`HashedUserPairs.readLogRowHashTokens`).
pub fn read_log_row_hash_tokens(log: &LogItemV3) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    if let Some(body) = log.body.as_deref() {
        for tok in find_all_hash_tokens(body) {
            if seen.insert(tok.clone()) {
                out.push(tok);
            }
        }
    }
    for value in log.attributes.values() {
        for tok in find_all_hash_tokens(value) {
            if seen.insert(tok.clone()) {
                out.push(tok);
            }
        }
    }
    out
}

fn to_json_attr_map(attrs: &BTreeMap<String, String>) -> Map<String, Value> {
    attrs
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect()
}

/// Extracts `(token, user)` pairs from a scrubbed log line where Security Events' log parsers
/// read a principal or target user (`HashedUserPairs.readHashedUsersOfLogLine`).
pub fn read_hashed_users_of_log_line(
    secret: &str,
    project_id: &str,
    body_before: &str,
    attrs_before: &BTreeMap<String, String>,
    log_after: &LogItemV3,
    now: DateTime<Utc>,
) -> Vec<(String, String)> {
    let body_after = log_after.body.as_deref().unwrap_or_default();
    if !matches_security_log_prefilter(body_after) {
        return Vec::new();
    }

    let after_attrs = to_json_attr_map(&log_after.attributes);
    let after_line = SecurityLogLine {
        body: body_after.to_string(),
        attributes: after_attrs.clone(),
        time: now,
        ..SecurityLogLine::default()
    };
    let after_events = parse_security_log_line(&after_line);
    let names_token = after_events.iter().any(|ev| {
        !find_all_hash_tokens(&ev.principal_user).is_empty()
            || !find_all_hash_tokens(&ev.target_user).is_empty()
    });
    if !names_token {
        return Vec::new();
    }

    let mut before_attrs = after_attrs;
    for (k, v) in attrs_before {
        before_attrs.insert(k.clone(), Value::String(v.clone()));
    }
    let before_line = SecurityLogLine {
        body: body_before.to_string(),
        attributes: before_attrs,
        time: now,
        ..SecurityLogLine::default()
    };
    let before_events = parse_security_log_line(&before_line);
    if before_events.len() != after_events.len() {
        return Vec::new();
    }

    let mut pairs = Vec::new();
    for (was, after) in before_events.iter().zip(after_events.iter()) {
        for (user_before, user_after) in [
            (was.principal_user.as_str(), after.principal_user.as_str()),
            (was.target_user.as_str(), after.target_user.as_str()),
        ] {
            if let Some(pair) = read_hashed_user_pair(secret, project_id, user_before, user_after) {
                pairs.push(pair);
            }
        }
    }
    pairs
}

/// Validates and records a `(token, canonical_ip)` pair into a batch's deduplicated address vault.
pub(crate) fn record_hashed_address_into(
    entries: &mut Vec<SecurityAddressVaultV1>,
    seen_tokens: &mut HashSet<String>,
    project_id: &str,
    token: &str,
    canonical_address: &str,
    now: DateTime<Utc>,
) {
    if entries.len() >= MAX_VAULT_ENTRIES_PER_BATCH || seen_tokens.contains(token) {
        return;
    }
    if !is_current_scrub_hash_token(token) || canonical_address.parse::<IpAddr>().is_err() {
        return;
    }
    seen_tokens.insert(token.to_string());
    let seen_at = format_ch_datetime(now);
    entries.push(SecurityAddressVaultV1 {
        project_id: project_id.to_string(),
        token: token.to_string(),
        address: canonical_address.to_string(),
        first_seen_at: seen_at.clone(),
        last_seen_at: seen_at,
    });
}

/// Validates and records a `(token, user)` pair into a batch's deduplicated user vault.
pub(crate) fn record_hashed_user_into(
    entries: &mut Vec<SecurityUserVaultV1>,
    seen_tokens: &mut HashSet<String>,
    project_id: &str,
    token: &str,
    user: &str,
    now: DateTime<Utc>,
) {
    if entries.len() >= MAX_USER_VAULT_ENTRIES_PER_BATCH || seen_tokens.contains(token) {
        return;
    }
    if !is_current_scrub_hash_token(token) || !is_user_vault_user(user) {
        return;
    }
    seen_tokens.insert(token.to_string());
    let seen_at = format_ch_datetime(now);
    entries.push(SecurityUserVaultV1 {
        project_id: project_id.to_string(),
        token: token.to_string(),
        user_value: user.to_string(),
        first_seen_at: seen_at.clone(),
        last_seen_at: seen_at,
    });
}

/// Returns `true` if `token` was recently written to `SecurityUserVaultV1` for `project_id`.
pub(crate) fn is_user_token_recently_written(project_id: &str, token: &str) -> bool {
    RECENT_USER_WRITES
        .lock()
        .contains(project_id, token, Instant::now())
}

fn encode_ndjson<T: serde::Serialize>(rows: &[T]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(rows.len().saturating_mul(160));
    for row in rows {
        serde_json::to_writer(&mut out, row).map_err(|err| err.to_string())?;
        out.push(b'\n');
    }
    Ok(out)
}

/// The lines of each vault that has rows to write.
fn lines_of_vaults(
    addresses: &[SecurityAddressVaultV1],
    users: &[SecurityUserVaultV1],
) -> Result<Vec<(String, Vec<u8>, usize)>, String> {
    let mut tables = Vec::new();
    if !addresses.is_empty() {
        let table = TABLE_SECURITY_ADDRESS_VAULT_V1.to_string();
        tables.push((table, encode_ndjson(addresses)?, addresses.len()));
    }
    if !users.is_empty() {
        let table = TABLE_SECURITY_USER_VAULT_V1.to_string();
        tables.push((table, encode_ndjson(users)?, users.len()));
    }
    Ok(tables)
}

/// Best-effort, fail-toward-privacy flush of `SecurityAddressVaultV1` and `SecurityUserVaultV1`
/// rows into `store`, deduplicating against the 15-minute recently-written cache and filtering out
/// erased user tokens fail-closed against PostgreSQL.
///
/// Never returns an error to the caller: vault write failures are logged and counted while the
/// already-stored telemetry rows remain safely scrubbed with their `[HASHED:...]` tokens.
pub(crate) async fn flush_security_vaults(
    store: &dyn VaultStore,
    pg_pool: Option<&PgPool>,
    project_id: &str,
    signal: SecurityVaultSignal,
    address_rows: &[SecurityAddressVaultV1],
    user_rows: &[SecurityUserVaultV1],
) {
    if address_rows.is_empty() && user_rows.is_empty() {
        return;
    }

    let pending_addresses = not_written_lately(&RECENT_ADDRESS_WRITES, project_id, address_rows);
    let candidate_users = not_written_lately(&RECENT_USER_WRITES, project_id, user_rows);
    let candidates = candidate_users.len();

    // Fail-closed erasure check: without a readable PostgreSQL erased-token set, write NO users.
    let pending_users: Vec<SecurityUserVaultV1> = if candidate_users.is_empty() {
        Vec::new()
    } else if let Some(pool) = pg_pool {
        match get_erased_tokens(pool, project_id).await {
            Some(erased) => candidate_users
                .into_iter()
                .filter(|row| !erased.contains(&row.token))
                .collect(),
            None => Vec::new(),
        }
    } else {
        tracing::debug!(
            project_id,
            skipped = candidate_users.len(),
            "SecurityUserVaultWriter: PostgreSQL pool unavailable for erased-token check; skipping user vault writes (fail closed)"
        );
        Vec::new()
    };

    signal.count("refused", 0, candidates - pending_users.len());

    if pending_addresses.is_empty() && pending_users.is_empty() {
        return;
    }

    let written = match lines_of_vaults(&pending_addresses, &pending_users) {
        Ok(tables) => store.write(project_id, tables).await,
        Err(error) => Err(error),
    };
    let outcome = if written.is_ok() { "written" } else { "failed" };
    signal.count(outcome, pending_addresses.len(), pending_users.len());
    match written {
        Ok(()) => {
            remember_written(&RECENT_ADDRESS_WRITES, project_id, &pending_addresses);
            remember_written(&RECENT_USER_WRITES, project_id, &pending_users);
        }
        Err(error) => {
            tracing::warn!(
                project_id,
                addresses = pending_addresses.len(),
                users = pending_users.len(),
                %error,
                "SecurityVaultWriter: failed to stage vault rows; telemetry remains safely scrubbed with tokens"
            );
        }
    }
}

/// Spawns a bounded asynchronous vault flush (used by synchronous batch APIs such as
/// [`crate::named_logs::NamedLogProcessing`] on drop). Drops excess writes past
/// [`MAX_VAULT_WRITES_IN_FLIGHT`] rather than piling memory up behind a slow ClickHouse.
pub(crate) fn spawn_bounded_vault_flush(
    store: Arc<dyn VaultStore>,
    pg_pool: Option<PgPool>,
    project_id: String,
    signal: SecurityVaultSignal,
    address_rows: Vec<SecurityAddressVaultV1>,
    user_rows: Vec<SecurityUserVaultV1>,
) {
    if address_rows.is_empty() && user_rows.is_empty() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let prev = IN_FLIGHT_VAULT_WRITES.fetch_add(1, Ordering::AcqRel);
    if prev >= MAX_VAULT_WRITES_IN_FLIGHT {
        IN_FLIGHT_VAULT_WRITES.fetch_sub(1, Ordering::AcqRel);
        let addresses = not_written_lately(&RECENT_ADDRESS_WRITES, &project_id, &address_rows);
        let users = not_written_lately(&RECENT_USER_WRITES, &project_id, &user_rows);
        signal.count("skipped", addresses.len(), users.len());
        tracing::debug!(
            project_id,
            in_flight = prev,
            "SecurityVaultWriter: skipping vault flush because in-flight cap was reached"
        );
        return;
    }
    ou_runtime::requests::spawn_on(&handle, async move {
        struct InFlightGuard;
        impl Drop for InFlightGuard {
            fn drop(&mut self) {
                IN_FLIGHT_VAULT_WRITES.fetch_sub(1, Ordering::AcqRel);
            }
        }
        let _guard = InFlightGuard;
        flush_security_vaults(
            store.as_ref(),
            pg_pool.as_ref(),
            &project_id,
            signal,
            &address_rows,
            &user_rows,
        )
        .await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{ScalarEntityKeys, SentAttributes};
    use crate::pipelines::scrub_hash_token;
    use crate::wal_writer::WalBatcherConfig;
    use ou_db_ch::{IngestBuffer, WalConfig};
    use serde_json::json;

    #[test]
    fn hashed_user_pair_log_tokens_and_recently_written_cache_cover_edge_cases() {
        clear_vault_caches();
        let secret = "test-secret";
        let project = "proj-1";
        let tok = scrub_hash_token(secret, project, "alice@example.com");

        assert!(read_hashed_user_pair(secret, project, "", &tok).is_none());
        assert!(read_hashed_user_pair(secret, project, "alice@example.com", "no-token").is_none());
        assert!(
            read_hashed_user_pair(secret, project, "alice@example.com", &format!("x{tok}y"))
                .is_none()
        );
        let paired = read_hashed_user_pair(
            secret,
            project,
            "user=alice@example.com done",
            &format!("user={tok} done"),
        );
        assert_eq!(paired, Some((tok.clone(), "alice@example.com".to_string())));

        // Percent-encoded email form.
        let paired_pct = read_hashed_user_pair(
            secret,
            project,
            "user=alice%40example.com done",
            &format!("user={tok} done"),
        );
        assert_eq!(
            paired_pct,
            Some((tok.clone(), "alice@example.com".to_string()))
        );

        // Non-matching candidate returns None.
        assert!(read_hashed_user_pair(secret, project, "bob@example.com", &tok).is_none());

        // read_log_row_hash_tokens deduplicates body & attributes.
        let mut attrs = BTreeMap::new();
        attrs.insert("a".to_string(), tok.clone());
        let tok2 = scrub_hash_token(secret, project, "bob@example.com");
        attrs.insert("b".to_string(), tok2.clone());
        let log = LogItemV3 {
            id: String::new(),
            created_at: String::new(),
            project_id: project.to_string(),
            primary_entity_id: String::new(),
            primary_entity_type: None,
            time: String::new(),
            time_unix_nano: 0,
            severity_text: String::new(),
            severity_number: 0,
            attributes: attrs,
            sent: SentAttributes::default(),
            entity_keys: Vec::new(),
            scalar_entity_keys: ScalarEntityKeys::default(),
            trace_id: None,
            span_id: None,
            session_id: String::new(),
            body: Some(format!("login {tok}")),
            observed_time_unix_nano: None,
            dropped_attributes_count: None,
            flags: None,
            retention_date: String::new(),
        };
        let found = read_log_row_hash_tokens(&log);
        assert_eq!(found, vec![tok.clone(), tok2]);

        // RecentlyWrittenCache expiry.
        let mut cache = RecentlyWrittenCache {
            entries: HashMap::new(),
        };
        let now = Instant::now();
        cache.remember("p1", &tok, now);
        assert!(cache.contains("p1", &tok, now));
        assert!(!cache.contains(
            "p1",
            &tok,
            now + VAULT_REWRITE_INTERVAL + Duration::from_secs(1)
        ));

        // Non-security log line short-circuits read_hashed_users_of_log_line.
        let empty = read_hashed_users_of_log_line(
            secret,
            project,
            "hello world",
            &BTreeMap::new(),
            &log,
            Utc::now(),
        );
        assert!(empty.is_empty());
    }

    #[tokio::test]
    async fn reads_project_telemetry_erased_tokens_and_vault_flush_work_on_live_postgres(
    ) -> Result<(), Box<dyn std::error::Error>> {
        clear_vault_caches();
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };

        // Invalid UUID returns false / None.
        assert!(!reads_project_telemetry(&pool, "not-a-uuid", SecurityVaultSignal::Log).await);
        assert!(get_erased_tokens(&pool, "not-a-uuid").await.is_none());

        let project_id = Uuid::new_v4();
        let pid = project_id.to_string();
        assert!(!reads_project_telemetry(&pool, &pid, SecurityVaultSignal::Log).await);
        // Cached hit returns false immediately.
        assert!(!reads_project_telemetry(&pool, &pid, SecurityVaultSignal::Log).await);

        let erased_tok = scrub_hash_token("sec", &pid, "erased@example.com");
        let kept_tok = scrub_hash_token("sec", &pid, "kept@example.com");
        let addr_tok = scrub_hash_token("sec", &pid, "203.0.113.9");

        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityLogSource" ("_id", "projectId", "isEnabled", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, TRUE, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityTelemetrySource" ("_id", "projectId", "kind", "isEnabled", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'traces', TRUE, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityUserErasureRequest"
               ("_id", "projectId", "tokens", "status", "requestedAt", "attempts", "casesUnnamed", "eventsUnnamed", "proposalsWithdrawn", "vaultEntriesDeleted", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'Pending', NOW(), 0, 0, 0, 0, 0, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(json!([erased_tok, "not-a-hash-token"]))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        clear_vault_caches();
        assert!(reads_project_telemetry(&pool, &pid, SecurityVaultSignal::Log).await);
        assert!(reads_project_telemetry(&pool, &pid, SecurityVaultSignal::Trace).await);

        let erased = get_erased_tokens(&pool, &pid).await;
        assert!(erased.as_ref().is_some_and(|s| s.contains(&erased_tok)));
        // Remembered for a while, and read again once a request is filed.
        let filed_later = scrub_hash_token("sec", &pid, "later@example.com");
        sqlx::query(
            r#"UPDATE "SecurityUserErasureRequest" SET "tokens" = "tokens" || $2 WHERE "projectId" = $1"#,
        )
        .bind(project_id)
        .bind(json!([filed_later]))
        .execute(&pool)
        .await?;
        assert_eq!(get_erased_tokens(&pool, &pid).await, erased);
        forget_erased_tokens(&pid);
        let read_again = get_erased_tokens(&pool, &pid).await;
        assert!(read_again.is_some_and(|tokens| tokens.contains(&filed_later)));

        // Flush address & user vault rows to a temporary WAL, skipping erased token & deduplicating repeat flush.
        let dir = tempfile::tempdir()?;
        let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(dir.path().to_path_buf()),
        ))?);
        let addr_rows = vec![SecurityAddressVaultV1 {
            project_id: pid.clone(),
            token: addr_tok.clone(),
            address: "203.0.113.9".to_string(),
            first_seen_at: "2026-06-01 00:00:00.000000000".to_string(),
            last_seen_at: "2026-06-01 00:00:00.000000000".to_string(),
        }];
        let user_rows = vec![
            SecurityUserVaultV1 {
                project_id: pid.clone(),
                token: erased_tok.clone(),
                user_value: "erased@example.com".to_string(),
                first_seen_at: "2026-06-01 00:00:00.000000000".to_string(),
                last_seen_at: "2026-06-01 00:00:00.000000000".to_string(),
            },
            SecurityUserVaultV1 {
                project_id: pid.clone(),
                token: kept_tok.clone(),
                user_value: "kept@example.com".to_string(),
                first_seen_at: "2026-06-01 00:00:00.000000000".to_string(),
                last_seen_at: "2026-06-01 00:00:00.000000000".to_string(),
            },
        ];

        // Fail-closed with pg_pool = None skips users, writes only addresses.
        let log = SecurityVaultSignal::Log;
        flush_security_vaults(&*wal, None, &pid, log, &addr_rows, &user_rows).await;
        // Now with live pg_pool: addr is already deduped, erased_tok skipped, kept_tok written.
        flush_security_vaults(&*wal, Some(&pool), &pid, log, &addr_rows, &user_rows).await;
        // Repeat flush is fully deduplicated.
        flush_security_vaults(&*wal, Some(&pool), &pid, log, &addr_rows, &user_rows).await;

        // Exercise spawn_bounded_vault_flush (empty short-circuit + real spawn).
        let store: Arc<dyn VaultStore> = wal.clone();
        spawn_bounded_vault_flush(
            Arc::clone(&store),
            Some(pool.clone()),
            pid.clone(),
            log,
            vec![],
            vec![],
        );
        clear_vault_caches();
        spawn_bounded_vault_flush(store, Some(pool), pid, log, addr_rows, user_rows);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(wal.wal().buffered_bytes() > 0);
        Ok(())
    }

    /// Vaults that take what they are given, or say why not.
    #[derive(Debug)]
    struct Vaults(Result<(), String>);

    #[async_trait]
    impl VaultStore for Vaults {
        async fn write(
            &self,
            _project_id: &str,
            _tables: Vec<(String, Vec<u8>, usize)>,
        ) -> Result<(), String> {
            self.0.clone()
        }
    }

    /// OneUptime's own metrics say of the addresses and users hidden in each kind of record how
    /// many were kept, how many were not, and how many may not be (#19306).
    #[tokio::test]
    async fn what_became_of_hidden_addresses_and_users_is_counted() {
        let counted = |outcome: &str| {
            let signal = ("oneuptime.telemetry.signal", "trace");
            let address = ("oneuptime.security.address_vault.outcome", outcome);
            let user = ("oneuptime.security.user_vault.outcome", outcome);
            (
                telemetry_ingest::ADDRESS_VAULT_WRITE_COUNT.sum_of(&[signal, address]),
                telemetry_ingest::USER_VAULT_WRITE_COUNT.sum_of(&[signal, user]),
            )
        };
        let (project, trace) = ("counted-vaults", SecurityVaultSignal::Trace);
        let seen_at = "2026-06-01 00:00:00.000000000";
        // One of the two addresses is in two of the spans.
        let addresses = ["one", "two", "one"].map(|token| SecurityAddressVaultV1 {
            project_id: project.to_string(),
            token: token.to_string(),
            address: "203.0.113.9".to_string(),
            first_seen_at: seen_at.to_string(),
            last_seen_at: seen_at.to_string(),
        });
        let users = [SecurityUserVaultV1 {
            project_id: project.to_string(),
            token: "three".to_string(),
            user_value: "somebody@example.com".to_string(),
            first_seen_at: seen_at.to_string(),
            last_seen_at: seen_at.to_string(),
        }];

        // Nobody can say who was erased without PostgreSQL, so no user is kept.
        let full = Vaults(Err("no room".to_string()));
        flush_security_vaults(&full, None, project, trace, &addresses, &users).await;
        assert_eq!(counted("failed"), (2.0, 0.0));
        assert_eq!(counted("refused"), (0.0, 1.0));

        // As many as may be on their way are.
        IN_FLIGHT_VAULT_WRITES.fetch_add(MAX_VAULT_WRITES_IN_FLIGHT, Ordering::AcqRel);
        spawn_bounded_vault_flush(
            Arc::new(Vaults(Ok(()))),
            None,
            project.to_string(),
            trace,
            addresses.to_vec(),
            users.to_vec(),
        );
        IN_FLIGHT_VAULT_WRITES.fetch_sub(MAX_VAULT_WRITES_IN_FLIGHT, Ordering::AcqRel);
        assert_eq!(counted("skipped"), (2.0, 1.0));

        // Those kept lately are not kept again.
        for _ in 0..2 {
            let open = Vaults(Ok(()));
            flush_security_vaults(&open, None, project, trace, &addresses, &[]).await;
        }
        assert_eq!(counted("written"), (2.0, 0.0));
    }
}
