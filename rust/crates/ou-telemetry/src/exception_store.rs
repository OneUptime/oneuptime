//! PostgreSQL `TelemetryException` group resolution, rekeying, split-pair linking,
//! merged-survivor fan-out, batch upsert, and regression reopen
//! (`packages/App/FeatureSet/Telemetry/Utils/Exception.ts`).
//!
//! Mirrors Node's `ExceptionUtil.resolveGroups`, `saveOrUpdateTelemetryExceptionsBatch`,
//! `withMergedSurvivors`, `upsertAggregatedRows`, and `recordRegressions` so every
//! exception ingested from OTLP spans, OTLP logs, or Sentry creates or updates its
//! `TelemetryException` issue row in Postgres and keeps ClickHouse occurrences attached
//! to the issue's canonical fingerprint.

use crate::exception::OccurrenceFingerprints;
use crate::exception_held::{HeldExceptionOccurrences, HeldOccurrence, HELD_OCCURRENCE_RETRY_MS};
use crate::exception_split_heal::{
    heal, known_key, read_known_groups, split_by_failed_lookup_of, ExceptionSplitByFailedLookup,
    ExceptionSplitHealOutcome, FingerprintCandidate, KnownGroup,
};
use crate::otlp_codec::ExceptionItemV3;
use crate::service_resolution::SERVICE_ENTITY_TYPE;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::oldest_key_map::OldestKeyMap;
use ou_db_pg::{storable_text, StorableText};
use parking_lot::Mutex;
use sqlx::{PgPool, QueryBuilder};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Maximum rows upserted in one PostgreSQL `VALUES` batch (`TELEMETRY_EXCEPTION_UPSERT_BATCH_SIZE`).
pub const TELEMETRY_EXCEPTION_UPSERT_BATCH_SIZE: usize = 500;
/// Maximum age of a client-reported occurrence timestamp before clamping to `now` (30 days).
const MAX_OCCURRENCE_AGE_DAYS: i64 = 30;
/// Maximum merged rows loaded per project in one lookup before falling back to fingerprint filter.
const MAX_MERGED_ROWS_PER_PROJECT: i64 = 5001;
/// Column length cap matching `TelemetryException.fingerprint` (`varchar(100)`).
const MAX_FINGERPRINT_LEN: usize = 100;
/// Column length cap matching `firstSeenInRelease` / `lastSeenInRelease` / `environment`.
const MAX_RELEASE_OR_ENV_LEN: usize = 500;
/// Column length cap matching `primaryEntityType`.
const MAX_PRIMARY_ENTITY_TYPE_LEN: usize = 100;

/// Input payload for upserting one exception occurrence (or aggregated occurrences)
/// into PostgreSQL `"TelemetryException"`.
#[derive(Debug, Clone)]
pub struct TelemetryExceptionPayload {
    /// Project UUID.
    pub project_id: String,
    /// Primary entity UUID (`Service`, `RumApplication`, `Host`, etc.).
    pub primary_entity_id: String,
    /// Primary entity type (defaults to `"OpenTelemetry"` when absent).
    pub primary_entity_type: Option<String>,
    /// Canonical resolved fingerprint for the issue.
    pub fingerprint: String,
    /// Exception message (omitted on survivor fan-out updates so survivor keeps its own).
    pub message: Option<String>,
    /// Stack trace (omitted on survivor fan-out updates).
    pub stack_trace: Option<String>,
    /// Exception type/class name (omitted on survivor fan-out updates).
    pub exception_type: Option<String>,
    /// Release version associated with this occurrence.
    pub release: Option<String>,
    /// Deployment environment associated with this occurrence.
    pub environment: Option<String>,
    /// Whether this occurrence was unhandled (`exception.escaped = true`).
    pub unhandled: bool,
    /// Occurrence timestamp (clamped to `now` when missing, in the future, or > 30 days old).
    pub occurred_at: Option<DateTime<Utc>>,
    /// Number of occurrences represented by this payload (defaults to 1).
    pub occurrences: i32,
}

impl TelemetryExceptionPayload {
    /// Builds a [`TelemetryExceptionPayload`] from an [`ExceptionItemV3`] row.
    pub fn from_exception_item(row: &ExceptionItemV3) -> Self {
        let occurred_at = crate::otlp_codec::storable_unix_nano(row.time_unix_nano)
            .map(|ns| DateTime::from_timestamp_nanos(ns as i64))
            .unwrap_or_else(Utc::now);
        Self {
            project_id: row.project_id.clone(),
            primary_entity_id: row.primary_entity_id.clone(),
            primary_entity_type: non_empty_trimmed(row.primary_entity_type.as_deref()),
            fingerprint: row.fingerprint.clone(),
            message: row.message.clone(),
            stack_trace: row.stack_trace.clone(),
            exception_type: row.exception_type.clone(),
            release: row.release.clone(),
            environment: row.environment.clone(),
            unhandled: row.escaped.unwrap_or(false),
            occurred_at: Some(occurred_at),
            occurrences: 1,
        }
    }
}

/// Candidate information for resolving an exception occurrence's group fingerprint
/// against existing `"TelemetryException"` rows in PostgreSQL.
#[derive(Debug, Clone)]
pub struct GroupResolutionCandidate {
    /// Project UUID.
    pub project_id: String,
    /// Primary entity UUID.
    pub primary_entity_id: String,
    /// Computed fingerprint candidates and rekeys.
    pub fingerprints: OccurrenceFingerprints,
    /// The fingerprints of the text the scrub rules left alone (Node's
    /// `fingerprintsOfStoredText`), among its candidates: an exception found under one while one
    /// also exists under what it arrived as is recorded as split from it
    /// (`splitFromTelemetryExceptionId`, #10618).
    pub stored_only_fingerprints: Vec<String>,
}

/// Summary returned by [`save_or_update_telemetry_exceptions_batch`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExceptionBatchUpsertReport {
    /// Distinct `(projectId, primaryEntityId, fingerprint)` groups upserted.
    pub upserted_groups: usize,
    /// Resolved exceptions that reopened as regressions and received activity rows.
    pub regressed_exceptions: usize,
}

/// The lookup of which fingerprints an occurrence tries an exception exists under, one
/// project's, in one indexed read (Node's `GROUP_FINGERPRINT_LOOKUP_SQL`): each with the
/// fingerprint of the exception a row keeps it for, when the row only keeps a former one
/// (#10619); when the exception was made; and what the row is merged into. The last two tell a
/// duplicate a failed lookup made apart ([`crate::exception_split_heal`]).
pub const GROUP_FINGERPRINT_LOOKUP_SQL: &str = r#"
SELECT t."fingerprint" AS "fingerprint",
       o."fingerprint" AS "movedTo",
       COALESCE(o."createdAt", t."createdAt") AS "createdAt",
       t."mergedIntoTelemetryExceptionId"::text AS "mergedInto"
FROM "TelemetryException" t
LEFT JOIN "TelemetryException" o
  ON o."_id" = t."formerFingerprintOfTelemetryExceptionId"
 AND o."deletedAt" IS NULL
WHERE t."projectId" = $1::uuid
  AND t."fingerprint" = ANY($2::text[])
  AND t."deletedAt" IS NULL
"#;

const RECORD_SPLIT_PAIR_SQL: &str = r#"
UPDATE "TelemetryException" AS s
SET "splitFromTelemetryExceptionId" = u."_id",
    "updatedAt" = now()
FROM "TelemetryException" AS u
WHERE s."projectId" = $1::uuid
  AND s."primaryEntityId" = $2::uuid
  AND s."fingerprint" = $3
  AND s."deletedAt" IS NULL
  AND s."splitFromTelemetryExceptionId" IS NULL
  AND s."formerFingerprintOfTelemetryExceptionId" IS NULL
  AND u."projectId" = $1::uuid
  AND u."primaryEntityId" = $2::uuid
  AND u."fingerprint" = $4
  AND u."deletedAt" IS NULL
  AND u."formerFingerprintOfTelemetryExceptionId" IS NULL
  AND u."_id" <> s."_id"
"#;

/// When the lookup fails, it is read again after each of these pauses, in milliseconds - but
/// not once the pause would end [`GROUP_FINGERPRINT_LOOKUP_RETRY_BUDGET_MS`] after the first
/// try, so a read that ran out the statement timeout is not tried again, and the batch goes on
/// without it (Node's `GROUP_FINGERPRINT_LOOKUP_RETRY_DELAYS_MS`, #11027).
pub const GROUP_FINGERPRINT_LOOKUP_RETRY_DELAYS_MS: [u64; 2] = [200, 1000];

/// How long after its first try a failed lookup may still be tried again, in milliseconds
/// (`GROUP_FINGERPRINT_LOOKUP_RETRY_BUDGET_MS`).
pub const GROUP_FINGERPRINT_LOOKUP_RETRY_BUDGET_MS: u64 = 5000;

/// How long what this process read of a fingerprint answers for it without reading it again,
/// in milliseconds (`EXISTING_GROUP_CACHE_TTL_MS`): the same few exceptions make most of every
/// batch, and an exception never stops existing under its fingerprint. Kept beyond it, for an
/// occurrence whose read fails ([`GroupResolution`]).
pub const EXISTING_GROUP_CACHE_TTL_MS: i64 = 10 * 60 * 1000;

/// The most fingerprints remembered (`EXISTING_GROUP_CACHE_MAX_ENTRIES`).
pub const EXISTING_GROUP_CACHE_MAX_ENTRIES: usize = 100_000;

/// How long a decision about a duplicate a failed lookup made stands, in milliseconds
/// (`SPLIT_HEAL_DECISION_TTL_MS`): merged, or left as it is for a reason that holds. A merge
/// that failed is tried again after [`EXISTING_GROUP_CACHE_TTL_MS`].
const SPLIT_HEAL_DECISION_TTL_MS: i64 = 60 * 60 * 1000;

/// The most such decisions remembered (`MAX_SPLIT_HEAL_DECISIONS`).
const MAX_SPLIT_HEAL_DECISIONS: usize = 10_000;

/// Reads which of a project's fingerprints an exception exists under
/// ([`GROUP_FINGERPRINT_LOOKUP_SQL`]), the one read a batch makes of its project's exceptions,
/// and waits before it is tried again.
#[async_trait]
pub trait KnownGroupReader: Send + Sync + std::fmt::Debug {
    /// What is known of each fingerprint an exception exists under; one no exception exists
    /// under is not in the map.
    async fn read(
        &self,
        project_id: &str,
        fingerprints: &[String],
    ) -> Result<HashMap<String, KnownGroup>, sqlx::Error>;

    /// Waits `delay` before the read is tried again (Node's `pauseBeforeLookupRetry`).
    async fn pause_before_retry(&self, delay: Duration) {
        tokio::time::sleep(delay).await;
    }
}

/// The read of PostgreSQL's `"TelemetryException"` ([`read_known_groups`]).
#[derive(Debug, Clone)]
pub struct PgKnownGroupReader {
    pool: PgPool,
}

impl PgKnownGroupReader {
    /// Reads `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl KnownGroupReader for PgKnownGroupReader {
    async fn read(
        &self,
        project_id: &str,
        fingerprints: &[String],
    ) -> Result<HashMap<String, KnownGroup>, sqlx::Error> {
        read_known_groups(&self.pool, project_id, fingerprints).await
    }
}

/// How a batch's occurrences find their exceptions: the read of which exist, and the database
/// their exceptions are in.
#[derive(Debug, Clone)]
pub struct ExceptionGroupLookup {
    reader: Arc<dyn KnownGroupReader>,
    pool: PgPool,
}

impl ExceptionGroupLookup {
    /// Read and written on `pool`.
    pub fn of_pool(pool: &PgPool) -> Self {
        Self {
            reader: Arc::new(PgKnownGroupReader::new(pool.clone())),
            pool: pool.clone(),
        }
    }

    /// Read with `reader`, written on `pool`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_reader(reader: Arc<dyn KnownGroupReader>, pool: &PgPool) -> Self {
        Self {
            reader,
            pool: pool.clone(),
        }
    }
}

/// What this process read of a fingerprint, and when.
#[derive(Debug, Clone)]
struct CachedGroup {
    group: KnownGroup,
    at_ms: i64,
}

/// What this process knows of its projects' exceptions (Node's `existingGroupCache` and
/// `splitHealDecisions`).
#[derive(Debug, Default)]
struct GroupResolutionState {
    existing: OldestKeyMap<String, CachedGroup>,
    split_heal_decisions: HashMap<String, (i64, bool)>,
}

impl GroupResolutionState {
    /// Lets the oldest `count` fingerprints go.
    fn evict_oldest(&mut self, count: usize) {
        for _ in 0..count {
            if self.existing.pop_oldest().is_none() {
                break;
            }
        }
    }

    /// Remembers what is known of a fingerprint, within the cap (Node's `rememberGroup`).
    fn remember(&mut self, key: String, group: KnownGroup, at_ms: i64) {
        if self.existing.len() >= EXISTING_GROUP_CACHE_MAX_ENTRIES
            && !self.existing.contains_key(&key)
        {
            self.evict_oldest((EXISTING_GROUP_CACHE_MAX_ENTRIES / 10).max(1));
        }
        self.existing.insert(key, CachedGroup { group, at_ms });
    }

    /// Makes room for `incoming` fingerprints read at once.
    fn make_room_for(&mut self, incoming: usize) {
        let total = self.existing.len() + incoming;
        if total > EXISTING_GROUP_CACHE_MAX_ENTRIES {
            let overflow = total - EXISTING_GROUP_CACHE_MAX_ENTRIES;
            self.evict_oldest(overflow.max(EXISTING_GROUP_CACHE_MAX_ENTRIES / 10));
        }
    }
}

fn group_resolution_state() -> &'static Mutex<GroupResolutionState> {
    static STATE: OnceLock<Mutex<GroupResolutionState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(GroupResolutionState::default()))
}

/// The occurrences this process holds while their exceptions cannot be read.
fn held() -> &'static Mutex<HeldExceptionOccurrences<ExceptionGroupLookup>> {
    static HELD: OnceLock<Mutex<HeldExceptionOccurrences<ExceptionGroupLookup>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HeldExceptionOccurrences::default()))
}

/// How many occurrences of a project's exceptions this process holds while they cannot be read
/// (#11027).
#[cfg(any(test, feature = "testkit"))]
pub fn held_occurrence_count(project_id: &str) -> i64 {
    held().lock().count_of_project(project_id)
}

/// What became of an occurrence's fingerprints (Node's `ResolvedGroups`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupResolution {
    /// The fingerprint of the exception it belongs to: found, where it moved, or made for it
    /// now.
    Chosen(String),
    /// Its exception is not known: its project's exceptions could not be read, and nothing
    /// this process knew settles it. Nothing is made for it.
    Unknown,
}

/// The fingerprints tried for a candidate, in order (Node's `fingerprintsToTry`): its
/// candidates - for an exception found in a log those of the text the scrub rules left first,
/// in their own places ([`crate::exception::compute_log_occurrence_fingerprints`]). A stored-text
/// fingerprint its candidates lack is tried before them.
fn fingerprints_to_try(candidate: &GroupResolutionCandidate) -> Vec<String> {
    let candidates = &candidate.fingerprints.candidates;
    let mut tried: Vec<String> =
        Vec::with_capacity(candidate.stored_only_fingerprints.len() + candidates.len());
    for fingerprint in candidate
        .stored_only_fingerprints
        .iter()
        .filter(|fingerprint| !candidates.contains(fingerprint))
        .chain(candidates)
    {
        if !fingerprint.is_empty() && !tried.contains(fingerprint) {
            tried.push(fingerprint.clone());
        }
    }
    tried
}

/// The key a candidate's held occurrences are kept under (Node's `groupFingerprintKey`): its
/// project, its fingerprints, the private fingerprints they move to and those of its stored
/// text alone.
fn group_fingerprint_key(candidate: &GroupResolutionCandidate) -> String {
    let fingerprints = &candidate.fingerprints;
    let mut key = format!(
        "{}|{}|{}|{}",
        candidate.project_id,
        fingerprints.fingerprint_v1,
        fingerprints.primary_fingerprint,
        fingerprints.candidates.join("|")
    );
    if !fingerprints.rekeys.is_empty() {
        let mut rekeys: Vec<String> = fingerprints
            .rekeys
            .iter()
            .map(|(from, to)| format!("{from}>{to}"))
            .collect();
        rekeys.sort();
        key.push('|');
        key.push_str(&rekeys.join("|"));
    }
    if !candidate.stored_only_fingerprints.is_empty() {
        key.push_str("|stored:");
        key.push_str(&candidate.stored_only_fingerprints.join(","));
    }
    key
}

/// Which of `fingerprints` an exception of the project exists under, read again after each of
/// [`GROUP_FINGERPRINT_LOOKUP_RETRY_DELAYS_MS`] when the read fails, within
/// [`GROUP_FINGERPRINT_LOOKUP_RETRY_BUDGET_MS`]. `None` when no try worked (Node's
/// `readKnownGroups`).
async fn read_known_groups_with_retries(
    reader: &dyn KnownGroupReader,
    project_id: &str,
    fingerprints: &[String],
) -> Option<HashMap<String, KnownGroup>> {
    let started = Instant::now();
    let mut attempt = 0usize;
    loop {
        match reader.read(project_id, fingerprints).await {
            Ok(groups) => return Some(groups),
            Err(err) => {
                let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let pause = GROUP_FINGERPRINT_LOOKUP_RETRY_DELAYS_MS
                    .get(attempt)
                    .copied()
                    .filter(|pause| {
                        elapsed.saturating_add(*pause) <= GROUP_FINGERPRINT_LOOKUP_RETRY_BUDGET_MS
                    });
                let Some(pause) = pause else {
                    tracing::warn!(
                        "Could not read which exceptions of project {project_id} its occurrences belong to ({} {}); an occurrence whose exception is not known otherwise is counted once they can be read, and no exception is made for it: {err}",
                        attempt + 1,
                        if attempt == 0 { "try" } else { "tries" }
                    );
                    return None;
                };
                reader
                    .pause_before_retry(Duration::from_millis(pause))
                    .await;
                attempt += 1;
            }
        }
    }
}

/// Where an occurrence goes by what this process knew of its project's exceptions, however long
/// ago (#11027): its fingerprints in order, the first known to exist - or where it moved -
/// unless one before it is not known at all. `None` when that does not settle it, and when none
/// was known to exist: a new exception is made only on a read (Node's `lastKnownGroupOf`).
fn last_known_group_of(project_id: &str, tried: &[String]) -> Option<String> {
    let state = group_resolution_state().lock();
    for fingerprint in tried {
        let cached = state.existing.get(&known_key(project_id, fingerprint))?;
        if cached.group.exists {
            return Some(
                cached
                    .group
                    .moved_to
                    .clone()
                    .filter(|moved| !moved.is_empty())
                    .unwrap_or_else(|| fingerprint.clone()),
            );
        }
    }
    None
}

/// A pair of exceptions a scrub rule split before #10434 (#10618): the occurrence landed on one
/// made under the text the rules left (`found`) while an exception also exists under what it
/// said as it arrived - the first of those it tries, or where that one moved (Node's
/// `splitPairOf`). `(project, resource, split, split from)`.
fn split_pair_of(
    candidate: &GroupResolutionCandidate,
    tried: &[String],
    found: &str,
    known: &HashMap<String, KnownGroup>,
) -> Option<(String, String, String, String)> {
    let stored_only = &candidate.stored_only_fingerprints;
    if candidate.primary_entity_id.is_empty() || !stored_only.iter().any(|fp| fp == found) {
        return None;
    }
    for fingerprint in tried {
        if stored_only.contains(fingerprint) {
            continue;
        }
        let Some(group) = known
            .get(&known_key(&candidate.project_id, fingerprint))
            .filter(|group| group.exists)
        else {
            continue;
        };
        let split_from = group
            .moved_to
            .clone()
            .filter(|moved| !moved.is_empty())
            .unwrap_or_else(|| fingerprint.clone());
        return (split_from != found).then(|| {
            (
                candidate.project_id.clone(),
                candidate.primary_entity_id.clone(),
                found.to_string(),
                split_from,
            )
        });
    }
    None
}

/// Merges a duplicate a failed lookup made back into the exception it was split from
/// ([`heal`]), once: what became of it is remembered, and a merge that failed is tried again a
/// while later (Node's `healSplitByFailedLookup`).
async fn heal_split_by_failed_lookup(
    pool: &PgPool,
    heal_key: &str,
    pair: &ExceptionSplitByFailedLookup,
    now_ms: i64,
) -> Option<ExceptionSplitHealOutcome> {
    {
        let state = group_resolution_state().lock();
        if let Some((at_ms, failed)) = state.split_heal_decisions.get(heal_key) {
            let stands_for = if *failed {
                EXISTING_GROUP_CACHE_TTL_MS
            } else {
                SPLIT_HEAL_DECISION_TTL_MS
            };
            if now_ms - at_ms < stands_for {
                return None;
            }
        }
    }
    let outcome = heal(pool, pair).await;
    let mut state = group_resolution_state().lock();
    if state.split_heal_decisions.len() >= MAX_SPLIT_HEAL_DECISIONS
        && !state.split_heal_decisions.contains_key(heal_key)
    {
        state.split_heal_decisions.clear();
    }
    state.split_heal_decisions.insert(
        heal_key.to_string(),
        (now_ms, outcome == ExceptionSplitHealOutcome::Failed),
    );
    Some(outcome)
}

/// Which exception each occurrence belongs to (Node's `ExceptionUtil.resolveGroups`):
/// - the first that exists under one of its fingerprints, tried in order (its candidates), or
///   where it moved
///   (`formerFingerprintOfTelemetryExceptionId`, #10619);
/// - none existing, a new one is made under its primary fingerprint (`v4` / `kv4`), which
///   exists for the occurrences after it at once - those of this batch, and those this process
///   reads next;
/// - one found under a fingerprint that hashes what a scrub rule hid is moved to the private
///   fingerprint of the same text, one found by the frames of a single run of a Java program to
///   the fingerprint of every run, and the occurrence goes there;
/// - a pair a scrub rule split before #10434 is recorded (`splitFromTelemetryExceptionId`);
/// - a duplicate a failed lookup made before #11027 - found under the occurrence's v1, made
///   after an exception under a fingerprint it tries later - is merged back into that one, once.
///
/// What this process read of a fingerprint answers for it for [`EXISTING_GROUP_CACHE_TTL_MS`]:
/// one indexed read per project for the rest, tried again when it fails. When the read fails
/// every time (#11027) an occurrence is not grouped by a guess: one whose fingerprints this
/// process knew of before, however long ago, goes to that exception; any other is
/// [`GroupResolution::Unknown`], and nothing is made for it.
pub async fn resolve_groups(
    lookup: &ExceptionGroupLookup,
    candidates: &[GroupResolutionCandidate],
    now_ms: i64,
) -> Vec<GroupResolution> {
    let tries: Vec<Vec<String>> = candidates.iter().map(fingerprints_to_try).collect();
    let readable =
        |candidate: &GroupResolutionCandidate| Uuid::parse_str(&candidate.project_id).is_ok();

    // What is known of each fingerprint, by `project|fingerprint`: remembered, or read now.
    let mut known: HashMap<String, KnownGroup> = HashMap::new();
    let mut to_look_up: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    {
        let state = group_resolution_state().lock();
        for (candidate, tried) in candidates.iter().zip(&tries) {
            if !readable(candidate) {
                continue;
            }
            for fingerprint in tried {
                let key = known_key(&candidate.project_id, fingerprint);
                if known.contains_key(&key) {
                    continue;
                }
                if let Some(cached) = state
                    .existing
                    .get(&key)
                    .filter(|cached| now_ms - cached.at_ms < EXISTING_GROUP_CACHE_TTL_MS)
                {
                    known.insert(key, cached.group.clone());
                    continue;
                }
                to_look_up
                    .entry(candidate.project_id.clone())
                    .or_default()
                    .insert(fingerprint.clone());
            }
        }
    }

    for (project_id, fingerprints) in &to_look_up {
        let fingerprints: Vec<String> = fingerprints.iter().cloned().collect();
        // Not read: its candidates are settled by what is known, or not at all.
        let Some(existing) =
            read_known_groups_with_retries(lookup.reader.as_ref(), project_id, &fingerprints).await
        else {
            continue;
        };
        let mut state = group_resolution_state().lock();
        state.make_room_for(fingerprints.len());
        for fingerprint in &fingerprints {
            let group = existing.get(fingerprint).cloned().unwrap_or_default();
            let key = known_key(project_id, fingerprint);
            known.insert(key.clone(), group.clone());
            state.remember(key, group, now_ms);
        }
    }

    let mut resolutions = Vec::with_capacity(candidates.len());
    let mut split_pairs: Vec<(String, String, String, String)> = Vec::new();
    let mut heals: BTreeMap<String, ExceptionSplitByFailedLookup> = BTreeMap::new();
    let mut rekeys_done: HashMap<(String, String, String), String> = HashMap::new();

    for (candidate, tried) in candidates.iter().zip(&tries) {
        let primary = &candidate.fingerprints.primary_fingerprint;
        if !readable(candidate) {
            resolutions.push(GroupResolution::Chosen(primary.clone()));
            continue;
        }

        let mut found: Option<String> = None;
        let mut settled = true;
        for fingerprint in tried {
            match known.get(&known_key(&candidate.project_id, fingerprint)) {
                // Neither read nor known: its project's exceptions could not be read.
                None => {
                    settled = false;
                    break;
                }
                Some(group) if group.exists => {
                    found = Some(fingerprint.clone());
                    break;
                }
                Some(_) => {}
            }
        }

        if !settled {
            resolutions.push(
                last_known_group_of(&candidate.project_id, tried)
                    .map_or(GroupResolution::Unknown, GroupResolution::Chosen),
            );
            continue;
        }

        let Some(found) = found else {
            // A new exception is made under its primary fingerprint, for the occurrences after
            // it.
            let key = known_key(&candidate.project_id, primary);
            let made = KnownGroup {
                exists: true,
                ..KnownGroup::default()
            };
            known.insert(key.clone(), made.clone());
            group_resolution_state().lock().remember(key, made, now_ms);
            resolutions.push(GroupResolution::Chosen(primary.clone()));
            continue;
        };

        if let Some(pair) = split_pair_of(candidate, tried, &found, &known) {
            split_pairs.push(pair);
        }
        let duplicate_test = FingerprintCandidate {
            project_id: candidate.project_id.clone(),
            primary_entity_id: Some(candidate.primary_entity_id.clone()),
            v1: candidate.fingerprints.fingerprint_v1.clone(),
            v2: primary.clone(),
            candidates: Some(tried.clone()),
        };
        if let Some(pair) = split_by_failed_lookup_of(&duplicate_test, &found, &known) {
            heals.insert(
                format!(
                    "{}|{}|{}|{}",
                    pair.project_id,
                    pair.primary_entity_id.to_ascii_lowercase(),
                    pair.duplicate,
                    pair.original
                ),
                pair,
            );
        }

        let info = known
            .get(&known_key(&candidate.project_id, &found))
            .cloned()
            .unwrap_or_default();
        // Its exception was moved to a private fingerprint: it goes there.
        if let Some(moved_to) = info.moved_to.clone().filter(|moved| !moved.is_empty()) {
            resolutions.push(GroupResolution::Chosen(moved_to));
            continue;
        }

        // Moved now, when this fingerprint hashes what a scrub rule hid, or the frames of one run
        // of a Java program. Another exception may have the place already.
        if let Some(target_keyed) = candidate.fingerprints.rekeys.get(&found) {
            let is_taken = known
                .get(&known_key(&candidate.project_id, target_keyed))
                .is_some_and(|group| group.exists);
            if !is_taken
                && *target_keyed != found
                && Uuid::parse_str(&candidate.primary_entity_id).is_ok()
            {
                let rekey_cache_key = (
                    candidate.project_id.clone(),
                    candidate.primary_entity_id.clone(),
                    found.clone(),
                );
                if let Some(already_to) = rekeys_done.get(&rekey_cache_key) {
                    resolutions.push(GroupResolution::Chosen(already_to.clone()));
                    continue;
                }
                match rekey_exception_fingerprint(
                    &lookup.pool,
                    &candidate.project_id,
                    &candidate.primary_entity_id,
                    &found,
                    target_keyed,
                )
                .await
                {
                    Ok(true) => {
                        rekeys_done.insert(rekey_cache_key, target_keyed.clone());
                        let moved = KnownGroup {
                            moved_to: Some(target_keyed.clone()),
                            ..info.clone()
                        };
                        let made = KnownGroup {
                            moved_to: None,
                            ..info
                        };
                        let from_key = known_key(&candidate.project_id, &found);
                        let to_key = known_key(&candidate.project_id, target_keyed);
                        known.insert(from_key.clone(), moved.clone());
                        known.insert(to_key.clone(), made.clone());
                        let mut state = group_resolution_state().lock();
                        state.remember(from_key, moved, now_ms);
                        state.remember(to_key, made, now_ms);
                        resolutions.push(GroupResolution::Chosen(target_keyed.clone()));
                        continue;
                    }
                    Ok(false) => {}
                    Err(err) => {
                        tracing::warn!(
                            project_id = %candidate.project_id,
                            error = %err,
                            "TelemetryException live rekey failed; keeping matched fingerprint"
                        );
                    }
                }
            }
        }

        resolutions.push(GroupResolution::Chosen(found));
    }

    // Best-effort split-pair recording (`splitFromTelemetryExceptionId`).
    let mut seen_splits: HashSet<(String, String, String, String)> = HashSet::new();
    for pair in split_pairs {
        if !seen_splits.insert(pair.clone()) {
            continue;
        }
        if Uuid::parse_str(&pair.0).is_err() || Uuid::parse_str(&pair.1).is_err() {
            continue;
        }
        if let Err(err) = sqlx::query(RECORD_SPLIT_PAIR_SQL)
            .bind(&pair.0)
            .bind(&pair.1)
            .bind(&pair.2)
            .bind(&pair.3)
            .execute(&lookup.pool)
            .await
        {
            tracing::debug!(error = %err, "Failed to record splitFromTelemetryExceptionId");
        }
    }

    // The duplicates a failed lookup made, merged back, each once (#11027).
    for (heal_key, pair) in &heals {
        heal_split_by_failed_lookup(&lookup.pool, heal_key, pair, now_ms).await;
    }

    resolutions
}

/// Migrates an existing unkeyed `TelemetryException` row onto a private keyed fingerprint
/// in one transaction, creating a zero-count former-fingerprint alias row pointing at it
/// (`TelemetryExceptionRekey.rekey`).
async fn rekey_exception_fingerprint(
    pool: &PgPool,
    project_id: &str,
    primary_entity_id: &str,
    from_fp: &str,
    to_fp: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;

    let locked: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id"::text,
                  "mergedIntoTelemetryExceptionId"::text,
                  "primaryEntityType"
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid
             AND "primaryEntityId" = $2::uuid
             AND "fingerprint" = $3
             AND "deletedAt" IS NULL
             AND "formerFingerprintOfTelemetryExceptionId" IS NULL
           FOR UPDATE"#,
    )
    .bind(project_id)
    .bind(primary_entity_id)
    .bind(from_fp)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((row_id, merged_into_id, primary_entity_type)) = locked else {
        tx.rollback().await?;
        return Ok(false);
    };

    // Refuse if target fingerprint already exists (including soft-deleted rows) for this entity.
    let taken: Option<i32> = sqlx::query_scalar(
        r#"SELECT 1
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid
             AND "primaryEntityId" = $2::uuid
             AND "fingerprint" = $3
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(primary_entity_id)
    .bind(to_fp)
    .fetch_optional(&mut *tx)
    .await?;

    if taken.is_some() {
        tx.rollback().await?;
        return Ok(false);
    }

    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "fingerprint" = $1, "updatedAt" = now()
           WHERE "_id" = $2::uuid"#,
    )
    .bind(clamp_text(to_fp, MAX_FINGERPRINT_LEN))
    .bind(&row_id)
    .execute(&mut *tx)
    .await?;

    let alias_merged_into = merged_into_id.as_deref().unwrap_or(row_id.as_str());
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "projectId", "primaryEntityId", "primaryEntityType",
               "fingerprint", "occuranceCount", "unhandled",
               "isResolved", "isArchived", "version",
               "mergedIntoTelemetryExceptionId",
               "formerFingerprintOfTelemetryExceptionId",
               "mergedAt", "createdByActorType"
           )
           VALUES (
               $1::uuid, $2::uuid, $3,
               $4, 0, false,
               false, false, 0,
               $5::uuid,
               $6::uuid,
               now(), 'System'
           )
           ON CONFLICT ("projectId", "primaryEntityId", "fingerprint") DO NOTHING"#,
    )
    .bind(project_id)
    .bind(primary_entity_id)
    .bind(
        primary_entity_type
            .as_deref()
            .unwrap_or(SERVICE_ENTITY_TYPE),
    )
    .bind(clamp_text(from_fp, MAX_FINGERPRINT_LEN))
    .bind(alias_merged_into)
    .bind(&row_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Resolves group fingerprints for a batch of `(ExceptionItemV3, OccurrenceFingerprints)` rows,
/// mutating each row's `fingerprint` in place so ClickHouse occurrences are written under the
/// resolved issue fingerprint, and returns the matching [`TelemetryExceptionPayload`] list
/// ready for [`save_or_update_telemetry_exceptions_batch`] (Node's
/// `assignRowGroupFingerprints` and `assignPayloadGroupFingerprints`). An occurrence whose
/// exception cannot be known ([`GroupResolution::Unknown`]) is stored under the primary
/// fingerprint a new exception would be made under, and its payload is held, not returned: no
/// exception is made for it on a guess, and a later batch counts it once the read works.
pub async fn resolve_exception_items_in_pg(
    pool: &PgPool,
    items: &mut [(ExceptionItemV3, OccurrenceFingerprints)],
    stored_only: &[Vec<String>],
) -> Vec<TelemetryExceptionPayload> {
    resolve_exception_items_with(
        &ExceptionGroupLookup::of_pool(pool),
        items,
        stored_only,
        Utc::now(),
    )
    .await
}

/// [`resolve_exception_items_in_pg`], read with `lookup`, at `now`.
pub async fn resolve_exception_items_with(
    lookup: &ExceptionGroupLookup,
    items: &mut [(ExceptionItemV3, OccurrenceFingerprints)],
    stored_only: &[Vec<String>],
    now: DateTime<Utc>,
) -> Vec<TelemetryExceptionPayload> {
    if items.is_empty() {
        return Vec::new();
    }
    let candidates: Vec<GroupResolutionCandidate> = items
        .iter()
        .enumerate()
        .map(|(idx, (row, fps))| GroupResolutionCandidate {
            project_id: row.project_id.clone(),
            primary_entity_id: row.primary_entity_id.clone(),
            fingerprints: fps.clone(),
            stored_only_fingerprints: stored_only.get(idx).cloned().unwrap_or_default(),
        })
        .collect();

    let now_ms = now.timestamp_millis();
    let resolutions = resolve_groups(lookup, &candidates, now_ms).await;
    let mut payloads = Vec::with_capacity(items.len());
    let mut to_hold = Vec::new();
    for (((row, _), resolution), candidate) in items.iter_mut().zip(resolutions).zip(candidates) {
        // The second report of one iOS crash (#9923) is filed where its first report's exception
        // is, and counted nowhere: no exception is seen again for it.
        let is_repeat = !row.duplicate_of.is_empty();
        match resolution {
            GroupResolution::Chosen(fingerprint) => {
                row.fingerprint = fingerprint;
                if !is_repeat {
                    payloads.push(TelemetryExceptionPayload::from_exception_item(row));
                }
            }
            GroupResolution::Unknown if is_repeat => {
                row.fingerprint = candidate.fingerprints.primary_fingerprint.clone();
            }
            GroupResolution::Unknown => {
                // Stored at once, under the fingerprint a new exception would be made under,
                // tried after every other: it never takes an exception's place. When the read
                // works again and none exists, its exception is made under that very one.
                row.fingerprint = candidate.fingerprints.primary_fingerprint.clone();
                let mut payload = TelemetryExceptionPayload::from_exception_item(row);
                // Fixed at the time it happened, so a later upsert counts it then.
                payload.occurred_at = Some(clamp_occurrence_time(payload.occurred_at, now));
                to_hold.push((
                    group_fingerprint_key(&candidate),
                    HeldOccurrence {
                        candidate,
                        payload,
                        context: lookup.clone(),
                    },
                ));
            }
        }
    }
    if !to_hold.is_empty() {
        held().lock().hold(to_hold, now_ms);
        try_held_occurrences_later();
    }
    payloads
}

/// Counts held occurrences on the exceptions they belong to, each read and written with the
/// lookup it was held by; one whose exception still cannot be known is held again.
async fn release_held(
    taken: Vec<HeldOccurrence<ExceptionGroupLookup>>,
    now: DateTime<Utc>,
) -> ExceptionBatchUpsertReport {
    let mut report = ExceptionBatchUpsertReport::default();
    let mut by_lookup: Vec<(
        ExceptionGroupLookup,
        Vec<(GroupResolutionCandidate, TelemetryExceptionPayload)>,
    )> = Vec::new();
    for occurrence in taken {
        let HeldOccurrence {
            candidate,
            payload,
            context,
        } = occurrence;
        match by_lookup
            .iter_mut()
            .find(|(lookup, _)| Arc::ptr_eq(&lookup.reader, &context.reader))
        {
            Some((_, occurrences)) => occurrences.push((candidate, payload)),
            None => by_lookup.push((context, vec![(candidate, payload)])),
        }
    }

    let now_ms = now.timestamp_millis();
    for (lookup, occurrences) in by_lookup {
        let candidates: Vec<GroupResolutionCandidate> = occurrences
            .iter()
            .map(|(candidate, _)| candidate.clone())
            .collect();
        let resolutions = resolve_groups(&lookup, &candidates, now_ms).await;
        let mut ready = Vec::with_capacity(occurrences.len());
        let mut again = Vec::new();
        for ((candidate, mut payload), resolution) in occurrences.into_iter().zip(resolutions) {
            match resolution {
                GroupResolution::Chosen(fingerprint) => {
                    payload.fingerprint = fingerprint;
                    ready.push(payload);
                }
                GroupResolution::Unknown => again.push((
                    group_fingerprint_key(&candidate),
                    HeldOccurrence {
                        candidate,
                        payload,
                        context: lookup.clone(),
                    },
                )),
            }
        }
        if !again.is_empty() {
            held().lock().hold(again, now_ms);
            try_held_occurrences_later();
        }
        match upsert_payloads(&lookup.pool, &ready, now).await {
            Ok(counted) => {
                report.upserted_groups += counted.upserted_groups;
                report.regressed_exceptions += counted.regressed_exceptions;
            }
            Err(err) => tracing::warn!(
                count = ready.len(),
                error = %err,
                "Could not count the exception occurrences held while their exceptions could not be read"
            ),
        }
    }
    report
}

/// When the held retry is due, in milliseconds since the epoch: one at a time.
fn held_retry_due_at() -> &'static Mutex<Option<i64>> {
    static DUE: OnceLock<Mutex<Option<i64>>> = OnceLock::new();
    DUE.get_or_init(|| Mutex::new(None))
}

/// Tries the held occurrences again after [`HELD_OCCURRENCE_RETRY_MS`], when no batch has taken
/// them by then (Node's `tryHeldOccurrencesLater`): a process that ingests nothing more does not
/// keep them waiting. One retry at a time, which keeps no process alive.
fn try_held_occurrences_later() {
    if held().lock().is_empty() {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let now_ms = Utc::now().timestamp_millis();
    {
        let mut due = held_retry_due_at().lock();
        // One is due already - unless its runtime stopped before it ran.
        if due.is_some_and(|at| now_ms < at.saturating_add(HELD_OCCURRENCE_RETRY_MS)) {
            return;
        }
        *due = Some(now_ms.saturating_add(HELD_OCCURRENCE_RETRY_MS));
    }
    runtime.spawn(async {
        tokio::time::sleep(Duration::from_millis(
            u64::try_from(HELD_OCCURRENCE_RETRY_MS).unwrap_or(5_000),
        ))
        .await;
        *held_retry_due_at().lock() = None;
        let now = Utc::now();
        let taken = held().lock().take(now.timestamp_millis(), &HashSet::new());
        release_held(taken, now).await;
        try_held_occurrences_later();
    });
}

#[derive(Debug, Clone)]
struct SurvivorTarget {
    survivor_primary_entity_id: String,
    survivor_fingerprint: String,
}

/// The merges of a project, as an occurrence is counted by them: the fingerprint and the entity of
/// the merged exception, then the entity and the fingerprint of the one it belongs to. A merge
/// with an exception that has no fingerprint, which the API makes when it is sent none, is left
/// out: no occurrence is of it.
const MERGED_EXCEPTIONS_SQL: &str = r#"SELECT m."fingerprint",
          m."primaryEntityId"::text,
          s."primaryEntityId"::text,
          s."fingerprint"
   FROM "TelemetryException" m
   JOIN "TelemetryException" s
     ON s."_id" = m."mergedIntoTelemetryExceptionId"
    AND s."deletedAt" IS NULL
   WHERE m."projectId" = $1::uuid
     AND m."mergedIntoTelemetryExceptionId" IS NOT NULL
     AND m."deletedAt" IS NULL
     AND m."fingerprint" <> ''
     AND s."fingerprint" <> ''"#;

type MergedException = (String, String, String, String);

/// The merges of a project: every one, or of a project with more than are read with each batch,
/// those of the batch's `fingerprints`.
async fn read_merged_exceptions(
    pool: &PgPool,
    project_id: &str,
    fingerprints: &HashSet<String>,
) -> Result<Vec<MergedException>, sqlx::Error> {
    let sql = format!("{MERGED_EXCEPTIONS_SQL} LIMIT $2");
    let all: Vec<MergedException> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(MAX_MERGED_ROWS_PER_PROJECT)
        .fetch_all(pool)
        .await?;
    if (all.len() as i64) < MAX_MERGED_ROWS_PER_PROJECT {
        return Ok(all);
    }
    let fingerprints: Vec<&str> = fingerprints.iter().map(String::as_str).collect();
    let sql = format!(r#"{MERGED_EXCEPTIONS_SQL} AND m."fingerprint" = ANY($2::text[])"#);
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(&fingerprints)
        .fetch_all(pool)
        .await
}

async fn expand_with_merged_survivors(
    pool: &PgPool,
    payloads: &[TelemetryExceptionPayload],
) -> Vec<TelemetryExceptionPayload> {
    let mut fps_by_project: HashMap<String, HashSet<String>> = HashMap::new();
    for p in payloads {
        if Uuid::parse_str(&p.project_id).is_ok() && !p.fingerprint.is_empty() {
            fps_by_project
                .entry(p.project_id.clone())
                .or_default()
                .insert(p.fingerprint.clone());
        }
    }

    let mut merged_map: HashMap<(String, String, String), SurvivorTarget> = HashMap::new();

    for (project_id, fp_set) in &fps_by_project {
        let merges = read_merged_exceptions(pool, project_id, fp_set)
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(
                    project_id,
                    error = %err,
                    "The merged exceptions of the project could not be read: this batch counts for the exceptions it holds, not for those they were merged into"
                );
                Vec::new()
            });

        for (fp, primary_entity_id, survivor_entity_id, survivor_fp) in merges {
            merged_map.insert(
                (
                    project_id.to_ascii_lowercase(),
                    primary_entity_id.to_ascii_lowercase(),
                    fp,
                ),
                SurvivorTarget {
                    survivor_primary_entity_id: survivor_entity_id,
                    survivor_fingerprint: survivor_fp,
                },
            );
        }
    }

    let mut out = Vec::with_capacity(payloads.len());
    for p in payloads {
        out.push(p.clone());
        let key = (
            p.project_id.to_ascii_lowercase(),
            p.primary_entity_id.to_ascii_lowercase(),
            p.fingerprint.clone(),
        );
        if let Some(survivor) = merged_map.get(&key) {
            // Mirror Node `withMergedSurvivors`: append a survivor payload carrying
            // counts, timestamps, releases, and `unhandled` while omitting metadata
            // (`message`, `stackTrace`, `exceptionType`, `environment`) so the survivor
            // keeps its own metadata.
            out.push(TelemetryExceptionPayload {
                project_id: p.project_id.clone(),
                primary_entity_id: survivor.survivor_primary_entity_id.clone(),
                primary_entity_type: p.primary_entity_type.clone(),
                fingerprint: survivor.survivor_fingerprint.clone(),
                message: None,
                stack_trace: None,
                exception_type: None,
                release: p.release.clone(),
                environment: None,
                unhandled: p.unhandled,
                occurred_at: p.occurred_at,
                occurrences: p.occurrences,
            });
        }
    }
    out
}

#[derive(Debug, Clone)]
struct AggregatedExceptionRow {
    project_id: String,
    primary_entity_id: String,
    fingerprint: String,
    message: Option<String>,
    stack_trace: Option<String>,
    exception_type: Option<String>,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    occurance_count: i32,
    first_seen_in_release: Option<String>,
    first_release_at: Option<DateTime<Utc>>,
    last_seen_in_release: Option<String>,
    last_release_at: Option<DateTime<Utc>>,
    environment: Option<String>,
    primary_entity_type: String,
    unhandled: bool,
}

fn clamp_occurrence_time(occurred_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
    let Some(ts) = occurred_at else {
        return now;
    };
    if ts > now {
        return now;
    }
    let min_allowed = now - ChronoDuration::days(MAX_OCCURRENCE_AGE_DAYS);
    if ts < min_allowed {
        return now;
    }
    ts
}

fn non_empty_trimmed(val: Option<&str>) -> Option<String> {
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn pick_non_empty(current: &mut Option<String>, incoming: Option<&str>) {
    if current.as_deref().is_some_and(|s| !s.is_empty()) {
        return;
    }
    if let Some(inc) = incoming.filter(|s| !s.is_empty()) {
        *current = Some(inc.to_string());
    }
}

fn clamp_text(s: &str, max_chars: usize) -> String {
    if s.len() <= max_chars {
        return s.to_string();
    }
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => s[..idx].to_string(),
        None => s.to_string(),
    }
}

fn aggregate_payloads(
    payloads: &[TelemetryExceptionPayload],
    now: DateTime<Utc>,
) -> Vec<AggregatedExceptionRow> {
    // BTreeMap yields deterministic lexicographical `(projectId, primaryEntityId, fingerprint)`
    // ordering to acquire PostgreSQL row locks in a global order and prevent AB-BA deadlocks.
    let mut grouped: BTreeMap<(String, String, String), AggregatedExceptionRow> = BTreeMap::new();

    for p in payloads {
        if p.fingerprint.trim().is_empty()
            || Uuid::parse_str(&p.project_id).is_err()
            || Uuid::parse_str(&p.primary_entity_id).is_err()
        {
            continue;
        }
        let fp = clamp_text(&storable_text(p.fingerprint.trim()), MAX_FINGERPRINT_LEN);
        let occurred_at = clamp_occurrence_time(p.occurred_at, now);
        let count = p.occurrences.max(1);
        let release = non_empty_trimmed(p.release.as_deref())
            .map(|r| clamp_text(&storable_text(&r), MAX_RELEASE_OR_ENV_LEN));
        let environment = non_empty_trimmed(p.environment.as_deref())
            .map(|e| clamp_text(&storable_text(&e), MAX_RELEASE_OR_ENV_LEN));
        let entity_type = non_empty_trimmed(p.primary_entity_type.as_deref())
            .map(|t| clamp_text(&storable_text(&t), MAX_PRIMARY_ENTITY_TYPE_LEN))
            .unwrap_or_else(|| SERVICE_ENTITY_TYPE.to_string());
        let cleaned_message = p
            .message
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| storable_text(s).into_owned());
        let cleaned_stack_trace = p
            .stack_trace
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| storable_text(s).into_owned());
        let cleaned_exception_type = p
            .exception_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| storable_text(s).into_owned());

        let key = (
            p.project_id.clone(),
            p.primary_entity_id.clone(),
            fp.clone(),
        );
        match grouped.get_mut(&key) {
            Some(existing) => {
                existing.occurance_count = existing.occurance_count.saturating_add(count);
                existing.unhandled = existing.unhandled || p.unhandled;
                if occurred_at < existing.first_seen_at {
                    existing.first_seen_at = occurred_at;
                }
                if occurred_at > existing.last_seen_at {
                    existing.last_seen_at = occurred_at;
                }
                pick_non_empty(&mut existing.message, cleaned_message.as_deref());
                pick_non_empty(&mut existing.stack_trace, cleaned_stack_trace.as_deref());
                pick_non_empty(
                    &mut existing.exception_type,
                    cleaned_exception_type.as_deref(),
                );
                pick_non_empty(&mut existing.environment, environment.as_deref());

                if let Some(ref rel) = release {
                    if existing
                        .first_release_at
                        .is_none_or(|prev| occurred_at < prev)
                    {
                        existing.first_seen_in_release = Some(rel.clone());
                        existing.first_release_at = Some(occurred_at);
                    }
                    if existing
                        .last_release_at
                        .is_none_or(|prev| occurred_at > prev)
                    {
                        existing.last_seen_in_release = Some(rel.clone());
                        existing.last_release_at = Some(occurred_at);
                    }
                }
            }
            None => {
                let first_rel_at = release.as_ref().map(|_| occurred_at);
                grouped.insert(
                    key,
                    AggregatedExceptionRow {
                        project_id: p.project_id.clone(),
                        primary_entity_id: p.primary_entity_id.clone(),
                        fingerprint: fp,
                        message: cleaned_message,
                        stack_trace: cleaned_stack_trace,
                        exception_type: cleaned_exception_type,
                        first_seen_at: occurred_at,
                        last_seen_at: occurred_at,
                        occurance_count: count,
                        first_seen_in_release: release.clone(),
                        first_release_at: first_rel_at,
                        last_seen_in_release: release,
                        last_release_at: first_rel_at,
                        environment,
                        primary_entity_type: entity_type,
                        unhandled: p.unhandled,
                    },
                );
            }
        }
    }

    grouped.into_values().collect()
}

/// Upserts a batch of exception occurrences into PostgreSQL `"TelemetryException"`
/// (`ExceptionUtil.saveOrUpdateTelemetryExceptionsBatch`), expanding merged rows to
/// their survivors, aggregating per `(projectId, primaryEntityId, fingerprint)`,
/// reopening resolved exceptions that recur (while leaving archived exceptions archived),
/// and recording `"Regressed"` entries in `"TelemetryExceptionActivity"`.
///
/// The occurrences held while their exceptions could not be read go with it (#11027): those of
/// its projects, whose exceptions it reads anyway, and any that have waited
/// [`HELD_OCCURRENCE_RETRY_MS`], each read again and counted on the exception it belongs to.
pub async fn save_or_update_telemetry_exceptions_batch(
    pool: &PgPool,
    payloads: &[TelemetryExceptionPayload],
    now: DateTime<Utc>,
) -> Result<ExceptionBatchUpsertReport, sqlx::Error> {
    let projects: HashSet<String> = payloads
        .iter()
        .map(|payload| payload.project_id.clone())
        .collect();
    let taken = held().lock().take(now.timestamp_millis(), &projects);
    let mut report = if taken.is_empty() {
        ExceptionBatchUpsertReport::default()
    } else {
        release_held(taken, now).await
    };
    let counted = upsert_payloads(pool, payloads, now).await?;
    report.upserted_groups += counted.upserted_groups;
    report.regressed_exceptions += counted.regressed_exceptions;
    Ok(report)
}

/// The batch upsert itself: merged rows expanded to their survivors, aggregated per
/// `(projectId, primaryEntityId, fingerprint)`, upserted, and the regressions recorded.
async fn upsert_payloads(
    pool: &PgPool,
    payloads: &[TelemetryExceptionPayload],
    now: DateTime<Utc>,
) -> Result<ExceptionBatchUpsertReport, sqlx::Error> {
    if payloads.is_empty() {
        return Ok(ExceptionBatchUpsertReport::default());
    }

    let expanded = expand_with_merged_survivors(pool, payloads).await;
    let aggregated = aggregate_payloads(&expanded, now);
    if aggregated.is_empty() {
        return Ok(ExceptionBatchUpsertReport::default());
    }

    let mut report = ExceptionBatchUpsertReport {
        upserted_groups: aggregated.len(),
        regressed_exceptions: 0,
    };

    for chunk in aggregated.chunks(TELEMETRY_EXCEPTION_UPSERT_BATCH_SIZE) {
        let regressed = upsert_aggregated_chunk(pool, chunk).await?;
        if !regressed.is_empty() {
            report.regressed_exceptions += regressed.len();
            record_regressions(pool, &regressed).await;
        }
    }

    Ok(report)
}

#[derive(Debug, Clone)]
struct RegressedRow {
    id: String,
    project_id: String,
    last_seen_in_release: Option<String>,
}

async fn upsert_aggregated_chunk(
    pool: &PgPool,
    chunk: &[AggregatedExceptionRow],
) -> Result<Vec<RegressedRow>, sqlx::Error> {
    match upsert_aggregated_chunk_once(pool, chunk).await {
        Ok(regressed) => Ok(regressed),
        Err(err) if chunk.len() <= 1 || crate::inventory::is_transient_pg_error(&err) => Err(err),
        Err(batch_err) => {
            tracing::warn!(
                rows = chunk.len(),
                error = %batch_err,
                "TelemetryException batch upsert failed; retrying rows individually so one bad row cannot drop siblings"
            );
            let mut regressed = Vec::new();
            for row in chunk {
                match upsert_aggregated_chunk_once(pool, std::slice::from_ref(row)).await {
                    Ok(mut rows) => regressed.append(&mut rows),
                    Err(err) if crate::inventory::is_transient_pg_error(&err) => return Err(err),
                    Err(row_err) => {
                        tracing::error!(
                            project_id = %row.project_id,
                            primary_entity_id = %row.primary_entity_id,
                            fingerprint = %row.fingerprint,
                            error = %row_err,
                            "Skipping TelemetryException row that PostgreSQL refused"
                        );
                    }
                }
            }
            Ok(regressed)
        }
    }
}

async fn upsert_aggregated_chunk_once(
    pool: &PgPool,
    chunk: &[AggregatedExceptionRow],
) -> Result<Vec<RegressedRow>, sqlx::Error> {
    let mut qb: QueryBuilder<sqlx::Postgres> = QueryBuilder::new(
        r#"WITH "upserted" AS (
INSERT INTO "TelemetryException" (
  "projectId", "primaryEntityId", "fingerprint",
  "message", "stackTrace", "exceptionType",
  "firstSeenAt", "lastSeenAt", "occuranceCount",
  "firstSeenInRelease", "lastSeenInRelease", "environment",
  "primaryEntityType", "unhandled",
  "isResolved", "isArchived", "version", "createdByActorType"
)
SELECT
  v."projectId"::uuid,
  v."primaryEntityId"::uuid,
  v."fingerprint",
  v."message",
  v."stackTrace",
  v."exceptionType",
  v."firstSeenAt"::timestamptz,
  v."lastSeenAt"::timestamptz,
  v."occuranceCount"::int,
  v."firstSeenInRelease",
  v."lastSeenInRelease",
  v."environment",
  v."primaryEntityType",
  v."unhandled"::boolean,
  false,
  false,
  0,
  'System'
FROM (VALUES "#,
    );

    let mut sep = qb.separated(", ");
    for row in chunk {
        sep.push("(");
        sep.push_bind_unseparated(&row.project_id);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(&row.primary_entity_id);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(StorableText::new(&row.fingerprint));
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.message.as_deref().map(StorableText::new));
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.stack_trace.as_deref().map(StorableText::new));
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.exception_type.as_deref().map(StorableText::new));
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.first_seen_at);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.last_seen_at);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.occurance_count);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.first_seen_in_release.as_deref().map(StorableText::new));
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.last_seen_in_release.as_deref().map(StorableText::new));
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.environment.as_deref().map(StorableText::new));
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(StorableText::new(&row.primary_entity_type));
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.unhandled);
        sep.push_unseparated(")");
    }

    qb.push(
        r#") AS v(
  "projectId", "primaryEntityId", "fingerprint",
  "message", "stackTrace", "exceptionType",
  "firstSeenAt", "lastSeenAt", "occuranceCount",
  "firstSeenInRelease", "lastSeenInRelease", "environment",
  "primaryEntityType", "unhandled"
)
ON CONFLICT ("projectId", "primaryEntityId", "fingerprint")
DO UPDATE SET
  "occuranceCount" = "TelemetryException"."occuranceCount" + EXCLUDED."occuranceCount",
  "unhandled" = "TelemetryException"."unhandled" OR EXCLUDED."unhandled",
  "lastSeenAt" = GREATEST("TelemetryException"."lastSeenAt", EXCLUDED."lastSeenAt"),
  "firstSeenAt" = LEAST("TelemetryException"."firstSeenAt", EXCLUDED."firstSeenAt"),
  "message" = COALESCE(NULLIF(EXCLUDED."message", ''), "TelemetryException"."message"),
  "stackTrace" = COALESCE(NULLIF(EXCLUDED."stackTrace", ''), "TelemetryException"."stackTrace"),
  "exceptionType" = COALESCE(NULLIF(EXCLUDED."exceptionType", ''), "TelemetryException"."exceptionType"),
  "lastSeenInRelease" = CASE
    WHEN COALESCE(EXCLUDED."lastSeenInRelease", '') = ''
      THEN "TelemetryException"."lastSeenInRelease"
    WHEN COALESCE("TelemetryException"."lastSeenInRelease", '') = ''
      OR "TelemetryException"."lastSeenAt" IS NULL
      OR EXCLUDED."lastSeenAt" >= "TelemetryException"."lastSeenAt"
      THEN EXCLUDED."lastSeenInRelease"
    ELSE "TelemetryException"."lastSeenInRelease"
  END,
  "environment" = COALESCE(NULLIF(EXCLUDED."environment", ''), "TelemetryException"."environment"),
  "primaryEntityType" = COALESCE("TelemetryException"."primaryEntityType", EXCLUDED."primaryEntityType"),
  "regressedAt" = CASE
    WHEN "TelemetryException"."isResolved" AND (
      (
        "TelemetryException"."markedAsResolvedAt" IS NULL
        OR EXCLUDED."lastSeenAt" > "TelemetryException"."markedAsResolvedAt"
      )
      AND (
        COALESCE("TelemetryException"."resolvedInReleaseAfter", '') = ''
        OR (
          COALESCE(EXCLUDED."lastSeenInRelease", '') <> ''
          AND EXCLUDED."lastSeenInRelease" <> "TelemetryException"."resolvedInReleaseAfter"
        )
      )
    )
      THEN now()
    ELSE "TelemetryException"."regressedAt"
  END,
  "markedAsResolvedByUserId" = CASE
    WHEN "TelemetryException"."isResolved" AND NOT (
      (
        "TelemetryException"."markedAsResolvedAt" IS NULL
        OR EXCLUDED."lastSeenAt" > "TelemetryException"."markedAsResolvedAt"
      )
      AND (
        COALESCE("TelemetryException"."resolvedInReleaseAfter", '') = ''
        OR (
          COALESCE(EXCLUDED."lastSeenInRelease", '') <> ''
          AND EXCLUDED."lastSeenInRelease" <> "TelemetryException"."resolvedInReleaseAfter"
        )
      )
    ) THEN "TelemetryException"."markedAsResolvedByUserId"
    ELSE NULL
  END,
  "markedAsResolvedAt" = CASE
    WHEN "TelemetryException"."isResolved" AND NOT (
      (
        "TelemetryException"."markedAsResolvedAt" IS NULL
        OR EXCLUDED."lastSeenAt" > "TelemetryException"."markedAsResolvedAt"
      )
      AND (
        COALESCE("TelemetryException"."resolvedInReleaseAfter", '') = ''
        OR (
          COALESCE(EXCLUDED."lastSeenInRelease", '') <> ''
          AND EXCLUDED."lastSeenInRelease" <> "TelemetryException"."resolvedInReleaseAfter"
        )
      )
    ) THEN "TelemetryException"."markedAsResolvedAt"
    ELSE NULL
  END,
  "resolvedInReleaseAfter" = CASE
    WHEN "TelemetryException"."isResolved" AND NOT (
      (
        "TelemetryException"."markedAsResolvedAt" IS NULL
        OR EXCLUDED."lastSeenAt" > "TelemetryException"."markedAsResolvedAt"
      )
      AND (
        COALESCE("TelemetryException"."resolvedInReleaseAfter", '') = ''
        OR (
          COALESCE(EXCLUDED."lastSeenInRelease", '') <> ''
          AND EXCLUDED."lastSeenInRelease" <> "TelemetryException"."resolvedInReleaseAfter"
        )
      )
    ) THEN "TelemetryException"."resolvedInReleaseAfter"
    ELSE NULL
  END,
  "isResolved" = (
    "TelemetryException"."isResolved" AND NOT (
      (
        "TelemetryException"."markedAsResolvedAt" IS NULL
        OR EXCLUDED."lastSeenAt" > "TelemetryException"."markedAsResolvedAt"
      )
      AND (
        COALESCE("TelemetryException"."resolvedInReleaseAfter", '') = ''
        OR (
          COALESCE(EXCLUDED."lastSeenInRelease", '') <> ''
          AND EXCLUDED."lastSeenInRelease" <> "TelemetryException"."resolvedInReleaseAfter"
        )
      )
    )
  ),
  "updatedAt" = now()
RETURNING "_id", "projectId", "regressedAt", "lastSeenInRelease"
)
SELECT "_id"::text AS "id", "projectId"::text AS "projectId", "lastSeenInRelease"
FROM "upserted"
WHERE "regressedAt" = now()"#,
    );

    let rows: Vec<(String, String, Option<String>)> = qb.build_query_as().fetch_all(pool).await?;

    Ok(rows
        .into_iter()
        .map(|(id, project_id, last_seen_in_release)| RegressedRow {
            id,
            project_id,
            last_seen_in_release,
        })
        .collect())
}

async fn record_regressions(pool: &PgPool, regressed: &[RegressedRow]) {
    for row in regressed {
        if Uuid::parse_str(&row.id).is_err() || Uuid::parse_str(&row.project_id).is_err() {
            continue;
        }
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "TelemetryExceptionActivity" (
                   "projectId", "telemetryExceptionId", "activityType",
                   "release", "version", "isAssigneeNotified", "createdByActorType"
               )
               VALUES ($1::uuid, $2::uuid, 'Regressed', $3, 1, true, 'System')"#,
        )
        .bind(&row.project_id)
        .bind(&row.id)
        .bind(&row.last_seen_in_release)
        .execute(pool)
        .await
        {
            tracing::warn!(
                telemetry_exception_id = %row.id,
                error = %err,
                "Failed to record Regressed TelemetryExceptionActivity"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exception::{compute_occurrence_fingerprints, ExceptionContent};

    #[test]
    fn group_resolution_state_evict_oldest_and_split_pair_of_behave_as_expected() {
        let mut state = GroupResolutionState::default();
        for idx in 0..5 {
            state.remember(
                format!("k-{idx}"),
                KnownGroup {
                    exists: true,
                    moved_to: None,
                    created_at_ms: None,
                    merged_into: None,
                },
                idx,
            );
        }
        state.evict_oldest(2);
        assert_eq!(state.existing.len(), 3);
        assert!(!state.existing.contains_key("k-0"));
        assert!(!state.existing.contains_key("k-1"));
        assert!(state.existing.contains_key("k-2"));
        // Evicting more than present stops cleanly
        state.evict_oldest(10);
        assert!(state.existing.is_empty());

        let candidate = GroupResolutionCandidate {
            project_id: "proj-1".to_string(),
            primary_entity_id: "svc-1".to_string(),
            fingerprints: compute_occurrence_fingerprints(
                "proj-1",
                "svc-1",
                &ExceptionContent {
                    exception_type: "Error".to_string(),
                    message: "boom".to_string(),
                    stack_trace: String::new(),
                },
                None,
                "secret",
            ),
            stored_only_fingerprints: vec!["fp-new".to_string()],
        };
        let known = HashMap::from([(
            known_key("proj-1", "fp-old"),
            KnownGroup {
                exists: true,
                moved_to: Some("fp-survivor".to_string()),
                created_at_ms: None,
                merged_into: None,
            },
        )]);
        let pair = split_pair_of(
            &candidate,
            &["fp-old".to_string(), "fp-new".to_string()],
            "fp-new",
            &known,
        );
        assert_eq!(
            pair,
            Some((
                "proj-1".to_string(),
                "svc-1".to_string(),
                "fp-new".to_string(),
                "fp-survivor".to_string(),
            ))
        );
        // When found is not in stored_only_fingerprints, returns None
        assert_eq!(
            split_pair_of(&candidate, &["fp-old".to_string()], "fp-old", &known),
            None
        );
    }
}
