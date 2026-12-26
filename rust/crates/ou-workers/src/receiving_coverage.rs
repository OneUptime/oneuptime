//! Receiving coverage ledgers, ingest backlog detection, and receiving-aware
//! silence measurement (issue #2825 / #14208).
//!
//! Ports Node's:
//! - `ReceivingGaps.ts`: pure gap normalization, clipping, receiving-time
//!   arithmetic, and receiving-time window lookback;
//! - `InstanceReceivingPeriodService.ts`: receiving heartbeat ledger writer &
//!   reader on PostgreSQL `"InstanceReceivingPeriod"`;
//! - `InstanceIngestLossPeriodService.ts`: ingest-loss ledger writer & reader
//!   on PostgreSQL `"InstanceIngestLossPeriod"`;
//! - `TelemetryIngestBacklog.ts`: oldest waiting/running ingest job timestamp
//!   on `"ou_jobs"` (`Telemetry` & `MonitorIngest`);
//! - `ReceivingCoverage.ts`: per-process cached combination of all three
//!   sources. When one of them cannot be read, nobody knows how long anything
//!   was silent for OneUptime, so nothing is called silent (#17766);
//! - `ReceivingSilence.ts`: silence measurement and human-readable root cause
//!   wording used by Incoming Request, Incoming Email, and Server checks.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_admin::own_work::process_started_at;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod comes_back;

pub use comes_back::ComesBack;

/// How often every ingress process records a receiving heartbeat (30 s).
pub const RECEIVING_HEARTBEAT_INTERVAL_MS: i64 = 30_000;

/// Silence in the receiving ledger longer than this means OneUptime stopped receiving (90 s).
pub const RECEIVING_GAP_THRESHOLD_MS: i64 = 90_000;

/// Post-recovery reconnect grace window for agents/collectors to flush retries (2 min). Who needs
/// longer to come back is waited for by its own time ([`ComesBack`]).
pub const RECONNECT_GRACE_MS: i64 = 2 * 60_000;

/// Maximum duration an unclosed gap (or stuck running job) is trusted (1 hour). A record that is
/// not written any more, for whatever reason, must not silence everything for good. For a server
/// that starts in such a gap the hour begins then: it may have been off for days, and it looks for
/// silence before it has said that it receives again.
pub const OPEN_GAP_MAX_TRUST_MS: i64 = 60 * 60_000;

/// Normal ingest pipeline lag allowance before reporting `CatchingUp` (60 s).
pub const INGEST_BACKLOG_ALLOWANCE_MS: i64 = 60_000;

/// Maximum lookback extension when walking past gaps to accumulate receiving time (30 days).
pub const MAX_RECEIVING_LOOKBACK_EXTENSION_MS: i64 = 30 * 24 * 60 * 60_000;

/// Horizon cached in-process for live ledger reads (35 days).
pub const RECEIVING_LEDGER_CACHE_HORIZON_MS: i64 = 35 * 24 * 60 * 60_000;

/// Maximum deferral after a gap for telemetry monitor checks (15 min).
pub const TELEMETRY_EVALUATION_MAX_DEFERRAL_MS: i64 = 15 * 60_000;

/// Retention period for ledger pruning (400 days).
pub const RECEIVING_PERIOD_RETENTION_IN_DAYS: i32 = 400;

/// Ingest queues whose backlog delays check visibility (`INGEST_QUEUES_READ_BY_CHECKS`).
pub const INGEST_QUEUES_READ_BY_CHECKS: [&str; 2] = ["Telemetry", "MonitorIngest"];

const LEDGER_CACHE_TTL_MS: i64 = 15_000;
const BACKLOG_CACHE_TTL_MS: i64 = 10_000;
const MAX_PERIODS_PER_READ: i64 = 10_000;
/// How often the log says that it cannot be read.
const SAID_EVERY: Duration = Duration::from_secs(60);

/// Why OneUptime was not receiving data during a gap (`ReceivingGapReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReceivingGapReason {
    NotReceiving,
    Reconnecting,
    CatchingUp,
}

impl ReceivingGapReason {
    const fn priority(self) -> u8 {
        match self {
            Self::NotReceiving => 3,
            Self::Reconnecting => 2,
            Self::CatchingUp => 1,
        }
    }
}

/// A half-open time stretch `[starts_at, ends_at)` during which OneUptime was not receiving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivingGap {
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub reason: ReceivingGapReason,
}

/// A recorded stretch of continuous receiving (`InstanceReceivingPeriod`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivingPeriod {
    pub started_at: DateTime<Utc>,
    pub last_receiving_at: DateTime<Utc>,
}

/// A recorded stretch of ingest data loss (`InstanceIngestLossPeriod`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestLossPeriod {
    pub started_at: DateTime<Utc>,
    pub last_lost_at: DateTime<Utc>,
}

/// Result of reading the receiving ledger around a time window.
#[derive(Debug, Clone)]
pub struct ReceivingLedgerRead {
    pub periods: Vec<ReceivingPeriod>,
    pub latest_receiving_at: Option<DateTime<Utc>>,
    pub now: DateTime<Utc>,
}

/// Plan returned by [`ReceivingCoverage::plan_telemetry_evaluation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryEvaluationPlan {
    pub evaluate: bool,
    pub evaluate_until: DateTime<Utc>,
    pub is_ingest_behind: bool,
    pub deferred_because: Option<ReceivingGapReason>,
}

/// Silence measured between a resource's last arrival and `now` (`MeasuredSilence`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasuredSilence {
    /// Whole minutes elapsed by the wall clock.
    pub wall_minutes: i64,
    /// Whole minutes of that elapsed time during which OneUptime was receiving.
    pub receiving_minutes: i64,
    /// Whole minutes subtracted because OneUptime was not receiving.
    pub not_receiving_minutes: i64,
    /// `receiving_minutes` up to when OneUptime was back from an outage, while the next report may
    /// still come ([`ComesBack`]). `None` once it had the time.
    pub minutes_before_outage: Option<i64>,
}

/// The whole minutes from `from` to `to`.
fn minutes_between(from: DateTime<Utc>, to: DateTime<Utc>) -> i64 {
    (to.timestamp_millis() - from.timestamp_millis()) / 60_000
}

impl MeasuredSilence {
    /// The silence from `last_heard_at` to `now` of somebody who `comes_back` like this and is
    /// silent once nothing came for `window`. OneUptime was not receiving in the `gaps`.
    fn beside(
        gaps: &[ReceivingGap],
        last_heard_at: DateTime<Utc>,
        now: DateTime<Utc>,
        window: ChronoDuration,
        comes_back: ComesBack,
    ) -> Self {
        let wall_minutes = minutes_between(last_heard_at, now);
        let receiving_until = |until| get_receiving_ms(gaps, last_heard_at, until) / 60_000;
        let receiving_minutes = receiving_until(now).min(wall_minutes);
        Self {
            wall_minutes,
            receiving_minutes,
            not_receiving_minutes: wall_minutes - receiving_minutes,
            minutes_before_outage: comes_back
                .waited_for_since(gaps, last_heard_at, now, window)
                .map(receiving_until),
        }
    }

    /// Whether it is too long, as `is_too_long` says of whole minutes. `None` while nobody can
    /// know: it is so by the time since an outage of OneUptime alone, and the next report may still
    /// come.
    pub fn is_silent(&self, is_too_long: impl Fn(i64) -> bool) -> Option<bool> {
        let is_silent = is_too_long(self.receiving_minutes);
        let is_known = self
            .minutes_before_outage
            .is_none_or(|minutes| is_too_long(minutes) == is_silent);
        is_known.then_some(is_silent)
    }
}

// ============================================================================
// Pure ReceivingGaps Arithmetic (`ReceivingGaps.ts`)
// ============================================================================

/// Derives normalized receiving gaps from a slice of `InstanceReceivingPeriod`
/// rows (`ReceivingGapsUtil.gapsFromPeriods`), as a server sees them that runs since
/// `running_since`.
pub fn gaps_from_periods(
    periods: &[ReceivingPeriod],
    latest_receiving_at: Option<DateTime<Utc>>,
    running_since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Vec<ReceivingGap> {
    let now_ms = now.timestamp_millis();
    let merged = merge_periods(periods, now_ms);
    if merged.is_empty() {
        return Vec::new();
    }

    let mut gaps = Vec::new();
    for pair in merged.windows(2) {
        let previous = pair[0];
        let next = pair[1];
        if let (Some(starts_at), Some(ends_at)) = (
            DateTime::from_timestamp_millis(previous.1),
            DateTime::from_timestamp_millis(next.0),
        ) {
            gaps.push(ReceivingGap {
                starts_at,
                ends_at,
                reason: ReceivingGapReason::NotReceiving,
            });
        }
        let grace_end_ms = (next.0 + RECONNECT_GRACE_MS).min(now_ms);
        if grace_end_ms > next.0 {
            if let (Some(starts_at), Some(ends_at)) = (
                DateTime::from_timestamp_millis(next.0),
                DateTime::from_timestamp_millis(grace_end_ms),
            ) {
                gaps.push(ReceivingGap {
                    starts_at,
                    ends_at,
                    reason: ReceivingGapReason::Reconnecting,
                });
            }
        }
    }

    if let Some(&(_, last_end_ms)) = merged.last() {
        let is_ledger_newest =
            latest_receiving_at.is_none_or(|latest| latest.timestamp_millis() <= last_end_ms);
        if is_ledger_newest && now_ms - last_end_ms > RECEIVING_GAP_THRESHOLD_MS {
            let trusted_from_ms = last_end_ms.max(running_since.timestamp_millis());
            let open_end_ms = now_ms.min(trusted_from_ms + OPEN_GAP_MAX_TRUST_MS);
            if let (Some(starts_at), Some(ends_at)) = (
                DateTime::from_timestamp_millis(last_end_ms),
                DateTime::from_timestamp_millis(open_end_ms),
            ) {
                gaps.push(ReceivingGap {
                    starts_at,
                    ends_at,
                    reason: ReceivingGapReason::NotReceiving,
                });
            }
        }
    }

    normalize_gaps(&gaps)
}

fn merge_periods(periods: &[ReceivingPeriod], now_ms: i64) -> Vec<(i64, i64)> {
    let mut valid: Vec<(i64, i64)> = periods
        .iter()
        .map(|period| {
            let start_ms = period.started_at.timestamp_millis();
            let last_ms = period.last_receiving_at.timestamp_millis();
            let end_ms = last_ms.max(start_ms).min(now_ms);
            let clamped_start = start_ms.min(end_ms);
            (clamped_start, end_ms)
        })
        .collect();
    valid.sort_unstable_by_key(|(start_ms, _)| *start_ms);

    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (start_ms, end_ms) in valid {
        if let Some(prev) = merged.last_mut() {
            if start_ms - prev.1 <= RECEIVING_GAP_THRESHOLD_MS {
                prev.1 = prev.1.max(end_ms);
                continue;
            }
        }
        merged.push((start_ms, end_ms));
    }
    merged
}

/// Returns sorted, non-overlapping gaps resolving overlaps by priority
/// (`NotReceiving > Reconnecting > CatchingUp`) and joining touching pieces
/// with identical reasons (`ReceivingGapsUtil.normalize`).
pub fn normalize_gaps(gaps: &[ReceivingGap]) -> Vec<ReceivingGap> {
    let valid: Vec<(i64, i64, ReceivingGapReason)> = gaps
        .iter()
        .filter_map(|gap| {
            let s = gap.starts_at.timestamp_millis();
            let e = gap.ends_at.timestamp_millis();
            (e > s).then_some((s, e, gap.reason))
        })
        .collect();

    if valid.is_empty() {
        return Vec::new();
    }

    let mut boundary_set = BTreeSet::new();
    for &(s, e, _) in &valid {
        boundary_set.insert(s);
        boundary_set.insert(e);
    }
    let boundaries: Vec<i64> = boundary_set.into_iter().collect();

    let mut pieces: Vec<ReceivingGap> = Vec::new();
    for pair in boundaries.windows(2) {
        let piece_start = pair[0];
        let piece_end = pair[1];

        let mut best_reason: Option<ReceivingGapReason> = None;
        for &(s, e, reason) in &valid {
            if s <= piece_start
                && e >= piece_end
                && best_reason.is_none_or(|cur| reason.priority() > cur.priority())
            {
                best_reason = Some(reason);
            }
        }

        let Some(reason) = best_reason else {
            continue;
        };

        if let Some(prev) = pieces.last_mut() {
            if prev.reason == reason && prev.ends_at.timestamp_millis() == piece_start {
                if let Some(new_end) = DateTime::from_timestamp_millis(piece_end) {
                    prev.ends_at = new_end;
                }
                continue;
            }
        }

        if let (Some(starts_at), Some(ends_at)) = (
            DateTime::from_timestamp_millis(piece_start),
            DateTime::from_timestamp_millis(piece_end),
        ) {
            pieces.push(ReceivingGap {
                starts_at,
                ends_at,
                reason,
            });
        }
    }

    pieces
}

/// Clips `gaps` to `[from, to)` (`ReceivingGapsUtil.clip`).
pub fn clip_gaps(
    gaps: &[ReceivingGap],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<ReceivingGap> {
    let from_ms = from.timestamp_millis();
    let to_ms = to.timestamp_millis();
    if to_ms <= from_ms {
        return Vec::new();
    }
    let mut clipped = Vec::new();
    for gap in normalize_gaps(gaps) {
        let start_ms = gap.starts_at.timestamp_millis().max(from_ms);
        let end_ms = gap.ends_at.timestamp_millis().min(to_ms);
        if end_ms > start_ms {
            if let (Some(starts_at), Some(ends_at)) = (
                DateTime::from_timestamp_millis(start_ms),
                DateTime::from_timestamp_millis(end_ms),
            ) {
                clipped.push(ReceivingGap {
                    starts_at,
                    ends_at,
                    reason: gap.reason,
                });
            }
        }
    }
    clipped
}

/// Whether any gap overlaps `[from, to)` (`ReceivingGapsUtil.overlaps`).
pub fn overlaps_gaps(gaps: &[ReceivingGap], from: DateTime<Utc>, to: DateTime<Utc>) -> bool {
    !clip_gaps(gaps, from, to).is_empty()
}

/// Total milliseconds inside `[from, to)` during which OneUptime was not receiving.
pub fn get_not_receiving_ms(gaps: &[ReceivingGap], from: DateTime<Utc>, to: DateTime<Utc>) -> i64 {
    clip_gaps(gaps, from, to)
        .into_iter()
        .map(|gap| gap.ends_at.timestamp_millis() - gap.starts_at.timestamp_millis())
        .sum()
}

/// Total milliseconds inside `[from, to)` during which OneUptime WAS receiving.
pub fn get_receiving_ms(gaps: &[ReceivingGap], from: DateTime<Utc>, to: DateTime<Utc>) -> i64 {
    let from_ms = from.timestamp_millis();
    let to_ms = to.timestamp_millis();
    if to_ms <= from_ms {
        return 0;
    }
    (to_ms - from_ms - get_not_receiving_ms(gaps, from, to)).max(0)
}

/// Walks backwards from `ends_at`, skipping every gap, until `receiving_ms` of
/// receiving time have been accumulated (`ReceivingGapsUtil.getReceivingWindowStart`).
///
/// Never walks back further than `max_extension_ms` (default
/// [`MAX_RECEIVING_LOOKBACK_EXTENSION_MS`]) past `ends_at - receiving_ms`.
pub fn get_receiving_window_start(
    gaps: &[ReceivingGap],
    ends_at: DateTime<Utc>,
    receiving_ms: i64,
    max_extension_ms: Option<i64>,
) -> DateTime<Utc> {
    let end_ms = ends_at.timestamp_millis();
    let receiving_ms = receiving_ms.max(0);
    let max_ext = max_extension_ms
        .unwrap_or(MAX_RECEIVING_LOOKBACK_EXTENSION_MS)
        .max(0);
    let earliest_ms = end_ms - receiving_ms - max_ext;

    let mut relevant: Vec<ReceivingGap> = normalize_gaps(gaps)
        .into_iter()
        .filter(|gap| gap.starts_at.timestamp_millis() < end_ms)
        .collect();
    relevant.sort_unstable_by_key(|gap| std::cmp::Reverse(gap.ends_at.timestamp_millis()));

    let mut cursor_ms = end_ms;
    let mut remaining_ms = receiving_ms;

    for gap in relevant {
        let gap_end_ms = gap.ends_at.timestamp_millis().min(cursor_ms);
        let gap_start_ms = gap.starts_at.timestamp_millis();
        if gap_end_ms <= gap_start_ms {
            continue;
        }
        let receiving_before_cursor = cursor_ms - gap_end_ms;
        if receiving_before_cursor >= remaining_ms {
            break;
        }
        remaining_ms -= receiving_before_cursor;
        cursor_ms = gap_start_ms;
        if cursor_ms - remaining_ms <= earliest_ms {
            return DateTime::from_timestamp_millis(earliest_ms).unwrap_or(ends_at);
        }
    }

    let result_ms = (cursor_ms - remaining_ms).max(earliest_ms);
    DateTime::from_timestamp_millis(result_ms).unwrap_or(ends_at)
}

/// Latest end timestamp among gaps overlapping `[from, to)`, if any.
pub fn get_latest_overlapping_end(
    gaps: &[ReceivingGap],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    clip_gaps(gaps, from, to)
        .into_iter()
        .map(|gap| gap.ends_at)
        .max()
}

/// Combines receiving-ledger gaps with ingest-loss periods (treated as `NotReceiving`).
pub fn with_loss_gaps(
    gaps: &[ReceivingGap],
    loss_periods: &[IngestLossPeriod],
) -> Vec<ReceivingGap> {
    if loss_periods.is_empty() {
        return gaps.to_vec();
    }
    let mut combined = Vec::with_capacity(gaps.len() + loss_periods.len());
    combined.extend_from_slice(gaps);
    for period in loss_periods {
        combined.push(ReceivingGap {
            starts_at: period.started_at,
            ends_at: period.last_lost_at,
            reason: ReceivingGapReason::NotReceiving,
        });
    }
    normalize_gaps(&combined)
}

// ============================================================================
// PostgreSQL Ledgers & Ingest Backlog Queries
// ============================================================================

/// Records one receiving heartbeat in `"InstanceReceivingPeriod"` using the
/// database clock (`InstanceReceivingPeriodService.recordReceiving`).
///
/// Extends the current receiving stretch when a heartbeat was recorded within
/// `RECEIVING_GAP_THRESHOLD_MS`; otherwise inserts a new stretch and returns `true`.
pub async fn record_receiving_heartbeat(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let started_count: i32 = sqlx::query_scalar(
        r#"WITH "fresh" AS (
             SELECT "_id" FROM "InstanceReceivingPeriod"
             WHERE "deletedAt" IS NULL
               AND "lastReceivingAt" >= now() - make_interval(secs => $1)
             ORDER BY "lastReceivingAt" DESC
             LIMIT 1
           ), "extended" AS (
             UPDATE "InstanceReceivingPeriod" AS "period"
             SET "lastReceivingAt" = GREATEST("period"."lastReceivingAt", now()),
                 "updatedAt" = now()
             FROM "fresh"
             WHERE "period"."_id" = "fresh"."_id"
             RETURNING "period"."_id"
           ), "started" AS (
             INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version",
                 "createdByActorType")
             SELECT now(), now(), 1, 'System'
             WHERE NOT EXISTS (SELECT 1 FROM "extended")
             RETURNING "_id"
           )
           SELECT (SELECT COUNT(*) FROM "started")::int AS "startedCount""#,
    )
    .bind((RECEIVING_GAP_THRESHOLD_MS / 1000) as f64)
    .fetch_one(pool)
    .await?;
    Ok(started_count > 0)
}

/// Records one receiving heartbeat at an explicit timestamp `at` (for deterministic tests).
pub async fn record_receiving_heartbeat_at(
    pool: &PgPool,
    at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let started_count: i32 = sqlx::query_scalar(
        r#"WITH "fresh" AS (
             SELECT "_id" FROM "InstanceReceivingPeriod"
             WHERE "deletedAt" IS NULL
               AND "lastReceivingAt" >= $1 - make_interval(secs => $2)
               AND "lastReceivingAt" <= $1
             ORDER BY "lastReceivingAt" DESC
             LIMIT 1
           ), "extended" AS (
             UPDATE "InstanceReceivingPeriod" AS "period"
             SET "lastReceivingAt" = GREATEST("period"."lastReceivingAt", $1),
                 "updatedAt" = $1
             FROM "fresh"
             WHERE "period"."_id" = "fresh"."_id"
             RETURNING "period"."_id"
           ), "started" AS (
             INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version",
                 "createdByActorType")
             SELECT $1, $1, 1, 'System'
             WHERE NOT EXISTS (SELECT 1 FROM "extended")
             RETURNING "_id"
           )
           SELECT (SELECT COUNT(*) FROM "started")::int AS "startedCount""#,
    )
    .bind(at)
    .bind((RECEIVING_GAP_THRESHOLD_MS / 1000) as f64)
    .fetch_one(pool)
    .await?;
    Ok(started_count > 0)
}

/// Reads the receiving ledger around `[starts_at, ends_at]`
/// (`InstanceReceivingPeriodService.readLedger`): every overlapping period plus
/// the nearest one immediately before and after.
pub async fn read_receiving_ledger(
    pool: &PgPool,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
) -> Result<ReceivingLedgerRead, sqlx::Error> {
    let period_rows = sqlx::query(
        r#"(SELECT "startedAt", "lastReceivingAt" FROM "InstanceReceivingPeriod"
            WHERE "deletedAt" IS NULL AND "lastReceivingAt" < $1
            ORDER BY "lastReceivingAt" DESC
            LIMIT 1)
           UNION ALL
           (SELECT "startedAt", "lastReceivingAt" FROM "InstanceReceivingPeriod"
            WHERE "deletedAt" IS NULL AND "lastReceivingAt" >= $1 AND "startedAt" <= $2
            ORDER BY "startedAt" ASC
            LIMIT $3)
           UNION ALL
           (SELECT "startedAt", "lastReceivingAt" FROM "InstanceReceivingPeriod"
            WHERE "deletedAt" IS NULL AND "startedAt" > $2
            ORDER BY "startedAt" ASC
            LIMIT 1)"#,
    )
    .bind(starts_at)
    .bind(ends_at)
    .bind(MAX_PERIODS_PER_READ)
    .fetch_all(pool)
    .await?;

    let summary_row = sqlx::query(
        r#"SELECT MAX("lastReceivingAt") AS "latestReceivingAt", now() AS "now"
           FROM "InstanceReceivingPeriod"
           WHERE "deletedAt" IS NULL"#,
    )
    .fetch_one(pool)
    .await?;

    let mut periods = Vec::with_capacity(period_rows.len());
    for row in period_rows {
        let started_at: DateTime<Utc> = row.try_get("startedAt")?;
        let last_receiving_at: DateTime<Utc> = row.try_get("lastReceivingAt")?;
        periods.push(ReceivingPeriod {
            started_at,
            last_receiving_at,
        });
    }

    let latest_receiving_at: Option<DateTime<Utc>> = summary_row.try_get("latestReceivingAt")?;
    let db_now: DateTime<Utc> = summary_row.try_get("now")?;

    Ok(ReceivingLedgerRead {
        periods,
        latest_receiving_at,
        now: db_now,
    })
}

/// Prunes receiving periods older than [`RECEIVING_PERIOD_RETENTION_IN_DAYS`].
pub async fn prune_old_receiving_periods(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let deleted: i64 = sqlx::query_scalar(
        r#"WITH "deleted" AS (
             DELETE FROM "InstanceReceivingPeriod"
             WHERE "lastReceivingAt" < now() - make_interval(days => $1)
             RETURNING "_id"
           )
           SELECT COUNT(*)::bigint FROM "deleted""#,
    )
    .bind(RECEIVING_PERIOD_RETENTION_IN_DAYS)
    .fetch_one(pool)
    .await?;
    Ok(deleted)
}

/// Records an ingest-loss stretch in `"InstanceIngestLossPeriod"`
/// (`InstanceIngestLossPeriodService.recordLoss`).
///
/// Extends an adjacent stretch within `RECEIVING_GAP_THRESHOLD_MS` or inserts a new row.
pub async fn record_ingest_loss_period(
    pool: &PgPool,
    started_at: DateTime<Utc>,
    last_lost_at: DateTime<Utc>,
    lost_batches: i64,
    lost_queues: Option<&Value>,
    reasons: Option<&Value>,
) -> Result<(), sqlx::Error> {
    let effective_end = last_lost_at.max(started_at);
    let clamped_batches = lost_batches.max(0);
    sqlx::query(
        r#"WITH "adjacent" AS (
             SELECT "_id" FROM "InstanceIngestLossPeriod"
             WHERE "deletedAt" IS NULL
               AND "lastLostAt" >= $1 - make_interval(secs => $3)
               AND "startedAt" <= $2 + make_interval(secs => $3)
             ORDER BY "lastLostAt" DESC
             LIMIT 1
           ), "extended" AS (
             UPDATE "InstanceIngestLossPeriod" AS "period"
             SET "startedAt" = LEAST("period"."startedAt", $1),
                 "lastLostAt" = GREATEST("period"."lastLostAt", $2),
                 "lostBatches" = COALESCE("period"."lostBatches", 0) + $4,
                 "lostQueues" = COALESCE($5::jsonb, "period"."lostQueues"),
                 "reasons" = COALESCE($6::jsonb, "period"."reasons"),
                 "updatedAt" = now()
             FROM "adjacent"
             WHERE "period"."_id" = "adjacent"."_id"
             RETURNING "period"."_id"
           )
           INSERT INTO "InstanceIngestLossPeriod" (
             "startedAt", "lastLostAt", "lostBatches", "lostQueues", "reasons", "version",
             "createdByActorType"
           )
           SELECT $1, $2, $4, $5::jsonb, $6::jsonb, 1, 'System'
           WHERE NOT EXISTS (SELECT 1 FROM "extended")"#,
    )
    .bind(started_at)
    .bind(effective_end)
    .bind((RECEIVING_GAP_THRESHOLD_MS / 1000) as f64)
    .bind(clamped_batches)
    .bind(lost_queues)
    .bind(reasons)
    .execute(pool)
    .await?;
    Ok(())
}

/// Reads ingest-loss stretches overlapping `[starts_at, ends_at]`
/// (`InstanceIngestLossPeriodService.readLossPeriods`).
pub async fn read_ingest_loss_periods(
    pool: &PgPool,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
) -> Result<Vec<IngestLossPeriod>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "startedAt", "lastLostAt"
           FROM "InstanceIngestLossPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastLostAt" >= $1
             AND "startedAt" <= $2
           ORDER BY "startedAt" DESC
           LIMIT $3"#,
    )
    .bind(starts_at)
    .bind(ends_at)
    .bind(MAX_PERIODS_PER_READ)
    .fetch_all(pool)
    .await?;

    let mut periods = Vec::with_capacity(rows.len());
    for row in rows.into_iter().rev() {
        let started_at: DateTime<Utc> = row.try_get("startedAt")?;
        let last_lost_at: DateTime<Utc> = row.try_get("lastLostAt")?;
        periods.push(IngestLossPeriod {
            started_at,
            last_lost_at,
        });
    }
    Ok(periods)
}

/// Prunes ingest-loss periods older than [`RECEIVING_PERIOD_RETENTION_IN_DAYS`].
pub async fn prune_old_ingest_loss_periods(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let deleted: i64 = sqlx::query_scalar(
        r#"WITH "deleted" AS (
             DELETE FROM "InstanceIngestLossPeriod"
             WHERE "lastLostAt" < now() - make_interval(days => $1)
             RETURNING "_id"
           )
           SELECT COUNT(*)::bigint FROM "deleted""#,
    )
    .bind(RECEIVING_PERIOD_RETENTION_IN_DAYS)
    .fetch_one(pool)
    .await?;
    Ok(deleted)
}

/// Returns the arrival timestamp (`created_at`) of the oldest unstored ingest job
/// waiting or actively running in `"ou_jobs"` on `Telemetry` or `MonitorIngest`
/// (`TelemetryIngestBacklog.getOldestWaitingSince`).
///
/// Running jobs older than [`OPEN_GAP_MAX_TRUST_MS`] are treated as stuck rather
/// than an active backlog.
pub async fn oldest_waiting_ingest_job(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let queues: Vec<String> = INGEST_QUEUES_READ_BY_CHECKS
        .iter()
        .map(ToString::to_string)
        .collect();
    let oldest: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT LEAST(
             (SELECT MIN("created_at") FROM "ou_jobs"
               WHERE "queue" = ANY($1::text[])
                 AND "status" = 'queued'),
             (SELECT MIN("created_at") FROM "ou_jobs"
               WHERE "queue" = ANY($1::text[])
                 AND "status" = 'running'
                 AND "updated_at" >= $2 - make_interval(secs => $3))
           )"#,
    )
    .bind(&queues)
    .bind(now)
    .bind((OPEN_GAP_MAX_TRUST_MS / 1000) as f64)
    .fetch_one(pool)
    .await?;
    Ok(oldest)
}

// ============================================================================
// ReceivingCoverage & ReceivingSilence
// ============================================================================

#[derive(Debug, Clone)]
struct CachedLedgerGaps {
    read_at_ms: i64,
    gaps: Vec<ReceivingGap>,
}

#[derive(Debug, Clone)]
struct CachedBacklog {
    read_at_ms: i64,
    oldest_waiting_since: Option<DateTime<Utc>>,
}

#[derive(Debug, Default)]
struct CoverageCache {
    ledger: Option<CachedLedgerGaps>,
    backlog: Option<CachedBacklog>,
    /// When the log last said that it could not be read.
    said_unread_at: Option<Instant>,
}

/// Combines the receiving heartbeat ledger, ingest-loss ledger, and live
/// `ou_jobs` ingest backlog with per-process short-TTL caching
/// (`ReceivingCoverage.ts`).
///
/// After an outage of OneUptime itself everything seems silent, so an error is no "never away"
/// (#17766): who asks calls nothing silent then, and asks again in its next run. It is not kept
/// either, and the log says it, once a minute.
#[derive(Clone)]
pub struct ReceivingCoverage {
    pool: PgPool,
    running_since: DateTime<Utc>,
    cache: Arc<Mutex<CoverageCache>>,
    ledger_cache_ttl_ms: i64,
    backlog_cache_ttl_ms: i64,
}

impl fmt::Debug for ReceivingCoverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceivingCoverage")
            .field("ledger_cache_ttl_ms", &self.ledger_cache_ttl_ms)
            .field("backlog_cache_ttl_ms", &self.backlog_cache_ttl_ms)
            .finish_non_exhaustive()
    }
}

impl ReceivingCoverage {
    /// Creates a `ReceivingCoverage` reader backed by `pool` with standard
    /// 15 s ledger and 10 s backlog cache TTLs.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            running_since: process_started_at(),
            cache: Arc::new(Mutex::new(CoverageCache::default())),
            ledger_cache_ttl_ms: LEDGER_CACHE_TTL_MS,
            backlog_cache_ttl_ms: BACKLOG_CACHE_TTL_MS,
        }
    }

    /// Disables in-process caching (for deterministic tests that mutate ledgers
    /// between calls).
    pub fn without_cache(mut self) -> Self {
        self.ledger_cache_ttl_ms = 0;
        self.backlog_cache_ttl_ms = 0;
        self
    }

    /// Drops any cached ledger or backlog reads.
    pub fn clear_cache(&self) {
        let mut cache = self.cache.lock();
        cache.ledger = None;
        cache.backlog = None;
    }

    /// Returns all normalized gaps overlapping `[starts_at, ends_at)` as of `now`:
    /// receiving ledger gaps + ingest-loss stretches + active ingest backlog.
    pub async fn get_gaps(
        &self,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Vec<ReceivingGap>, sqlx::Error> {
        let (mut ledger_gaps, backlog_gap) = tokio::try_join!(
            self.get_ledger_gaps(starts_at, ends_at, now),
            self.get_backlog_gap(now)
        )?;
        if let Some(gap) = backlog_gap {
            ledger_gaps.push(gap);
        }
        Ok(clip_gaps(&ledger_gaps, starts_at, ends_at))
    }

    /// Instant before which a resource has been silent for at least
    /// `silence_in_minutes` of receiving time (`ReceivingCoverage.getSilenceCutoff`).
    pub async fn get_silence_cutoff(
        &self,
        silence_in_minutes: i64,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, sqlx::Error> {
        let receiving_ms = silence_in_minutes.max(0) * 60_000;
        let starts_at =
            now - ChronoDuration::milliseconds(receiving_ms + MAX_RECEIVING_LOOKBACK_EXTENSION_MS);
        let gaps = self.get_gaps(starts_at, now, now).await?;
        Ok(get_receiving_window_start(&gaps, now, receiving_ms, None))
    }

    /// [`Self::get_silence_cutoff`] for what is written down as it comes in, as the heartbeats
    /// of probes, Runners and AI agents are. They wait in no queue, so one that is behind
    /// explains nothing of their silence. After an outage the cutoff stays where it was as that
    /// began, until the next heartbeat of who `comes_back` like this had the time to come.
    pub async fn get_heartbeat_cutoff(
        &self,
        silence_in_minutes: i64,
        now: DateTime<Utc>,
        comes_back: ComesBack,
    ) -> Result<DateTime<Utc>, sqlx::Error> {
        let window = ChronoDuration::minutes(silence_in_minutes.max(0));
        let receiving_ms = window.num_milliseconds();
        let starts_at =
            now - ChronoDuration::milliseconds(receiving_ms + MAX_RECEIVING_LOOKBACK_EXTENSION_MS);
        let gaps = self.get_ledger_gaps(starts_at, now, now).await?;
        let counts_until = comes_back
            .waited_for_since(&gaps, starts_at, now, window)
            .unwrap_or(now);
        Ok(get_receiving_window_start(
            &gaps,
            counts_until,
            receiving_ms,
            None,
        ))
    }

    /// Whether something that a server had received by `at` still waits to be stored.
    pub async fn is_storing_what_came_by(
        &self,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let oldest = self.read_backlog(now).await?;
        Ok(oldest.is_some_and(|oldest| oldest < at))
    }

    /// Plans whether a telemetry monitor check over `window_in_ms` can be judged
    /// now and up to what timestamp (`ReceivingCoverage.planTelemetryEvaluation`).
    pub async fn plan_telemetry_evaluation(
        &self,
        window_in_ms: i64,
        now: DateTime<Utc>,
        window_ends_at: Option<DateTime<Utc>>,
    ) -> Result<TelemetryEvaluationPlan, sqlx::Error> {
        let now_ms = now.timestamp_millis();
        let window_ends_at_ms = window_ends_at
            .map(|dt| dt.timestamp_millis().min(now_ms))
            .unwrap_or(now_ms);

        let backlog_since = self.read_backlog(now).await?;
        let backlog_since_ms = backlog_since.map(|since| since.timestamp_millis());
        let is_ingest_behind = backlog_since_ms
            .is_some_and(|since| window_ends_at_ms - since > INGEST_BACKLOG_ALLOWANCE_MS);

        let evaluate_until_ms = match (is_ingest_behind, backlog_since_ms) {
            (true, Some(since)) => since,
            _ => window_ends_at_ms,
        };
        let evaluate_until = DateTime::from_timestamp_millis(evaluate_until_ms).unwrap_or(now);
        let window_start = evaluate_until - ChronoDuration::milliseconds(window_in_ms.max(0));

        let ledger_gaps = clip_gaps(
            &self
                .get_ledger_gaps(window_start, evaluate_until, now)
                .await?,
            window_start,
            evaluate_until,
        );
        let latest_gap = ledger_gaps
            .into_iter()
            .max_by_key(|g| g.ends_at.timestamp_millis());

        if let Some(gap) = latest_gap {
            if evaluate_until_ms - gap.ends_at.timestamp_millis()
                < TELEMETRY_EVALUATION_MAX_DEFERRAL_MS
            {
                return Ok(TelemetryEvaluationPlan {
                    evaluate: false,
                    evaluate_until,
                    is_ingest_behind,
                    deferred_because: Some(gap.reason),
                });
            }
        }

        Ok(TelemetryEvaluationPlan {
            evaluate: true,
            evaluate_until,
            is_ingest_behind,
            deferred_because: None,
        })
    }

    async fn get_ledger_gaps(
        &self,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Vec<ReceivingGap>, sqlx::Error> {
        if ends_at <= starts_at {
            return Ok(Vec::new());
        }
        let now_ms = now.timestamp_millis();
        let horizon_start = now - ChronoDuration::milliseconds(RECEIVING_LEDGER_CACHE_HORIZON_MS);

        if starts_at >= horizon_start {
            if self.ledger_cache_ttl_ms > 0 {
                let cached = self.cache.lock().ledger.clone();
                if let Some(cached) = cached {
                    if now_ms >= cached.read_at_ms
                        && now_ms - cached.read_at_ms < self.ledger_cache_ttl_ms
                    {
                        return Ok(clip_gaps(&cached.gaps, starts_at, ends_at));
                    }
                }
            }
            let gaps = self.fetch_ledger_gaps(horizon_start, now, now).await?;
            if self.ledger_cache_ttl_ms > 0 {
                self.cache.lock().ledger = Some(CachedLedgerGaps {
                    read_at_ms: now_ms,
                    gaps: gaps.clone(),
                });
            }
            return Ok(clip_gaps(&gaps, starts_at, ends_at));
        }

        let gaps = self.fetch_ledger_gaps(starts_at, ends_at, now).await?;
        Ok(clip_gaps(&gaps, starts_at, ends_at))
    }

    async fn fetch_ledger_gaps(
        &self,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Vec<ReceivingGap>, sqlx::Error> {
        let ledger = read_receiving_ledger(&self.pool, starts_at, ends_at).await;
        let ledger = ledger.inspect_err(|error| self.say_unread(error))?;
        let loss = read_ingest_loss_periods(&self.pool, starts_at, ends_at).await;
        let loss = loss.inspect_err(|error| self.say_unread(error))?;
        let latest = ledger.latest_receiving_at;
        let receiving = gaps_from_periods(&ledger.periods, latest, self.running_since, now);
        Ok(with_loss_gaps(&receiving, &loss))
    }

    async fn get_backlog_gap(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<ReceivingGap>, sqlx::Error> {
        let allowance = ChronoDuration::milliseconds(INGEST_BACKLOG_ALLOWANCE_MS);
        let since = self.read_backlog(now).await?;
        Ok(since
            .filter(|since| now - *since > allowance)
            .map(|since| ReceivingGap {
                starts_at: since,
                ends_at: now,
                reason: ReceivingGapReason::CatchingUp,
            }))
    }

    async fn read_backlog(&self, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        let now_ms = now.timestamp_millis();
        if self.backlog_cache_ttl_ms > 0 {
            let cached = self.cache.lock().backlog.clone();
            if let Some(cached) = cached {
                if now_ms >= cached.read_at_ms
                    && now_ms - cached.read_at_ms < self.backlog_cache_ttl_ms
                {
                    return Ok(cached.oldest_waiting_since);
                }
            }
        }
        let oldest = oldest_waiting_ingest_job(&self.pool, now).await;
        let oldest = oldest.inspect_err(|error| self.say_unread(error))?;
        if self.backlog_cache_ttl_ms > 0 {
            self.cache.lock().backlog = Some(CachedBacklog {
                read_at_ms: now_ms,
                oldest_waiting_since: oldest,
            });
        }
        Ok(oldest)
    }

    /// Says why nothing is called silent, once in [`SAID_EVERY`]: every monitor asks.
    fn say_unread(&self, error: &sqlx::Error) {
        let mut cache = self.cache.lock();
        let is_said = |at: Instant| at.elapsed() < SAID_EVERY;
        if cache.said_unread_at.is_some_and(is_said) {
            return;
        }
        cache.said_unread_at = Some(Instant::now());
        drop(cache);
        tracing::warn!(
            %error,
            "it could not be read when OneUptime itself was not receiving, so nothing is called silent or offline until it can"
        );
    }
}

/// Measures silence excluding time OneUptime itself was not receiving
/// (`ReceivingSilence.ts`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ReceivingSilence;

impl ReceivingSilence {
    /// Measures silence between `last_heard_at` and `now` against `threshold_in_minutes`, of
    /// somebody who `comes_back` like this after an outage of OneUptime.
    ///
    /// Fast path: when wall-clock silence is already strictly below `threshold_in_minutes`,
    /// no gap can increase it, so `coverage` is not queried.
    pub async fn measure(
        coverage: Option<&ReceivingCoverage>,
        last_heard_at: DateTime<Utc>,
        now: DateTime<Utc>,
        threshold_in_minutes: f64,
        comes_back: ComesBack,
    ) -> Result<MeasuredSilence, sqlx::Error> {
        let (from, to) = (last_heard_at.min(now), last_heard_at.max(now));
        let is_long = minutes_between(from, to) as f64 >= threshold_in_minutes;
        let gaps = match coverage.filter(|_| is_long) {
            Some(coverage) => coverage.get_gaps(from, to, now).await?,
            None => Vec::new(),
        };
        // More than a year is as good as one here.
        let window = ChronoDuration::minutes(threshold_in_minutes.clamp(0.0, 525_600.0) as i64);
        Ok(MeasuredSilence::beside(&gaps, from, to, window, comes_back))
    }

    /// Formats the root-cause sentence matching Node's `ReceivingSilence.describe`.
    pub fn describe(silence: &MeasuredSilence, verb: &str, what: &str) -> String {
        let last_heard = format!("It was {verb} {} minutes ago", silence.wall_minutes);
        if silence.not_receiving_minutes <= 0 {
            format!("{last_heard}.")
        } else {
            format!(
                "{last_heard}, {} of them while OneUptime was not receiving {what}, which do not count.",
                silence.not_receiving_minutes
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::testing::fresh_pool;
    use ou_testkit::CapturedLog;
    use sqlx::AssertSqlSafe;
    use std::error::Error;

    fn ts(minutes: i64) -> DateTime<Utc> {
        let base = DateTime::from_timestamp_millis(1_775_000_000_000).unwrap_or_else(Utc::now);
        base + ChronoDuration::minutes(minutes)
    }

    /// What cannot be read is an error, never "OneUptime was not away", and it is read anew when
    /// it is asked for again. The log says why nothing is called silent, once.
    #[tokio::test]
    async fn what_cannot_be_read_is_an_error_and_is_read_again() -> Result<(), Box<dyn Error>> {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        let now = Utc::now();
        let three_hours_ago = now - ChronoDuration::hours(3);
        record_receiving_heartbeat_at(&pool, three_hours_ago).await?;
        record_receiving_heartbeat_at(&pool, now).await?;
        let coverage = ReceivingCoverage::new(pool.clone());
        let log = CapturedLog::default();
        let listening = log.listen();
        for table in [
            "InstanceReceivingPeriod",
            "InstanceIngestLossPeriod",
            "ou_jobs",
        ] {
            let away = format!(r#"ALTER TABLE "{table}" RENAME TO "Away""#);
            sqlx::query(AssertSqlSafe(away)).execute(&pool).await?;
            for _ in 0..2 {
                let since = coverage.get_silence_cutoff(5, now).await;
                assert!(since.is_err(), "{table}: {since:?}");
                let silence = ReceivingSilence::measure(
                    Some(&coverage),
                    three_hours_ago,
                    now,
                    5.0,
                    ComesBack::SOON,
                );
                let silence = silence.await;
                assert!(silence.is_err(), "{table}: {silence:?}");
            }
            let back = format!(r#"ALTER TABLE "Away" RENAME TO "{table}""#);
            sqlx::query(AssertSqlSafe(back)).execute(&pool).await?;
        }
        assert!(coverage.get_silence_cutoff(5, now).await? < three_hours_ago);
        drop(listening);

        let lines = log.lines();
        let said = |line: &&String| line.contains("nothing is called silent or offline");
        assert_eq!(lines.iter().filter(said).count(), 1, "{lines:?}");
        Ok(())
    }

    #[test]
    fn gaps_from_periods_emits_not_receiving_and_reconnect_grace() {
        let periods = vec![
            ReceivingPeriod {
                started_at: ts(0),
                last_receiving_at: ts(10),
            },
            ReceivingPeriod {
                started_at: ts(20),
                last_receiving_at: ts(30),
            },
        ];
        let gaps = gaps_from_periods(&periods, Some(ts(30)), ts(0), ts(30));
        assert_eq!(gaps.len(), 2);
        assert_eq!(gaps[0].reason, ReceivingGapReason::NotReceiving);
        assert_eq!(gaps[0].starts_at, ts(10));
        assert_eq!(gaps[0].ends_at, ts(20));
        assert_eq!(gaps[1].reason, ReceivingGapReason::Reconnecting);
        assert_eq!(gaps[1].starts_at, ts(20));
        assert_eq!(gaps[1].ends_at, ts(22));
    }

    #[test]
    fn gaps_from_periods_caps_open_gap_at_one_hour() {
        let periods = vec![ReceivingPeriod {
            started_at: ts(0),
            last_receiving_at: ts(10),
        }];
        let gaps = gaps_from_periods(&periods, Some(ts(10)), ts(0), ts(130));
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].reason, ReceivingGapReason::NotReceiving);
        assert_eq!(gaps[0].starts_at, ts(10));
        assert_eq!(gaps[0].ends_at, ts(70));
    }

    /// A server that starts long after the last record was off, or all of OneUptime was. It
    /// believes the gap for an hour from its start.
    #[test]
    fn an_open_gap_is_believed_for_an_hour_after_the_server_started() {
        let periods = [ReceivingPeriod {
            started_at: ts(0),
            last_receiving_at: ts(10),
        }];
        for (now, ends_at) in [(302, 302), (359, 359), (400, 360)] {
            let gaps = gaps_from_periods(&periods, Some(ts(10)), ts(300), ts(now));
            assert_eq!(gaps.len(), 1, "{now}");
            assert_eq!(gaps[0].reason, ReceivingGapReason::NotReceiving);
            assert_eq!((gaps[0].starts_at, gaps[0].ends_at), (ts(10), ts(ends_at)));
        }
    }

    #[test]
    fn normalize_resolves_overlap_by_priority() {
        let gaps = vec![
            ReceivingGap {
                starts_at: ts(0),
                ends_at: ts(20),
                reason: ReceivingGapReason::CatchingUp,
            },
            ReceivingGap {
                starts_at: ts(5),
                ends_at: ts(15),
                reason: ReceivingGapReason::NotReceiving,
            },
            ReceivingGap {
                starts_at: ts(12),
                ends_at: ts(18),
                reason: ReceivingGapReason::Reconnecting,
            },
        ];
        let normalized = normalize_gaps(&gaps);
        assert_eq!(normalized.len(), 4);
        assert_eq!(normalized[0].reason, ReceivingGapReason::CatchingUp);
        assert_eq!(
            (normalized[0].starts_at, normalized[0].ends_at),
            (ts(0), ts(5))
        );
        assert_eq!(normalized[1].reason, ReceivingGapReason::NotReceiving);
        assert_eq!(
            (normalized[1].starts_at, normalized[1].ends_at),
            (ts(5), ts(15))
        );
        assert_eq!(normalized[2].reason, ReceivingGapReason::Reconnecting);
        assert_eq!(
            (normalized[2].starts_at, normalized[2].ends_at),
            (ts(15), ts(18))
        );
        assert_eq!(normalized[3].reason, ReceivingGapReason::CatchingUp);
        assert_eq!(
            (normalized[3].starts_at, normalized[3].ends_at),
            (ts(18), ts(20))
        );
    }

    #[test]
    fn receiving_window_start_walks_past_outage() {
        // Outage from t=10 to t=20 (10 minutes). At t=25 we need 10 receiving minutes:
        // 5 min in [20, 25], skip [10, 20], 5 min in [5, 10] -> start is t=5!
        let gaps = vec![ReceivingGap {
            starts_at: ts(10),
            ends_at: ts(20),
            reason: ReceivingGapReason::NotReceiving,
        }];
        let start = get_receiving_window_start(&gaps, ts(25), 10 * 60_000, None);
        assert_eq!(start, ts(5));
        assert_eq!(get_receiving_ms(&gaps, ts(5), ts(25)), 10 * 60_000);
    }

    #[test]
    fn describe_matches_node_wording() {
        let plain = MeasuredSilence {
            wall_minutes: 25,
            receiving_minutes: 25,
            not_receiving_minutes: 0,
            minutes_before_outage: None,
        };
        assert_eq!(
            ReceivingSilence::describe(&plain, "received", "requests"),
            "It was received 25 minutes ago."
        );
        let with_gap = MeasuredSilence {
            wall_minutes: 25,
            receiving_minutes: 13,
            not_receiving_minutes: 12,
            minutes_before_outage: None,
        };
        assert_eq!(
            ReceivingSilence::describe(&with_gap, "received", "requests"),
            "It was received 25 minutes ago, 12 of them while OneUptime was not receiving requests, which do not count."
        );
    }
}
