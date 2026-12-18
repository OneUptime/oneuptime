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
use crate::otlp_codec::ExceptionItemV3;
use crate::service_resolution::SERVICE_ENTITY_TYPE;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, QueryBuilder};
use std::collections::{BTreeMap, HashMap, HashSet};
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
        let occurred_at = if row.time_unix_nano > 0 {
            DateTime::from_timestamp_nanos(row.time_unix_nano as i64)
        } else {
            Utc::now()
        };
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
    /// Optional stored-text-only fingerprints (e.g. from log scrubbing) that should be
    /// tried first and recorded in `splitFromTelemetryExceptionId` if an un-scrubbed group
    /// also exists.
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

#[derive(Debug, Clone)]
struct ExistingGroupInfo {
    moved_to: Option<String>,
    created_at: DateTime<Utc>,
    merged_into: Option<String>,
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

/// Resolves canonical group fingerprints for a batch of exception occurrences against
/// PostgreSQL `"TelemetryException"` (`ExceptionUtil.resolveGroups`):
/// - Walks `[...stored_only_fingerprints, ...candidates]` in priority order.
/// - Follows `formerFingerprintOfTelemetryExceptionId -> movedTo` aliases.
/// - Performs live rekeying (`unkeyed -> keyed`) when scrubbing hid preimage.
/// - Records `splitFromTelemetryExceptionId` when both a stored-only and pre-scrub group exist.
/// - Falls back to `primary_fingerprint` (`v4` / `kv4`) when no prior group exists or on
///   invalid project UUID / transient DB lookup failure.
pub async fn resolve_group_fingerprints_in_pg(
    pool: &PgPool,
    candidates: &[GroupResolutionCandidate],
) -> Vec<String> {
    if candidates.is_empty() {
        return Vec::new();
    }

    // Group all candidate fingerprints by valid project UUID.
    let mut fps_by_project: HashMap<String, HashSet<String>> = HashMap::new();
    for cand in candidates {
        if Uuid::parse_str(&cand.project_id).is_err() {
            continue;
        }
        let entry = fps_by_project.entry(cand.project_id.clone()).or_default();
        for fp in &cand.stored_only_fingerprints {
            if !fp.is_empty() {
                entry.insert(fp.clone());
            }
        }
        for fp in &cand.fingerprints.candidates {
            if !fp.is_empty() {
                entry.insert(fp.clone());
            }
        }
    }

    let mut known: HashMap<(String, String), ExistingGroupInfo> = HashMap::new();
    let mut lookup_ok_projects: HashSet<String> = HashSet::new();

    for (project_id, fp_set) in &fps_by_project {
        if fp_set.is_empty() {
            lookup_ok_projects.insert(project_id.clone());
            continue;
        }
        let fp_vec: Vec<String> = fp_set.iter().cloned().collect();
        match sqlx::query_as::<_, (String, Option<String>, DateTime<Utc>, Option<String>)>(
            GROUP_FINGERPRINT_LOOKUP_SQL,
        )
        .bind(project_id)
        .bind(&fp_vec)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                lookup_ok_projects.insert(project_id.clone());
                for (fp, moved_to, created_at, merged_into) in rows {
                    known.insert(
                        (project_id.clone(), fp),
                        ExistingGroupInfo {
                            moved_to,
                            created_at,
                            merged_into,
                        },
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    project_id,
                    error = %err,
                    "TelemetryException group fingerprint lookup failed; falling back to primary fingerprint"
                );
            }
        }
    }

    let mut resolved = Vec::with_capacity(candidates.len());
    let mut split_pairs: Vec<(String, String, String, String)> = Vec::new();
    let mut rekeys_done: HashMap<(String, String, String), String> = HashMap::new();

    for cand in candidates {
        if !lookup_ok_projects.contains(&cand.project_id) {
            resolved.push(cand.fingerprints.primary_fingerprint.clone());
            continue;
        }

        let mut try_order: Vec<&str> = Vec::with_capacity(
            cand.stored_only_fingerprints.len() + cand.fingerprints.candidates.len(),
        );
        for fp in &cand.stored_only_fingerprints {
            if !fp.is_empty() && !try_order.contains(&fp.as_str()) {
                try_order.push(fp.as_str());
            }
        }
        for fp in &cand.fingerprints.candidates {
            if !fp.is_empty() && !try_order.contains(&fp.as_str()) {
                try_order.push(fp.as_str());
            }
        }

        let mut chosen: Option<String> = None;
        for &fp in &try_order {
            let key = (cand.project_id.clone(), fp.to_string());
            let Some(info) = known.get(&key).cloned() else {
                continue;
            };

            // If a stored-only fingerprint matched, check if a pre-scrub fingerprint also exists
            // and record the split link (`splitFromTelemetryExceptionId`).
            if cand.stored_only_fingerprints.iter().any(|s| s == fp) {
                for arrived_fp in &cand.fingerprints.candidates {
                    if arrived_fp == fp {
                        continue;
                    }
                    if let Some(arrived_info) =
                        known.get(&(cand.project_id.clone(), arrived_fp.clone()))
                    {
                        let target_fp = arrived_info
                            .moved_to
                            .clone()
                            .unwrap_or_else(|| arrived_fp.clone());
                        if target_fp != fp {
                            split_pairs.push((
                                cand.project_id.clone(),
                                cand.primary_entity_id.clone(),
                                fp.to_string(),
                                target_fp,
                            ));
                        }
                        break;
                    }
                }
            }

            // Follow former-fingerprint redirect if this fingerprint was rekeyed previously.
            if let Some(moved_to) = info.moved_to {
                if !moved_to.is_empty() {
                    chosen = Some(moved_to);
                    break;
                }
            }

            // Perform live rekey migration if this unkeyed fingerprint now requires a keyed hash.
            if let Some(target_keyed) = cand.fingerprints.rekeys.get(fp) {
                if target_keyed != fp && Uuid::parse_str(&cand.primary_entity_id).is_ok() {
                    let rekey_cache_key = (
                        cand.project_id.clone(),
                        cand.primary_entity_id.clone(),
                        fp.to_string(),
                    );
                    if let Some(already_to) = rekeys_done.get(&rekey_cache_key) {
                        chosen = Some(already_to.clone());
                        break;
                    }
                    match rekey_exception_fingerprint(
                        pool,
                        &cand.project_id,
                        &cand.primary_entity_id,
                        fp,
                        target_keyed,
                    )
                    .await
                    {
                        Ok(true) => {
                            rekeys_done.insert(rekey_cache_key, target_keyed.clone());
                            known.insert(
                                (cand.project_id.clone(), fp.to_string()),
                                ExistingGroupInfo {
                                    moved_to: Some(target_keyed.clone()),
                                    created_at: info.created_at,
                                    merged_into: info.merged_into.clone(),
                                },
                            );
                            known.insert(
                                (cand.project_id.clone(), target_keyed.clone()),
                                ExistingGroupInfo {
                                    moved_to: None,
                                    created_at: info.created_at,
                                    merged_into: info.merged_into,
                                },
                            );
                            chosen = Some(target_keyed.clone());
                            break;
                        }
                        Ok(false) => {}
                        Err(err) => {
                            tracing::warn!(
                                project_id = %cand.project_id,
                                error = %err,
                                "TelemetryException live rekey failed; keeping matched fingerprint"
                            );
                        }
                    }
                }
            }

            chosen = Some(fp.to_string());
            break;
        }

        let final_fp = chosen.unwrap_or_else(|| {
            let primary = cand.fingerprints.primary_fingerprint.clone();
            // Register newly chosen primary so subsequent occurrences in the same batch see it.
            known
                .entry((cand.project_id.clone(), primary.clone()))
                .or_insert(ExistingGroupInfo {
                    moved_to: None,
                    created_at: Utc::now(),
                    merged_into: None,
                });
            primary
        });
        resolved.push(final_fp);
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
            .execute(pool)
            .await
        {
            tracing::debug!(error = %err, "Failed to record splitFromTelemetryExceptionId");
        }
    }

    resolved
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
/// ready for [`save_or_update_telemetry_exceptions_batch`].
pub async fn resolve_exception_items_in_pg(
    pool: &PgPool,
    items: &mut [(ExceptionItemV3, OccurrenceFingerprints)],
    stored_only: &[Vec<String>],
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

    let resolved = resolve_group_fingerprints_in_pg(pool, &candidates).await;
    let mut payloads = Vec::with_capacity(items.len());
    for ((row, _), fp) in items.iter_mut().zip(resolved) {
        row.fingerprint = fp;
        payloads.push(TelemetryExceptionPayload::from_exception_item(row));
    }
    payloads
}

#[derive(Debug, Clone)]
struct SurvivorTarget {
    survivor_primary_entity_id: String,
    survivor_fingerprint: String,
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
        let rows: Result<Vec<(String, String, String, String)>, sqlx::Error> = sqlx::query_as(
            r#"SELECT m."fingerprint",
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
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(MAX_MERGED_ROWS_PER_PROJECT)
        .fetch_all(pool)
        .await;

        let effective_rows = match rows {
            Ok(list) if (list.len() as i64) >= MAX_MERGED_ROWS_PER_PROJECT => {
                // Project has > 5000 merged exceptions: narrow query to incoming fingerprints.
                let fp_vec: Vec<String> = fp_set.iter().cloned().collect();
                sqlx::query_as::<_, (String, String, String, String)>(
                    r#"SELECT m."fingerprint",
                              m."primaryEntityId"::text,
                              s."primaryEntityId"::text,
                              s."fingerprint"
                       FROM "TelemetryException" m
                       JOIN "TelemetryException" s
                         ON s."_id" = m."mergedIntoTelemetryExceptionId"
                        AND s."deletedAt" IS NULL
                       WHERE m."projectId" = $1::uuid
                         AND m."mergedIntoTelemetryExceptionId" IS NOT NULL
                         AND m."fingerprint" = ANY($2::text[])
                         AND m."deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(&fp_vec)
                .fetch_all(pool)
                .await
                .unwrap_or_default()
            }
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(
                    project_id,
                    error = %err,
                    "Failed to resolve merged TelemetryException survivors"
                );
                Vec::new()
            }
        };

        for (fp, primary_entity_id, survivor_entity_id, survivor_fp) in effective_rows {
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
        let fp = clamp_text(p.fingerprint.trim(), MAX_FINGERPRINT_LEN);
        let occurred_at = clamp_occurrence_time(p.occurred_at, now);
        let count = p.occurrences.max(1);
        let release =
            non_empty_trimmed(p.release.as_deref()).map(|r| clamp_text(&r, MAX_RELEASE_OR_ENV_LEN));
        let environment = non_empty_trimmed(p.environment.as_deref())
            .map(|e| clamp_text(&e, MAX_RELEASE_OR_ENV_LEN));
        let entity_type = non_empty_trimmed(p.primary_entity_type.as_deref())
            .map(|t| clamp_text(&t, MAX_PRIMARY_ENTITY_TYPE_LEN))
            .unwrap_or_else(|| SERVICE_ENTITY_TYPE.to_string());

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
                pick_non_empty(&mut existing.message, p.message.as_deref());
                pick_non_empty(&mut existing.stack_trace, p.stack_trace.as_deref());
                pick_non_empty(&mut existing.exception_type, p.exception_type.as_deref());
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
                        message: p
                            .message
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string),
                        stack_trace: p
                            .stack_trace
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string),
                        exception_type: p
                            .exception_type
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string),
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
pub async fn save_or_update_telemetry_exceptions_batch(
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
        sep.push_bind_unseparated(&row.fingerprint);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(&row.message);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(&row.stack_trace);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(&row.exception_type);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.first_seen_at);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.last_seen_at);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(row.occurance_count);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(&row.first_seen_in_release);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(&row.last_seen_in_release);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(&row.environment);
        sep.push_unseparated(", ");
        sep.push_bind_unseparated(&row.primary_entity_type);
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
