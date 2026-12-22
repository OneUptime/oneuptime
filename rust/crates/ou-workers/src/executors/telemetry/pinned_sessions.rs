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

use super::product_analytics_and_rum::is_session_erased;
use super::*;
use crate::cron::HandlerError;
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::support::{
    decode_session_replay_blob_segment, delete_session_replay_blobs, failed, ExecutorDeps,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_blob::BlobError;
use ou_db_ch::ClickHouseClient;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Maximum unmaterialized pins processed per `Rum:MaterializePinnedSessions` run
/// (Node's `MAX_PINS_PER_RUN`).
const MAX_PINS_PER_RUN: i64 = 100;

/// Maximum pinned sessions examined per `Rum:ReconcilePinnedCopies` run
/// (Node's `MAX_PINNED_SESSIONS_PER_RECONCILE`).
const MAX_PINNED_SESSIONS_PER_RECONCILE: i64 = 500;

/// TTL in seconds for `replay:pin:reverted:<projectId>:<sessionId>` (24 hours,
/// matching Node's `REVERTED_PIN_MARKER_TTL_SECONDS`).
const REVERTED_PIN_MARKER_TTL_SECS: i64 = 24 * 60 * 60;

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

/// Valkey key suppressing duplicate hourly reverts while an async ClickHouse
/// `ALTER DELETE` mutation is still in flight (`getRevertedPinMarkerKey`).
pub(super) fn reverted_pin_marker_key(project_id: &str, session_id: &str) -> String {
    format!("replay:pin:reverted:{project_id}:{session_id}")
}

/// Best-effort set of the 24h revert marker (`markSessionReverted`).
async fn mark_session_reverted(deps: &ExecutorDeps, project_id: &str, session_id: &str) {
    let Some(client) = deps
        .valkey
        .as_ref()
        .map(|valkey| valkey.client())
        .filter(|client| fred::interfaces::ClientLike::is_connected(*client))
    else {
        return;
    };
    let key = reverted_pin_marker_key(project_id, session_id);
    let res: Result<Option<String>, _> = fred::interfaces::ClientLike::custom(
        client,
        fred::types::CustomCommand::new_static("SET", fred::types::ClusterHash::FirstKey, false),
        vec![
            key,
            "1".to_string(),
            "EX".to_string(),
            REVERTED_PIN_MARKER_TTL_SECS.to_string(),
        ],
    )
    .await;
    if let Err(err) = res {
        tracing::warn!(
            project_id,
            session_id,
            "Rum:ReconcilePinnedCopies: could not record revert marker: {err}"
        );
    }
}

/// Best-effort check of the 24h revert marker (`wasSessionRecentlyReverted`).
async fn was_session_recently_reverted(
    deps: &ExecutorDeps,
    project_id: &str,
    session_id: &str,
) -> bool {
    let Some(client) = deps
        .valkey
        .as_ref()
        .map(|valkey| valkey.client())
        .filter(|client| fred::interfaces::ClientLike::is_connected(*client))
    else {
        return false;
    };
    let key = reverted_pin_marker_key(project_id, session_id);
    let exists: Result<i64, _> = fred::interfaces::ClientLike::custom(
        client,
        fred::types::CustomCommand::new_static("EXISTS", fred::types::ClusterHash::FirstKey, false),
        vec![key],
    )
    .await;
    matches!(exists, Ok(n) if n > 0)
}

async fn delete_pin_row(pool: &sqlx::PgPool, pin_id: Uuid) -> Result<(), String> {
    sqlx::query(r#"DELETE FROM "RumSessionPin" WHERE "_id" = $1"#)
        .bind(pin_id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Submits full-session `ALTER TABLE ... DELETE` mutations on both replay tables
/// (no `isPinnedCopy` filter) when an erasure tombstone appears mid-copy.
async fn delete_erased_session_rows(
    ch: &ClickHouseClient,
    db: &str,
    cluster_clause: &str,
    pid_esc: &str,
    sid_esc: &str,
) -> Result<(), String> {
    for local_table in ["RumSessionChunkV1Local", "RumSessionV1Local"] {
        let sql = format!(
            "ALTER TABLE {db}.{local_table}{cluster_clause} DELETE \
             WHERE projectId = '{pid_esc}' \
               AND sessionId = '{sid_esc}'"
        );
        ch.execute(&sql).await.map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// Deletes ONLY `isPinnedCopy = true` rows on both replay `*Local` tables when a
/// pin expires or is removed.
async fn delete_pinned_copies_only(
    ch: &ClickHouseClient,
    db: &str,
    cluster_clause: &str,
    pid_esc: &str,
    aid_esc: &str,
    sid_esc: &str,
) -> Result<(), String> {
    for local_table in ["RumSessionChunkV1Local", "RumSessionV1Local"] {
        let sql = format!(
            "ALTER TABLE {db}.{local_table}{cluster_clause} DELETE \
             WHERE projectId = '{pid_esc}' \
               AND rumApplicationId = '{aid_esc}' \
               AND sessionId = '{sid_esc}' \
               AND isPinnedCopy = true"
        );
        ch.execute(&sql).await.map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn copy_chunks_to_pinned(
    ch: &ClickHouseClient,
    db: &str,
    pid_esc: &str,
    aid_esc: &str,
    sid_esc: &str,
    version_ms: u64,
    pinned_retention: &str,
) -> Result<(), String> {
    // Non-colliding aliases (`pinnedVersion`, `pinnedRetentionDate`, `pinnedCopy`)
    // prevent ClickHouse from shadowing physical columns in WHERE/ORDER BY (#12559).
    let sql = format!(
        "INSERT INTO {db}.RumSessionChunkV1 ({CHUNK_COPY_COLS}) \
         SELECT projectId, sessionId, tabId, chunkIndex, \
                toUInt64({version_ms}) AS pinnedVersion, \
                rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
                chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
                eventCount, hasFullSnapshot, isFinal, true AS pinnedCopy, \
                snapshotPartIndex, snapshotPartTotal, recorderKind, payloadEncoding, \
                schemaVersion, payload, payloadBytes, errorCount, rageClickCount, \
                deadClickCount, errorClickCount, refreshRageCount, routeCount, clickCount, \
                customEventCount, customSignalCount, customSignalFrustrationCount, \
                url, routes, customSignalNames, \
                toDateTime('{pinned_retention}') AS pinnedRetentionDate, _id, createdAt \
         FROM {db}.RumSessionChunkV1 \
         WHERE projectId = '{pid_esc}' \
           AND rumApplicationId = '{aid_esc}' \
           AND sessionId = '{sid_esc}' \
           AND retentionDate >= now() \
           AND isPinnedCopy = false \
           AND (tabId, chunkIndex) GLOBAL NOT IN ( \
             SELECT tabId, chunkIndex FROM {db}.RumSessionChunkV1 \
             WHERE projectId = '{pid_esc}' \
               AND rumApplicationId = '{aid_esc}' \
               AND sessionId = '{sid_esc}' \
               AND isPinnedCopy = true \
           ) \
         ORDER BY tabId ASC, chunkIndex ASC, version DESC \
         LIMIT 1 BY tabId, chunkIndex"
    );
    ch.execute(&sql).await.map_err(|err| err.to_string())?;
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

#[allow(clippy::too_many_arguments)]
async fn materialize_single_pin(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    db: &str,
    cluster_clause: &str,
    pin_id: Uuid,
    project_id: Uuid,
    app_id: Uuid,
    session_id: &str,
    expires_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<MaterializePinOutcome, String> {
    if let Some(exp) = expires_at {
        if exp <= now {
            delete_pin_row(&deps.pool, pin_id).await?;
            return Ok(MaterializePinOutcome::LapsedRemoved);
        }
    }

    let pid_str = project_id.to_string();
    // Pre-copy fail-closed GDPR erasure check: never copy an erased recording (#16363).
    if is_session_erased(deps, &pid_str, session_id).await? {
        delete_pin_row(&deps.pool, pin_id).await?;
        return Ok(MaterializePinOutcome::ErasedRemoved);
    }

    let pid_esc = escape_ch_lit(&pid_str);
    let aid_esc = escape_ch_lit(&app_id.to_string());
    let sid_esc = escape_ch_lit(session_id);

    // Check winning header state: missing -> prune orphaned pin; provisional -> defer.
    let header_rows = ch
        .query_readonly_json_rows::<FinalizedCheck>(
            &format!(
                "SELECT toUInt8(isFinalized) AS fin \
                 FROM {db}.RumSessionV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND retentionDate >= now() \
                 ORDER BY version DESC \
                 LIMIT 1"
            ),
            15,
        )
        .await
        .map_err(|err| err.to_string())?;

    let Some(header) = header_rows.first() else {
        delete_pin_row(&deps.pool, pin_id).await?;
        return Ok(MaterializePinOutcome::EmptyRemoved);
    };
    if header.fin == 0 {
        return Ok(MaterializePinOutcome::Deferred);
    }

    let chunk_cnt = ch
        .query_readonly_json_rows::<ChunkCnt>(
            &format!(
                "SELECT count() AS cnt FROM {db}.RumSessionChunkV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND retentionDate >= now()"
            ),
            15,
        )
        .await
        .map_err(|err| err.to_string())?
        .first()
        .map(|r| r.cnt)
        .unwrap_or(0);
    if chunk_cnt == 0 {
        delete_pin_row(&deps.pool, pin_id).await?;
        return Ok(MaterializePinOutcome::EmptyRemoved);
    }

    let pinned_retention = expires_at
        .unwrap_or_else(|| now + ChronoDuration::days(SESSION_REPLAY_PIN_FAR_FUTURE_DAYS))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let pinned_version = Utc::now().timestamp_millis().max(1) as u64;

    copy_chunks_to_pinned(
        ch,
        db,
        &pid_esc,
        &aid_esc,
        &sid_esc,
        pinned_version,
        &pinned_retention,
    )
    .await?;

    let copy_header_sql = format!(
        "INSERT INTO {db}.RumSessionV1 ({SESSION_COPY_COLS}) \
         SELECT projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
                startTime, sessionId, toUInt64({pinned_version}) AS pinnedVersion, \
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
                true AS pinnedCopy, attributes, entityKeys, \
                toDateTime('{pinned_retention}') AS pinnedRetentionDate, _id, createdAt \
         FROM {db}.RumSessionV1 \
         WHERE projectId = '{pid_esc}' \
           AND rumApplicationId = '{aid_esc}' \
           AND sessionId = '{sid_esc}' \
           AND retentionDate >= now() \
         ORDER BY version DESC \
         LIMIT 1"
    );
    ch.execute(&copy_header_sql)
        .await
        .map_err(|err| err.to_string())?;

    // Post-copy fail-closed GDPR erasure re-check: closes the race window where an
    // erasure began after the pre-check and its mutation never saw our fresh parts (#16363).
    if is_session_erased(deps, &pid_str, session_id).await? {
        delete_erased_session_rows(ch, db, cluster_clause, &pid_esc, &sid_esc).await?;
        if let Some(blob_store) = deps.effective_blob_store()? {
            let _ =
                delete_session_replay_blobs(&blob_store, &pid_str, &[session_id.to_string()]).await;
        }
        delete_pin_row(&deps.pool, pin_id).await?;
        return Ok(MaterializePinOutcome::ErasedRemoved);
    }

    sqlx::query(
        r#"UPDATE "RumSessionPin"
           SET "materializedAt" = $2, "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(pin_id)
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
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let ch = &ch.reading_from_primary();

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
        match materialize_single_pin(
            deps,
            ch,
            db,
            &cluster_clause,
            pin_id,
            project_id,
            app_id,
            &session_id,
            expires_at,
            now,
        )
        .await
        {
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
                    session_id = %session_id,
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
#[allow(clippy::too_many_arguments)]
async fn revert_pinned_session(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    db: &str,
    cluster_clause: &str,
    project_id: Uuid,
    app_id: Uuid,
    session_id: &str,
    now: DateTime<Utc>,
) -> Result<RevertOutcome, String> {
    let pid_str = project_id.to_string();
    // Pre-revert fail-closed GDPR erasure check: never resurrect an erased
    // session header into a fresh ClickHouse part (#16363).
    if is_session_erased(deps, &pid_str, session_id).await? {
        return Ok(RevertOutcome::Erased);
    }

    let pid_esc = escape_ch_lit(&pid_str);
    let aid_esc = escape_ch_lit(&app_id.to_string());
    let sid_esc = escape_ch_lit(session_id);

    // Derive ordinary retention from surviving non-pinned chunks (`buildOrdinaryRetentionStatement`).
    // Alias `ordinaryRetentionDate` (never `retentionDate`) so ClickHouse does not
    // substitute the aggregate into `WHERE retentionDate >= now()` (#12559).
    let ordinary_rows = ch
        .query_readonly_json_rows::<OrdinaryRetentionRow>(
            &format!(
                "SELECT count() AS chunkCount, toString(max(retentionDate)) AS ordinaryRetentionDate \
                 FROM {db}.RumSessionChunkV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND retentionDate >= now() \
                   AND isPinnedCopy = false"
            ),
            15,
        )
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
    let ret_esc = escape_ch_lit(&retention_date_text);
    let version_ms = Utc::now().timestamp_millis().max(1) as u64;

    // Copy the winning header regardless of its current retentionDate so even an
    // expired/lapsed pinned session receives a past ordinaryRetentionDate.
    let revert_sql = format!(
        "INSERT INTO {db}.RumSessionV1 ({SESSION_COPY_COLS}) \
         SELECT projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
                startTime, sessionId, toUInt64({version_ms}) AS revertVersion, \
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
                false AS revertPinnedCopy, attributes, entityKeys, \
                toDateTime('{ret_esc}') AS ordinaryRetentionDate, \
                _id, createdAt \
         FROM {db}.RumSessionV1 \
         WHERE projectId = '{pid_esc}' \
           AND rumApplicationId = '{aid_esc}' \
           AND sessionId = '{sid_esc}' \
         ORDER BY version DESC \
         LIMIT 1"
    );
    ch.execute(&revert_sql)
        .await
        .map_err(|err| err.to_string())?;

    // Post-insert fail-closed GDPR erasure re-check: if an erasure began during
    // our INSERT, delete all rows for the session immediately (#16363).
    if is_session_erased(deps, &pid_str, session_id).await? {
        delete_erased_session_rows(ch, db, cluster_clause, &pid_esc, &sid_esc).await?;
        return Ok(RevertOutcome::Erased);
    }

    delete_pinned_copies_only(ch, db, cluster_clause, &pid_esc, &aid_esc, &sid_esc).await?;

    // If ordinary retention already passed, delete any offloaded blobs for this session (#16364).
    if ordinary_chunk_count == 0 {
        if let Some(blob_store) = deps.effective_blob_store()? {
            let _ =
                delete_session_replay_blobs(&blob_store, &pid_str, &[session_id.to_string()]).await;
        }
    }

    mark_session_reverted(deps, &pid_str, session_id).await;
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
    ch: &ClickHouseClient,
    db: &str,
    cluster_clause: &str,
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
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(MAX_PINNED_SESSIONS_PER_RECONCILE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut worked = 0_u64;
    for (pin_id, project_id, app_id, session_id) in lapsed_pins {
        if deadline.has_passed() {
            break;
        }
        worked = worked.saturating_add(1);
        let step: Result<RevertOutcome, String> = async {
            let outcome = revert_pinned_session(
                deps,
                ch,
                db,
                cluster_clause,
                project_id,
                app_id,
                &session_id,
                now,
            )
            .await?;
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
                    session_id = %session_id,
                    "Rum:ReconcilePinnedCopies: could not revert lapsed pin: {err}"
                );
                counters.record_failure(1, err);
            }
        }
    }
    Ok(worked)
}

#[derive(Debug, Deserialize)]
struct PinnedSessionKey {
    #[serde(rename = "projectId")]
    project_id: String,
    #[serde(rename = "rumApplicationId")]
    rum_application_id: String,
    #[serde(rename = "sessionId")]
    session_id: String,
}

#[derive(Debug, Clone)]
struct LoadedPin {
    id: Uuid,
    expires_at: Option<DateTime<Utc>>,
    materialized_at: Option<DateTime<Utc>>,
}

/// Reconciles pinned session copies in ClickHouse: explicitly reverts lapsed pins,
/// tops up live materialized pins with late-arriving chunks (guarding with
/// fail-closed `is_session_erased` before and after INSERT), reverts unpinned
/// copies to ordinary retention derived from remaining non-pinned chunks while
/// skipping erased or recently-reverted sessions, and reports partial failures
/// via `CronRunReport::partial` (`#16363`).
pub(super) async fn reconcile_pinned_copies(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let ch = &ch.reading_from_primary();
    let db = ch.database();
    let cluster_clause = clickhouse_on_cluster_clause(deps, ch).await;
    let now = Utc::now();
    let mut counters = ReconcileCounters::default();

    // 1. Explicitly reconcile lapsed pins before scanning ClickHouse.
    let lapsed_worked =
        reconcile_lapsed_pins(deps, ch, db, &cluster_clause, now, deadline, &mut counters).await?;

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

    // 2. Enumerate live pinned copies in ClickHouse, grouped by project.
    let pinned_sessions = ch
        .query_readonly_json_rows::<PinnedSessionKey>(
            &format!(
                "SELECT projectId, rumApplicationId, sessionId \
                 FROM {db}.RumSessionV1 \
                 WHERE isPinnedCopy = true AND retentionDate >= now() \
                 GROUP BY projectId, rumApplicationId, sessionId \
                 LIMIT {MAX_PINNED_SESSIONS_PER_RECONCILE}"
            ),
            30,
        )
        .await
        .map_err(failed)?;

    let mut by_project: BTreeMap<Uuid, Vec<(Uuid, String)>> = BTreeMap::new();
    let mut examined_rows = 0_u64;
    for item in pinned_sessions {
        let Ok(pid) = Uuid::parse_str(item.project_id.trim()) else {
            continue;
        };
        let Ok(aid) = Uuid::parse_str(item.rum_application_id.trim()) else {
            continue;
        };
        if item.session_id.is_empty() {
            continue;
        }
        examined_rows = examined_rows.saturating_add(1);
        by_project
            .entry(pid)
            .or_default()
            .push((aid, item.session_id));
    }

    for (project_id, sessions) in by_project {
        if deadline.has_passed() {
            break;
        }
        let session_ids: Vec<String> = sessions.iter().map(|(_, sid)| sid.clone()).collect();
        type PinQueryRow = (
            Uuid,
            Uuid,
            String,
            Option<DateTime<Utc>>,
            Option<DateTime<Utc>>,
        );
        let loaded_pins: Result<Vec<PinQueryRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "_id", "rumApplicationId", "sessionId", "expiresAt", "materializedAt"
               FROM "RumSessionPin"
               WHERE "projectId" = $1
                 AND "sessionId" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&session_ids)
        .fetch_all(&deps.pool)
        .await;

        let loaded_pins = match loaded_pins {
            Ok(rows) => rows,
            Err(err) => {
                // Never treat a Postgres error as "all sessions unpinned" — leave the
                // project's pinned copies untouched and record partial failure.
                let msg = format!("could not load pins for project {project_id}: {err}");
                tracing::error!("Rum:ReconcilePinnedCopies: {msg}");
                counters.record_failure(u64::try_from(sessions.len()).unwrap_or(1), msg);
                continue;
            }
        };

        let mut pin_map: HashMap<(Uuid, String), LoadedPin> = HashMap::new();
        for (id, app_id, session_id, expires_at, materialized_at) in loaded_pins {
            pin_map.insert(
                (app_id, session_id),
                LoadedPin {
                    id,
                    expires_at,
                    materialized_at,
                },
            );
        }

        let pid_str = project_id.to_string();
        let pid_esc = escape_ch_lit(&pid_str);

        for (app_id, session_id) in sessions {
            if deadline.has_passed() {
                break;
            }
            let pin = pin_map.get(&(app_id, session_id.clone()));
            let res: Result<(), String> = async {
                match pin {
                    None => {
                        if was_session_recently_reverted(deps, &pid_str, &session_id).await {
                            return Ok(());
                        }
                        match revert_pinned_session(
                            deps,
                            ch,
                            db,
                            &cluster_clause,
                            project_id,
                            app_id,
                            &session_id,
                            now,
                        )
                        .await?
                        {
                            RevertOutcome::Reverted => {
                                counters.unpinned = counters.unpinned.saturating_add(1);
                            }
                            RevertOutcome::Erased => {
                                counters.skipped_erased = counters.skipped_erased.saturating_add(1);
                            }
                        }
                    }
                    Some(pin) if pin.expires_at.is_some_and(|exp| exp <= now) => {
                        let outcome = revert_pinned_session(
                            deps,
                            ch,
                            db,
                            &cluster_clause,
                            project_id,
                            app_id,
                            &session_id,
                            now,
                        )
                        .await?;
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
                        if is_session_erased(deps, &pid_str, &session_id).await? {
                            counters.skipped_erased = counters.skipped_erased.saturating_add(1);
                            return Ok(());
                        }
                        let aid_esc = escape_ch_lit(&app_id.to_string());
                        let sid_esc = escape_ch_lit(&session_id);
                        let pinned_retention = pin
                            .expires_at
                            .unwrap_or_else(|| {
                                now + ChronoDuration::days(SESSION_REPLAY_PIN_FAR_FUTURE_DAYS)
                            })
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string();
                        let version_ms = Utc::now().timestamp_millis().max(1) as u64;
                        copy_chunks_to_pinned(
                            ch,
                            db,
                            &pid_esc,
                            &aid_esc,
                            &sid_esc,
                            version_ms,
                            &pinned_retention,
                        )
                        .await?;
                        // Post-topup fail-closed GDPR erasure re-check (#16363).
                        if is_session_erased(deps, &pid_str, &session_id).await? {
                            delete_erased_session_rows(ch, db, &cluster_clause, &pid_esc, &sid_esc)
                                .await?;
                            delete_pin_row(&deps.pool, pin.id).await?;
                            counters.skipped_erased = counters.skipped_erased.saturating_add(1);
                            return Ok(());
                        }
                        counters.topped_up = counters.topped_up.saturating_add(1);
                    }
                }
                Ok(())
            }
            .await;

            if let Err(err) = res {
                tracing::error!(
                    project_id = %project_id,
                    session_id = %session_id,
                    "Rum:ReconcilePinnedCopies: could not reconcile pinned session: {err}"
                );
                counters.record_failure(1, err);
            }
        }
    }

    let total_worked = lapsed_worked.saturating_add(examined_rows);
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
        let pid_esc = escape_ch_lit(&project_id);

        for chunk in session_ids.chunks(BLOB_RETENTION_BATCH_SIZE) {
            if deadline.has_passed() {
                break;
            }
            let in_list = chunk
                .iter()
                .map(|sid| format!("'{}'", escape_ch_lit(sid)))
                .collect::<Vec<_>>()
                .join(", ");

            let mut live_sessions: HashSet<String> = HashSet::new();
            for table in ["RumSessionV1", "RumSessionChunkV1"] {
                let rows = ch
                    .query_readonly_json_rows::<LiveSessionIdRow>(
                        &format!(
                            "SELECT DISTINCT sessionId \
                             FROM {db}.{table} \
                             WHERE projectId = '{pid_esc}' \
                               AND sessionId IN ({in_list}) \
                               AND retentionDate >= now()"
                        ),
                        30,
                    )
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
