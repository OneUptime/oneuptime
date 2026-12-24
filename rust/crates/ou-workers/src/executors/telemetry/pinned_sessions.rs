//! Pinned session replay materialization, reconciliation, and offloaded blob
//! retention cleanup (`Rum:MaterializePinnedSessions`, `Rum:ReconcilePinnedCopies`,
//! and expired blob cleanup in `Rum:EnforceProductAnalyticsRetention`).
//!
//! Matches Node's `MaterializePinnedSessions.ts` parity:
//! - Erasure outranks pinning: fail-closed `is_session_erased` checks run BOTH
//!   before and after every ClickHouse `INSERT INTO ... SELECT` so GDPR/CCPA
//!   erased recordings can NEVER be resurrected into fresh parts (`#16363`).
//! - Lapsed pins are explicitly reverted and removed even when their pinned
//!   copies already fell behind `retentionDate >= now()`.
//! - Ordinary retention is derived from remaining non-pinned chunks (falling
//!   back to `now() - 1 day` when none remain), and `replay:pin:reverted:<p>:<s>`
//!   prevents duplicate hourly mutations while async ClickHouse deletes run.
//! - Orphaned pins with no retained header or chunks are pruned automatically.
//! - Per-pin errors are isolated and reported via `CronRunReport::partial`.
//! - Expired offloaded `session-replay/{project}/{session}/...` blobs are
//!   deleted when their ClickHouse retention elapses and no active pin remains
//!   (`#16364`).

use super::product_analytics_and_rum::{
    clickhouse_ddl_client_and_settings, is_session_erased, replay_notes,
};
use super::*;
use crate::cron::HandlerError;
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::support::{
    decode_session_replay_blob_segment, delete_session_replay_blobs, failed, ExecutorDeps,
};
use crate::rotation::{order_for_rotation, read_cursor, RotationRun};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_blob::BlobError;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

/// Maximum unmaterialized pins processed per `Rum:MaterializePinnedSessions` run
/// (Node's `MAX_PINS_PER_RUN`).
const MAX_PINS_PER_RUN: i64 = 100;

/// The job that asks whether each session with a pinned copy is still pinned.
const RECONCILE_PINNED_COPIES_JOB: &str = "Rum:ReconcilePinnedCopies";

/// The sessions whose pins are read at a time.
const PINS_READ_AT_ONCE: usize = 500;

/// How long `replay:pin:reverted:<projectId>:<sessionId>` is kept (24 hours,
/// matching Node's `REVERTED_PIN_MARKER_TTL_SECONDS`).
const REVERTED_PIN_MARKER_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Batch size for ClickHouse/Postgres liveness lookups during blob retention sweep.
const BLOB_RETENTION_BATCH_SIZE: usize = 500;

pub(super) const CHUNK_COPY_COLS: &str = "projectId, sessionId, tabId, chunkIndex, version, \
    rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
    chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
    eventCount, hasFullSnapshot, isFinal, isPinnedCopy, snapshotPartIndex, \
    snapshotPartTotal, recorderKind, payloadEncoding, schemaVersion, payload, \
    payloadBytes, errorCount, rageClickCount, deadClickCount, errorClickCount, \
    refreshRageCount, routeCount, clickCount, customEventCount, customSignalCount, \
    customSignalFrustrationCount, url, routes, customSignalNames, retentionDate, _id, createdAt";

pub(super) const SESSION_COPY_COLS: &str =
    "projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
    startTime, sessionId, version, isFinalized, sealedReason, endTime, clientReportedStartTime, \
    durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, payloadBytes, \
    viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, activeMs, errorCount, \
    rageClickCount, deadClickCount, errorClickCount, refreshRageCount, pageCount, clickCount, \
    customEventCount, customSignalCount, customSignalFrustrationCount, hasError, triggerReason, \
    samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, browserName, \
    browserVersion, osName, deviceType, maskingMode, consentState, recorderKind, recorderVersion, \
    rrwebVersion, appVersion, countryCode, identifiedUserKey, identifiedUserLabel, \
    identifiedUserTraits, visitorId, tags, traceIds, exceptionFingerprints, fidelityNotices, \
    fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, isPinnedCopy, \
    attributes, entityKeys, retentionDate, _id, createdAt";

/// Key suppressing duplicate hourly reverts while an async ClickHouse
/// `ALTER DELETE` mutation is still in flight (`getRevertedPinMarkerKey`).
pub(super) fn reverted_pin_marker_key(project_id: &str, session_id: &str) -> String {
    format!("replay:pin:reverted:{project_id}:{session_id}")
}

/// Best-effort set of the 24h revert marker (`markSessionReverted`).
pub(super) async fn mark_session_reverted(deps: &ExecutorDeps, project_id: &str, session_id: &str) {
    let key = reverted_pin_marker_key(project_id, session_id);
    let set = replay_notes(deps)
        .set(&key, "1".to_string(), REVERTED_PIN_MARKER_TTL)
        .await;
    if let Err(err) = set {
        tracing::warn!(
            project_id,
            session = session_id,
            "Rum:ReconcilePinnedCopies: could not record revert marker: {err}"
        );
    }
}

/// Best-effort check of the 24h revert marker (`wasSessionRecentlyReverted`).
pub(super) async fn was_session_recently_reverted(
    deps: &ExecutorDeps,
    project_id: &str,
    session_id: &str,
) -> bool {
    let key = reverted_pin_marker_key(project_id, session_id);
    matches!(replay_notes(deps).get(&key).await, Ok(Some(_)))
}

async fn delete_pin_row(pool: &sqlx::PgPool, pin_id: Uuid) -> Result<(), String> {
    sqlx::query(r#"DELETE FROM "RumSessionPin" WHERE "_id" = $1"#)
        .bind(pin_id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// ClickHouse target context shared across pinned-session operations.
struct PinnedChContext<'a> {
    ch: &'a ClickHouseClient,
    ddl_ch: &'a ClickHouseClient,
    ddl_settings: &'a QuerySettings,
    db: &'a str,
    cluster_clause: &'a str,
}

/// Identifies a single RUM session targeted for pin materialization, top-up, or revert.
struct PinnedSessionTarget<'a> {
    project_id: Uuid,
    app_id: Uuid,
    session_id: &'a str,
}

fn pinned_query_settings(max_execution_time_secs: u32) -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(max_execution_time_secs),
        ..QuerySettings::default()
    }
}

/// Submits full-session `ALTER TABLE ... DELETE` mutations on both replay tables
/// (no `isPinnedCopy` filter) when an erasure tombstone appears mid-copy.
async fn delete_erased_session_rows(
    ch_ctx: &PinnedChContext<'_>,
    project_id: &str,
    session_id: &str,
) -> Result<(), String> {
    for local_table in ["RumSessionChunkV1Local", "RumSessionV1Local"] {
        let mut stmt = Statement::from_sql("ALTER TABLE ");
        stmt.push_identifier(ch_ctx.db);
        stmt.push_sql(&format!(
            ".{local_table}{} DELETE WHERE projectId = ",
            ch_ctx.cluster_clause
        ));
        stmt.push_param(ChParamType::String, project_id);
        stmt.push_sql(" AND sessionId = ");
        stmt.push_param(ChParamType::String, session_id);
        ch_ctx
            .ddl_ch
            .execute_statement(&stmt, ch_ctx.ddl_settings)
            .await
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// Deletes ONLY `isPinnedCopy = true` rows on both replay `*Local` tables when a
/// pin expires or is removed.
async fn delete_pinned_copies_only(
    ch_ctx: &PinnedChContext<'_>,
    target: &PinnedSessionTarget<'_>,
) -> Result<(), String> {
    let pid_str = target.project_id.to_string();
    let aid_str = target.app_id.to_string();
    for local_table in ["RumSessionChunkV1Local", "RumSessionV1Local"] {
        let mut stmt = Statement::from_sql("ALTER TABLE ");
        stmt.push_identifier(ch_ctx.db);
        stmt.push_sql(&format!(
            ".{local_table}{} DELETE WHERE projectId = ",
            ch_ctx.cluster_clause
        ));
        stmt.push_param(ChParamType::String, &pid_str);
        stmt.push_sql(" AND rumApplicationId = ");
        stmt.push_param(ChParamType::String, &aid_str);
        stmt.push_sql(" AND sessionId = ");
        stmt.push_param(ChParamType::String, target.session_id);
        stmt.push_sql(" AND isPinnedCopy = true");
        ch_ctx
            .ddl_ch
            .execute_statement(&stmt, ch_ctx.ddl_settings)
            .await
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

async fn copy_chunks_to_pinned(
    ch_ctx: &PinnedChContext<'_>,
    target: &PinnedSessionTarget<'_>,
    version_ms: u64,
    pinned_retention: &str,
) -> Result<(), String> {
    let pid_str = target.project_id.to_string();
    let aid_str = target.app_id.to_string();
    // Non-colliding aliases (`pinnedVersion`, `pinnedRetentionDate`, `pinnedCopy`)
    // prevent ClickHouse from shadowing physical columns in WHERE/ORDER BY (#12559).
    let mut stmt = Statement::from_sql("INSERT INTO ");
    stmt.push_identifier(ch_ctx.db);
    stmt.push_sql(&format!(
        ".RumSessionChunkV1 ({CHUNK_COPY_COLS}) \
         SELECT projectId, sessionId, tabId, chunkIndex, toUInt64("
    ));
    stmt.push_param(ChParamType::UInt64, version_ms.to_string());
    stmt.push_sql(
        ") AS pinnedVersion, \
         rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
         chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
         eventCount, hasFullSnapshot, isFinal, true AS pinnedCopy, \
         snapshotPartIndex, snapshotPartTotal, recorderKind, payloadEncoding, \
         schemaVersion, payload, payloadBytes, errorCount, rageClickCount, \
         deadClickCount, errorClickCount, refreshRageCount, routeCount, clickCount, \
         customEventCount, customSignalCount, customSignalFrustrationCount, \
         url, routes, customSignalNames, toDateTime(",
    );
    stmt.push_param(ChParamType::String, pinned_retention);
    stmt.push_sql(") AS pinnedRetentionDate, _id, createdAt FROM ");
    stmt.push_identifier(ch_ctx.db);
    stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, &pid_str);
    stmt.push_sql(" AND rumApplicationId = ");
    stmt.push_param(ChParamType::String, &aid_str);
    stmt.push_sql(" AND sessionId = ");
    stmt.push_param(ChParamType::String, target.session_id);
    stmt.push_sql(
        " AND retentionDate >= now() \
         AND isPinnedCopy = false \
         AND (tabId, chunkIndex) GLOBAL NOT IN (SELECT tabId, chunkIndex FROM ",
    );
    stmt.push_identifier(ch_ctx.db);
    stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, &pid_str);
    stmt.push_sql(" AND rumApplicationId = ");
    stmt.push_param(ChParamType::String, &aid_str);
    stmt.push_sql(" AND sessionId = ");
    stmt.push_param(ChParamType::String, target.session_id);
    stmt.push_sql(
        " AND isPinnedCopy = true) \
         ORDER BY tabId ASC, chunkIndex ASC, version DESC \
         LIMIT 1 BY tabId, chunkIndex",
    );
    ch_ctx
        .ch
        .execute_statement(&stmt, &QuerySettings::default())
        .await
        .map_err(|err| err.to_string())?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MaterializePinOutcome {
    Materialized,
    Deferred,
    ErasedRemoved,
    LapsedRemoved,
    EmptyRemoved,
}

#[derive(Debug, Deserialize)]
struct FinalizedCheck {
    fin: u8,
}

#[derive(Debug, Deserialize)]
struct ChunkCnt {
    cnt: u64,
}

struct PendingPin<'a> {
    pin_id: Uuid,
    target: PinnedSessionTarget<'a>,
    expires_at: Option<DateTime<Utc>>,
}

async fn materialize_single_pin(
    deps: &ExecutorDeps,
    ch_ctx: &PinnedChContext<'_>,
    pin: &PendingPin<'_>,
    now: DateTime<Utc>,
) -> Result<MaterializePinOutcome, String> {
    if let Some(exp) = pin.expires_at {
        if exp <= now {
            delete_pin_row(&deps.pool, pin.pin_id).await?;
            return Ok(MaterializePinOutcome::LapsedRemoved);
        }
    }

    let pid_str = pin.target.project_id.to_string();
    let aid_str = pin.target.app_id.to_string();
    // Pre-copy fail-closed GDPR erasure check: never copy an erased recording (#16363).
    if is_session_erased(deps, &pid_str, pin.target.session_id).await? {
        delete_pin_row(&deps.pool, pin.pin_id).await?;
        return Ok(MaterializePinOutcome::ErasedRemoved);
    }

    let settings = pinned_query_settings(15);

    // Check winning header state: missing -> prune orphaned pin; provisional -> defer.
    let mut header_stmt = Statement::from_sql("SELECT toUInt8(isFinalized) AS fin FROM ");
    header_stmt.push_identifier(ch_ctx.db);
    header_stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    header_stmt.push_param(ChParamType::String, &pid_str);
    header_stmt.push_sql(" AND rumApplicationId = ");
    header_stmt.push_param(ChParamType::String, &aid_str);
    header_stmt.push_sql(" AND sessionId = ");
    header_stmt.push_param(ChParamType::String, pin.target.session_id);
    header_stmt.push_sql(" AND retentionDate >= now() ORDER BY version DESC LIMIT 1");
    let header_rows = ch_ctx
        .ch
        .query_statement_rows::<FinalizedCheck>(&header_stmt, &settings)
        .await
        .map_err(|err| err.to_string())?;

    let Some(header) = header_rows.first() else {
        delete_pin_row(&deps.pool, pin.pin_id).await?;
        return Ok(MaterializePinOutcome::EmptyRemoved);
    };
    if header.fin == 0 {
        return Ok(MaterializePinOutcome::Deferred);
    }

    let mut chunk_stmt = Statement::from_sql("SELECT count() AS cnt FROM ");
    chunk_stmt.push_identifier(ch_ctx.db);
    chunk_stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    chunk_stmt.push_param(ChParamType::String, &pid_str);
    chunk_stmt.push_sql(" AND rumApplicationId = ");
    chunk_stmt.push_param(ChParamType::String, &aid_str);
    chunk_stmt.push_sql(" AND sessionId = ");
    chunk_stmt.push_param(ChParamType::String, pin.target.session_id);
    chunk_stmt.push_sql(" AND retentionDate >= now()");
    let chunk_cnt = ch_ctx
        .ch
        .query_statement_rows::<ChunkCnt>(&chunk_stmt, &settings)
        .await
        .map_err(|err| err.to_string())?
        .first()
        .map(|r| r.cnt)
        .unwrap_or(0);
    if chunk_cnt == 0 {
        delete_pin_row(&deps.pool, pin.pin_id).await?;
        return Ok(MaterializePinOutcome::EmptyRemoved);
    }

    let pinned_retention = pin
        .expires_at
        .unwrap_or_else(|| now + ChronoDuration::days(SESSION_REPLAY_PIN_FAR_FUTURE_DAYS))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let pinned_version = Utc::now().timestamp_millis().max(1) as u64;

    copy_chunks_to_pinned(ch_ctx, &pin.target, pinned_version, &pinned_retention).await?;

    let mut copy_header_stmt = Statement::from_sql("INSERT INTO ");
    copy_header_stmt.push_identifier(ch_ctx.db);
    copy_header_stmt.push_sql(&format!(
        ".RumSessionV1 ({SESSION_COPY_COLS}) \
         SELECT projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
                startTime, sessionId, toUInt64("
    ));
    copy_header_stmt.push_param(ChParamType::UInt64, pinned_version.to_string());
    copy_header_stmt.push_sql(
        ") AS pinnedVersion, \
         isFinalized, sealedReason, endTime, clientReportedStartTime, \
         durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, \
         payloadBytes, viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, \
         activeMs, errorCount, rageClickCount, deadClickCount, errorClickCount, \
         refreshRageCount, pageCount, clickCount, customEventCount, customSignalCount, \
         customSignalFrustrationCount, hasError, triggerReason, \
         samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, \
         browserName, browserVersion, osName, deviceType, maskingMode, consentState, \
         recorderKind, recorderVersion, rrwebVersion, appVersion, countryCode, \
         identifiedUserKey, identifiedUserLabel, identifiedUserTraits, visitorId, \
         tags, traceIds, exceptionFingerprints, fidelityNotices, \
         fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, \
         true AS pinnedCopy, attributes, entityKeys, toDateTime(",
    );
    copy_header_stmt.push_param(ChParamType::String, &pinned_retention);
    copy_header_stmt.push_sql(") AS pinnedRetentionDate, _id, createdAt FROM ");
    copy_header_stmt.push_identifier(ch_ctx.db);
    copy_header_stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    copy_header_stmt.push_param(ChParamType::String, &pid_str);
    copy_header_stmt.push_sql(" AND rumApplicationId = ");
    copy_header_stmt.push_param(ChParamType::String, &aid_str);
    copy_header_stmt.push_sql(" AND sessionId = ");
    copy_header_stmt.push_param(ChParamType::String, pin.target.session_id);
    copy_header_stmt.push_sql(" AND retentionDate >= now() ORDER BY version DESC LIMIT 1");
    ch_ctx
        .ch
        .execute_statement(&copy_header_stmt, &QuerySettings::default())
        .await
        .map_err(|err| err.to_string())?;

    // Post-copy fail-closed GDPR erasure re-check: closes the race window where an
    // erasure began after the pre-check and its mutation never saw our fresh parts (#16363).
    if is_session_erased(deps, &pid_str, pin.target.session_id).await? {
        delete_erased_session_rows(ch_ctx, &pid_str, pin.target.session_id).await?;
        if let Some(blob_store) = deps.effective_blob_store()? {
            let _ = delete_session_replay_blobs(
                &blob_store,
                &pid_str,
                &[pin.target.session_id.to_string()],
            )
            .await;
        }
        delete_pin_row(&deps.pool, pin.pin_id).await?;
        return Ok(MaterializePinOutcome::ErasedRemoved);
    }

    sqlx::query(
        r#"UPDATE "RumSessionPin"
           SET "materializedAt" = $2, "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(pin.pin_id)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    Ok(MaterializePinOutcome::Materialized)
}

/// Copies chunks and header rows of unmaterialized `RumSessionPin` rows to far-future
/// retention in ClickHouse (`INSERT INTO ... SELECT ...` with non-colliding aliases
/// and `GLOBAL NOT IN`) BEFORE stamping `materializedAt = NOW()` in PostgreSQL,
/// enforcing fail-closed GDPR erasure checks before and after copying, pruning
/// orphaned/lapsed pins, and reporting per-pin failures via `CronRunReport::partial`.
pub(super) async fn materialize_pinned_sessions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch_base) = deps.clickhouse else {
        return Ok(0);
    };
    let ch = &ch_base.reading_from_primary();
    let (ddl_ch, ddl_settings) =
        clickhouse_ddl_client_and_settings(ch_base, &deps.env).map_err(failed)?;

    type PendingPinRow = (Uuid, Uuid, Uuid, String, Option<DateTime<Utc>>);
    let pins: Vec<PendingPinRow> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "rumApplicationId", "sessionId", "expiresAt"
           FROM "RumSessionPin"
           WHERE "deletedAt" IS NULL
             AND "materializedAt" IS NULL
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(MAX_PINS_PER_RUN)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if pins.is_empty() {
        return Ok(0);
    }

    let db = ch.database();
    let cluster_clause = clickhouse_on_cluster_clause(deps, ch).await;
    let ch_ctx = PinnedChContext {
        ch,
        ddl_ch: &ddl_ch,
        ddl_settings: &ddl_settings,
        db,
        cluster_clause: &cluster_clause,
    };
    let now = Utc::now();
    let mut materialized = 0_u64;
    let mut deferred = 0_u64;
    let mut erased_removed = 0_u64;
    let mut lapsed_removed = 0_u64;
    let mut empty_removed = 0_u64;
    let mut failed_count = 0_u64;
    let mut first_error: Option<String> = None;
    let mut worked = 0_u64;

    for (pin_id, project_id, app_id, session_id, expires_at) in pins {
        if deadline.has_passed() {
            break;
        }
        worked = worked.saturating_add(1);
        let pending = PendingPin {
            pin_id,
            target: PinnedSessionTarget {
                project_id,
                app_id,
                session_id: &session_id,
            },
            expires_at,
        };
        match materialize_single_pin(deps, &ch_ctx, &pending, now).await {
            Ok(MaterializePinOutcome::Materialized) => {
                materialized = materialized.saturating_add(1);
            }
            Ok(MaterializePinOutcome::Deferred) => {
                deferred = deferred.saturating_add(1);
            }
            Ok(MaterializePinOutcome::ErasedRemoved) => {
                erased_removed = erased_removed.saturating_add(1);
            }
            Ok(MaterializePinOutcome::LapsedRemoved) => {
                lapsed_removed = lapsed_removed.saturating_add(1);
            }
            Ok(MaterializePinOutcome::EmptyRemoved) => {
                empty_removed = empty_removed.saturating_add(1);
            }
            Err(err) => {
                failed_count = failed_count.saturating_add(1);
                if first_error.is_none() {
                    first_error = Some(err.clone());
                }
                tracing::error!(
                    pin_id = %pin_id,
                    session = %session_id,
                    "Rum:MaterializePinnedSessions: could not materialize pin: {err}"
                );
            }
        }
    }

    if worked > 0 {
        tracing::info!(
            "Rum:MaterializePinnedSessions: processed {worked} pin(s); materialized {materialized}, \
             deferred {deferred}, removed {erased_removed} erased, {lapsed_removed} lapsed, \
             {empty_removed} empty, {failed_count} failed."
        );
    }

    let done = worked.saturating_sub(failed_count);
    report.partial("pins", failed_count, done, first_error);
    Ok(materialized)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RevertOutcome {
    Reverted,
    Erased,
}

#[derive(Debug, Deserialize)]
struct OrdinaryRetentionRow {
    #[serde(rename = "chunkCount")]
    chunk_count: u64,
    #[serde(rename = "ordinaryRetentionDate")]
    ordinary_retention_date: String,
}

/// Reverts a pinned session's header to the retention its non-pinned chunks
/// still carry (or `now() - 1 day` when none remain), deletes its pinned copies
/// on `*Local` tables, deletes expired offloaded blobs if ordinary retention
/// already elapsed, and records the 24h Valkey revert marker.
///
/// An erased session is NEVER written to ClickHouse (`RevertOutcome::Erased`).
async fn revert_pinned_session(
    deps: &ExecutorDeps,
    ch_ctx: &PinnedChContext<'_>,
    target: &PinnedSessionTarget<'_>,
    now: DateTime<Utc>,
) -> Result<RevertOutcome, String> {
    let pid_str = target.project_id.to_string();
    let aid_str = target.app_id.to_string();
    // Pre-revert fail-closed GDPR erasure check: never resurrect an erased
    // session header into a fresh ClickHouse part (#16363).
    if is_session_erased(deps, &pid_str, target.session_id).await? {
        return Ok(RevertOutcome::Erased);
    }

    // Derive ordinary retention from surviving non-pinned chunks (`buildOrdinaryRetentionStatement`).
    // Alias `ordinaryRetentionDate` (never `retentionDate`) so ClickHouse does not
    // substitute the aggregate into `WHERE retentionDate >= now()` (#12559).
    let mut ordinary_stmt = Statement::from_sql(
        "SELECT count() AS chunkCount, toString(max(retentionDate)) AS ordinaryRetentionDate FROM ",
    );
    ordinary_stmt.push_identifier(ch_ctx.db);
    ordinary_stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    ordinary_stmt.push_param(ChParamType::String, &pid_str);
    ordinary_stmt.push_sql(" AND rumApplicationId = ");
    ordinary_stmt.push_param(ChParamType::String, &aid_str);
    ordinary_stmt.push_sql(" AND sessionId = ");
    ordinary_stmt.push_param(ChParamType::String, target.session_id);
    ordinary_stmt.push_sql(" AND retentionDate >= now() AND isPinnedCopy = false");
    let ordinary_rows = ch_ctx
        .ch
        .query_statement_rows::<OrdinaryRetentionRow>(&ordinary_stmt, &pinned_query_settings(15))
        .await
        .map_err(|err| err.to_string())?;

    let ordinary_chunk_count = ordinary_rows.first().map(|r| r.chunk_count).unwrap_or(0);
    let retention_date_text = if ordinary_chunk_count > 0 {
        ordinary_rows
            .first()
            .map(|r| r.ordinary_retention_date.trim().to_string())
            .filter(|s| !s.is_empty() && !s.starts_with("1970-01-01"))
            .unwrap_or_else(|| {
                (now - ChronoDuration::days(1))
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            })
    } else {
        (now - ChronoDuration::days(1))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    let version_ms = Utc::now().timestamp_millis().max(1) as u64;

    // Copy the winning header regardless of its current retentionDate so even an
    // expired/lapsed pinned session receives a past ordinaryRetentionDate.
    let mut revert_stmt = Statement::from_sql("INSERT INTO ");
    revert_stmt.push_identifier(ch_ctx.db);
    revert_stmt.push_sql(&format!(
        ".RumSessionV1 ({SESSION_COPY_COLS}) \
         SELECT projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
                startTime, sessionId, toUInt64("
    ));
    revert_stmt.push_param(ChParamType::UInt64, version_ms.to_string());
    revert_stmt.push_sql(
        ") AS revertVersion, \
         isFinalized, sealedReason, endTime, clientReportedStartTime, \
         durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, \
         payloadBytes, viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, \
         activeMs, errorCount, rageClickCount, deadClickCount, errorClickCount, \
         refreshRageCount, pageCount, clickCount, customEventCount, customSignalCount, \
         customSignalFrustrationCount, hasError, triggerReason, \
         samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, \
         browserName, browserVersion, osName, deviceType, maskingMode, consentState, \
         recorderKind, recorderVersion, rrwebVersion, appVersion, countryCode, \
         identifiedUserKey, identifiedUserLabel, identifiedUserTraits, visitorId, \
         tags, traceIds, exceptionFingerprints, fidelityNotices, \
         fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, \
         false AS revertPinnedCopy, attributes, entityKeys, toDateTime(",
    );
    revert_stmt.push_param(ChParamType::String, &retention_date_text);
    revert_stmt.push_sql(") AS ordinaryRetentionDate, _id, createdAt FROM ");
    revert_stmt.push_identifier(ch_ctx.db);
    revert_stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    revert_stmt.push_param(ChParamType::String, &pid_str);
    revert_stmt.push_sql(" AND rumApplicationId = ");
    revert_stmt.push_param(ChParamType::String, &aid_str);
    revert_stmt.push_sql(" AND sessionId = ");
    revert_stmt.push_param(ChParamType::String, target.session_id);
    revert_stmt.push_sql(" ORDER BY version DESC LIMIT 1");
    ch_ctx
        .ch
        .execute_statement(&revert_stmt, &QuerySettings::default())
        .await
        .map_err(|err| err.to_string())?;

    // Post-insert fail-closed GDPR erasure re-check: if an erasure began during
    // our INSERT, delete all rows for the session immediately (#16363).
    if is_session_erased(deps, &pid_str, target.session_id).await? {
        delete_erased_session_rows(ch_ctx, &pid_str, target.session_id).await?;
        return Ok(RevertOutcome::Erased);
    }

    delete_pinned_copies_only(ch_ctx, target).await?;

    // If ordinary retention already passed, delete any offloaded blobs for this session (#16364).
    if ordinary_chunk_count == 0 {
        if let Some(blob_store) = deps.effective_blob_store()? {
            let _ = delete_session_replay_blobs(
                &blob_store,
                &pid_str,
                &[target.session_id.to_string()],
            )
            .await;
        }
    }

    mark_session_reverted(deps, &pid_str, target.session_id).await;
    Ok(RevertOutcome::Reverted)
}

#[derive(Debug, Default)]
struct ReconcileCounters {
    unpinned: u64,
    lapsed: u64,
    topped_up: u64,
    skipped_erased: u64,
    failed: u64,
    first_error: Option<String>,
}

impl ReconcileCounters {
    fn record_failure(&mut self, count: u64, err: String) {
        self.failed = self.failed.saturating_add(count);
        if self.first_error.is_none() {
            self.first_error = Some(err);
        }
    }
}

/// Explicitly reconciles pins whose `expiresAt <= now`: their pinned copies carry
/// `retentionDate = expiresAt <= now`, so ClickHouse's `retentionDate >= now()`
/// enumeration would miss them (`reconcileLapsedPins`).
async fn reconcile_lapsed_pins(
    deps: &ExecutorDeps,
    ch_ctx: &PinnedChContext<'_>,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
    counters: &mut ReconcileCounters,
) -> Result<u64, HandlerError> {
    type LapsedPinRow = (Uuid, Uuid, Uuid, String);
    let lapsed_pins: Vec<LapsedPinRow> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "rumApplicationId", "sessionId"
           FROM "RumSessionPin"
           WHERE "deletedAt" IS NULL
             AND "expiresAt" IS NOT NULL
             AND "expiresAt" <= $1
           ORDER BY "_id" ASC"#,
    )
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut worked = 0_u64;
    for (pin_id, project_id, app_id, session_id) in lapsed_pins {
        if deadline.has_passed() {
            break;
        }
        worked = worked.saturating_add(1);
        let target = PinnedSessionTarget {
            project_id,
            app_id,
            session_id: &session_id,
        };
        let step: Result<RevertOutcome, String> = async {
            let outcome = revert_pinned_session(deps, ch_ctx, &target, now).await?;
            delete_pin_row(&deps.pool, pin_id).await?;
            Ok(outcome)
        }
        .await;
        match step {
            Ok(RevertOutcome::Reverted) => {
                counters.lapsed = counters.lapsed.saturating_add(1);
            }
            Ok(RevertOutcome::Erased) => {
                counters.skipped_erased = counters.skipped_erased.saturating_add(1);
            }
            Err(err) => {
                tracing::error!(
                    pin_id = %pin_id,
                    session = %session_id,
                    "Rum:ReconcilePinnedCopies: could not revert lapsed pin: {err}"
                );
                counters.record_failure(1, err);
            }
        }
    }
    Ok(worked)
}

/// A session with a pinned copy, as ClickHouse names it.
#[derive(Debug, Deserialize)]
struct PinnedSessionKey {
    #[serde(rename = "projectId")]
    project_id: String,
    #[serde(rename = "rumApplicationId")]
    rum_application_id: String,
    #[serde(rename = "sessionId")]
    session_id: String,
}

/// A session with a pinned copy.
#[derive(Debug)]
struct PinnedSession {
    project_id: Uuid,
    app_id: Uuid,
    session_id: String,
}

impl PinnedSession {
    /// Where it comes in the order the job goes through them.
    fn key(&self) -> String {
        format!("{}/{}/{}", self.project_id, self.app_id, self.session_id)
    }
}

/// Every session with a pinned copy that is kept.
async fn sessions_with_a_pinned_copy(
    ch: &ClickHouseClient,
) -> Result<Vec<PinnedSession>, HandlerError> {
    let mut stmt = Statement::from_sql("SELECT projectId, rumApplicationId, sessionId FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(
        ".RumSessionV1 WHERE isPinnedCopy = true AND retentionDate >= now() \
         GROUP BY projectId, rumApplicationId, sessionId",
    );
    let rows = ch
        .query_statement_rows::<PinnedSessionKey>(&stmt, &pinned_query_settings(30))
        .await
        .map_err(failed)?;
    Ok(rows
        .into_iter()
        .filter(|row| !row.session_id.is_empty())
        .filter_map(|row| {
            Some(PinnedSession {
                project_id: Uuid::parse_str(row.project_id.trim()).ok()?,
                app_id: Uuid::parse_str(row.rum_application_id.trim()).ok()?,
                session_id: row.session_id,
            })
        })
        .collect())
}

#[derive(Debug, Clone)]
struct LoadedPin {
    id: Uuid,
    expires_at: Option<DateTime<Utc>>,
    materialized_at: Option<DateTime<Utc>>,
}

/// The pins of `sessions`, by [`PinnedSession::key`].
async fn pins_of(
    pool: &sqlx::PgPool,
    sessions: &[(String, PinnedSession)],
) -> Result<HashMap<String, LoadedPin>, sqlx::Error> {
    type PinRow = (
        Uuid,
        Uuid,
        Uuid,
        String,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
    );
    let of = |id: fn(&PinnedSession) -> Uuid| -> Vec<Uuid> {
        sessions.iter().map(|(_, session)| id(session)).collect()
    };
    let session_ids: Vec<&str> = sessions
        .iter()
        .map(|(_, session)| session.session_id.as_str())
        .collect();
    let rows: Vec<PinRow> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "rumApplicationId", "sessionId", "expiresAt", "materializedAt"
           FROM "RumSessionPin"
           WHERE ("projectId", "rumApplicationId", "sessionId")
                 IN (SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::text[]))
             AND "deletedAt" IS NULL"#,
    )
    .bind(of(|session| session.project_id))
    .bind(of(|session| session.app_id))
    .bind(session_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, project_id, app_id, session_id, expires_at, materialized_at)| {
                let session = PinnedSession {
                    project_id,
                    app_id,
                    session_id,
                };
                let pin = LoadedPin {
                    id,
                    expires_at,
                    materialized_at,
                };
                (session.key(), pin)
            },
        )
        .collect())
}

/// What becomes of one session's pinned copy: kept and topped up while it is pinned, taken back
/// to its normal retention once it is not.
async fn reconcile_pinned_session(
    deps: &ExecutorDeps,
    ch_ctx: &PinnedChContext<'_>,
    target: &PinnedSessionTarget<'_>,
    pin: Option<&LoadedPin>,
    now: DateTime<Utc>,
    counters: &mut ReconcileCounters,
) -> Result<(), String> {
    let pid_str = target.project_id.to_string();
    let session_id = target.session_id;
    match pin {
        None => {
            if was_session_recently_reverted(deps, &pid_str, session_id).await {
                return Ok(());
            }
            match revert_pinned_session(deps, ch_ctx, target, now).await? {
                RevertOutcome::Reverted => {
                    counters.unpinned = counters.unpinned.saturating_add(1);
                }
                RevertOutcome::Erased => {
                    counters.skipped_erased = counters.skipped_erased.saturating_add(1);
                }
            }
        }
        Some(pin) if pin.expires_at.is_some_and(|exp| exp <= now) => {
            let outcome = revert_pinned_session(deps, ch_ctx, target, now).await?;
            delete_pin_row(&deps.pool, pin.id).await?;
            match outcome {
                RevertOutcome::Reverted => {
                    counters.lapsed = counters.lapsed.saturating_add(1);
                }
                RevertOutcome::Erased => {
                    counters.skipped_erased = counters.skipped_erased.saturating_add(1);
                }
            }
        }
        Some(pin) if pin.materialized_at.is_none() => {
            // Mid-flight in `Rum:MaterializePinnedSessions`: do not race it.
        }
        Some(pin) => {
            // Pre-topup fail-closed GDPR erasure check (#16363).
            if is_session_erased(deps, &pid_str, session_id).await? {
                counters.skipped_erased = counters.skipped_erased.saturating_add(1);
                return Ok(());
            }
            let pinned_retention = pin
                .expires_at
                .unwrap_or_else(|| now + ChronoDuration::days(SESSION_REPLAY_PIN_FAR_FUTURE_DAYS))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let version_ms = Utc::now().timestamp_millis().max(1) as u64;
            copy_chunks_to_pinned(ch_ctx, target, version_ms, &pinned_retention).await?;
            // Post-topup fail-closed GDPR erasure re-check (#16363).
            if is_session_erased(deps, &pid_str, session_id).await? {
                delete_erased_session_rows(ch_ctx, &pid_str, session_id).await?;
                delete_pin_row(&deps.pool, pin.id).await?;
                counters.skipped_erased = counters.skipped_erased.saturating_add(1);
                return Ok(());
            }
            counters.topped_up = counters.topped_up.saturating_add(1);
        }
    }
    Ok(())
}

/// Reconciles pinned session copies in ClickHouse: explicitly reverts lapsed pins,
/// tops up live materialized pins with late-arriving chunks (guarding with
/// fail-closed `is_session_erased` before and after INSERT), reverts unpinned
/// copies to ordinary retention derived from remaining non-pinned chunks while
/// skipping erased or recently-reverted sessions, and reports partial failures
/// via `CronRunReport::partial` (`#16363`). A run whose time is up is carried on by the next.
pub(super) async fn reconcile_pinned_copies(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch_base) = deps.clickhouse else {
        return Ok(0);
    };
    let ch = &ch_base.reading_from_primary();
    let (ddl_ch, ddl_settings) =
        clickhouse_ddl_client_and_settings(ch_base, &deps.env).map_err(failed)?;
    let db = ch.database();
    let cluster_clause = clickhouse_on_cluster_clause(deps, ch).await;
    let ch_ctx = PinnedChContext {
        ch,
        ddl_ch: &ddl_ch,
        ddl_settings: &ddl_settings,
        db,
        cluster_clause: &cluster_clause,
    };
    let now = Utc::now();
    let mut counters = ReconcileCounters::default();

    // 1. Explicitly reconcile lapsed pins before scanning ClickHouse.
    let lapsed_worked = reconcile_lapsed_pins(deps, &ch_ctx, now, deadline, &mut counters).await?;

    if deadline.has_passed() {
        let done = lapsed_worked.saturating_sub(counters.failed);
        report.partial(
            "pinned sessions",
            counters.failed,
            done,
            counters.first_error,
        );
        return Ok(counters.lapsed);
    }

    // 2. Every session with a pinned copy, from where the last run stopped.
    let place = read_cursor(deps.cache.as_ref(), RECONCILE_PINNED_COPIES_JOB).await;
    let sessions = order_for_rotation(
        sessions_with_a_pinned_copy(ch).await?,
        |session| Some(session.key()),
        place.as_deref(),
    );
    let mut rotation = RotationRun::new(deps.cache.as_ref(), RECONCILE_PINNED_COPIES_JOB);
    let mut total_worked = lapsed_worked;
    'run: for batch in sessions.chunks(PINS_READ_AT_ONCE) {
        let pins = match pins_of(&deps.pool, batch).await {
            Ok(pins) => pins,
            Err(err) => {
                // Never treat a Postgres error as "all sessions unpinned": their pinned copies
                // stay as they are, and the next run looks at them again.
                let msg = format!("could not load the pins of {} sessions: {err}", batch.len());
                tracing::error!("Rum:ReconcilePinnedCopies: {msg}");
                let count = u64::try_from(batch.len()).unwrap_or(1);
                counters.record_failure(count, msg);
                total_worked = total_worked.saturating_add(count);
                continue;
            }
        };
        for (key, session) in batch {
            if !rotation.begin(key, deadline).await {
                break 'run;
            }
            total_worked = total_worked.saturating_add(1);
            let target = PinnedSessionTarget {
                project_id: session.project_id,
                app_id: session.app_id,
                session_id: &session.session_id,
            };
            let done =
                reconcile_pinned_session(deps, &ch_ctx, &target, pins.get(key), now, &mut counters)
                    .await;
            if let Err(err) = done {
                tracing::error!(
                    project_id = %session.project_id,
                    session = %session.session_id,
                    "Rum:ReconcilePinnedCopies: could not reconcile pinned session: {err}"
                );
                counters.record_failure(1, err);
            }
        }
    }
    rotation.finish(sessions.len());

    let done = total_worked.saturating_sub(counters.failed);
    report.partial(
        "pinned sessions",
        counters.failed,
        done,
        counters.first_error,
    );
    Ok(counters
        .lapsed
        .saturating_add(counters.unpinned)
        .saturating_add(counters.topped_up))
}

#[derive(Debug, Deserialize)]
struct LiveSessionIdRow {
    #[serde(rename = "sessionId")]
    session_id: String,
}

/// Deletes offloaded `session-replay/{projectId}/{sessionId}/...` blobs from
/// `ou-blob` whose ClickHouse session rows (`RumSessionV1` and
/// `RumSessionChunkV1`) have all expired past retention and which have no active
/// `RumSessionPin` in PostgreSQL (`#16364`).
///
/// Instant no-op when no `BlobStore` is configured via `deps.blob_store` or
/// `BLOB_STORE_BACKEND` / `BLOB_STORE_LOCAL_DIR`.
pub(super) async fn cleanup_expired_session_replay_blobs(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(blob_store) = deps.effective_blob_store().map_err(failed)? else {
        return Ok(0);
    };

    let metas = match blob_store.list_prefix("session-replay").await {
        Ok(metas) => metas,
        Err(BlobError::NotFound(_)) => return Ok(0),
        Err(err) => return Err(failed(format!("session replay blob list failed: {err}"))),
    };
    if metas.is_empty() {
        return Ok(0);
    }

    // Group blob keys by decoded (project_id, session_id).
    let mut by_project: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for meta in metas {
        let mut parts = meta.key.split('/');
        let Some("session-replay") = parts.next() else {
            continue;
        };
        let Some(proj_seg) = parts.next() else {
            continue;
        };
        let Some(sess_seg) = parts.next() else {
            continue;
        };
        if parts.next().is_none() {
            continue;
        }
        let project_id = decode_session_replay_blob_segment(proj_seg);
        let session_id = decode_session_replay_blob_segment(sess_seg);
        by_project
            .entry(project_id)
            .or_default()
            .entry(session_id)
            .or_default()
            .push(meta.key);
    }

    let db = ch.database();
    let now = Utc::now();
    let mut deleted = 0_u64;

    for (project_id, sessions) in by_project {
        if deadline.has_passed() {
            break;
        }
        let session_ids: Vec<String> = sessions.keys().cloned().collect();

        for chunk in session_ids.chunks(BLOB_RETENTION_BATCH_SIZE) {
            if deadline.has_passed() {
                break;
            }

            let mut live_sessions: HashSet<String> = HashSet::new();
            let settings = pinned_query_settings(30);
            for table in ["RumSessionV1", "RumSessionChunkV1"] {
                let mut stmt = Statement::from_sql("SELECT DISTINCT sessionId FROM ");
                stmt.push_identifier(db);
                stmt.push_sql(&format!(".{table} WHERE projectId = "));
                stmt.push_param(ChParamType::String, &project_id);
                stmt.push_sql(" AND sessionId IN ");
                stmt.push_text_in_list(chunk, false);
                stmt.push_sql(" AND retentionDate >= now()");
                let rows = ch
                    .query_statement_rows::<LiveSessionIdRow>(&stmt, &settings)
                    .await
                    .map_err(failed)?;
                for row in rows {
                    live_sessions.insert(row.session_id);
                }
            }

            if let Ok(pid_uuid) = Uuid::parse_str(project_id.trim()) {
                let pinned: Vec<String> = sqlx::query_scalar(
                    r#"SELECT "sessionId"
                       FROM "RumSessionPin"
                       WHERE "projectId" = $1
                         AND "sessionId" = ANY($2)
                         AND "deletedAt" IS NULL
                         AND ("expiresAt" IS NULL OR "expiresAt" > $3)"#,
                )
                .bind(pid_uuid)
                .bind(chunk)
                .bind(now)
                .fetch_all(&deps.pool)
                .await
                .map_err(failed)?;
                for sid in pinned {
                    live_sessions.insert(sid);
                }
            }

            for sid in chunk {
                if deadline.has_passed() {
                    break;
                }
                if live_sessions.contains(sid) {
                    continue;
                }
                if let Some(keys) = sessions.get(sid) {
                    for key in keys {
                        match blob_store.delete(key).await {
                            Ok(()) => deleted = deleted.saturating_add(1),
                            Err(BlobError::NotFound(_)) => {}
                            Err(err) => {
                                return Err(failed(format!(
                                    "session replay blob retention delete failed for '{key}': {err}"
                                )));
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(deleted)
}
