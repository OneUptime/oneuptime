//! Telemetry OneUptime answered 2xx and then could not store, recorded as lost (Node's
//! `TelemetryIngestLoss` and `InstanceIngestLossPeriodService.recordLoss`, at 9d77202ce4e).
//!
//! A loss is written to the `InstanceIngestLossPeriod` ledger, which [`ReceivingCoverage`]
//! reads as time OneUptime was not receiving: a check that rests on silence does not hold that
//! time against a resource, and OneUptime Health shows it. Losses come in floods, so they are
//! gathered in the process and written as one stretch at most every [`FLUSH_INTERVAL`]: the
//! earliest arrival among them, up to now, with how many batches were lost and how many times each
//! reason was the cause. Recording never fails and never waits on the database; a write that
//! fails keeps what it carried for the next one. Each write is logged at error: it is data
//! OneUptime accepted and lost.
//!
//! [`ReceivingCoverage`]: crate::receiving_coverage::ReceivingCoverage

use crate::receiving_coverage::RECEIVING_GAP_THRESHOLD_MS;
use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::{Mutex, RwLock};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// The most often a stretch is written (`FLUSH_INTERVAL_MS`).
pub const FLUSH_INTERVAL: Duration = Duration::from_secs(5);
/// ClickHouse kept refusing a batch's rows (`TelemetryIngestLossReason.StorageRefused`).
pub const STORAGE_REFUSED: &str = "storage-refused";
/// The most a stretch counts (`MAX_COUNT`).
pub const MAX_LOSS_COUNT: i64 = 1_000_000_000_000_000;

/// What is gathered and not yet written.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pending {
    earliest_received_at: DateTime<Utc>,
    lost_batches: i64,
    reasons: BTreeMap<String, i64>,
}

impl Pending {
    fn join(&mut self, other: Pending) {
        self.earliest_received_at = self.earliest_received_at.min(other.earliest_received_at);
        self.lost_batches = (self.lost_batches + other.lost_batches).min(MAX_LOSS_COUNT);
        for (reason, count) in other.reasons {
            let kept = self.reasons.entry(reason).or_insert(0);
            *kept = (*kept + count).min(MAX_LOSS_COUNT);
        }
    }
}

/// The ledger of lost telemetry, as this process gathers and writes it.
#[derive(Debug)]
pub struct IngestLossLedger {
    pool: PgPool,
    pending: Mutex<Option<Pending>>,
    armed: Mutex<bool>,
    writing: tokio::sync::Mutex<()>,
    myself: Weak<Self>,
}

impl IngestLossLedger {
    /// The ledger on `pool`.
    pub fn new(pool: PgPool) -> Arc<Self> {
        Arc::new_cyclic(|myself| Self {
            pool,
            pending: Mutex::new(None),
            armed: Mutex::new(false),
            writing: tokio::sync::Mutex::new(()),
            myself: myself.clone(),
        })
    }

    /// `batches` batches that reached OneUptime from `received_at` on were lost for `reason`.
    /// Never fails and never waits.
    pub fn record(&self, received_at: DateTime<Utc>, reason: &str, batches: usize) {
        let batches = i64::try_from(batches)
            .unwrap_or(MAX_LOSS_COUNT)
            .min(MAX_LOSS_COUNT);
        let lost = Pending {
            earliest_received_at: received_at.min(Utc::now()),
            lost_batches: batches,
            reasons: BTreeMap::from([(reason.to_string(), batches)]),
        };
        {
            let mut pending = self.pending.lock();
            match pending.as_mut() {
                Some(gathered) => gathered.join(lost),
                None => *pending = Some(lost),
            }
        }
        self.arm();
    }

    /// Writes what was gathered a moment from now, on the runtime it is asked from.
    fn arm(&self) {
        {
            let mut armed = self.armed.lock();
            if *armed {
                return;
            }
            *armed = true;
        }
        let (Ok(runtime), Some(ledger)) =
            (tokio::runtime::Handle::try_current(), self.myself.upgrade())
        else {
            *self.armed.lock() = false;
            return;
        };
        runtime.spawn(async move {
            tokio::time::sleep(FLUSH_INTERVAL).await;
            *ledger.armed.lock() = false;
            ledger.flush().await;
        });
    }

    /// Writes what was gathered as one stretch, and waits for it: at shutdown, and by the timer.
    /// A write that fails keeps what it carried for the next one.
    pub async fn flush(&self) {
        let _writing = self.writing.lock().await;
        let Some(lost) = self.pending.lock().take() else {
            return;
        };
        match record_ingest_loss(
            &self.pool,
            lost.earliest_received_at,
            lost.lost_batches,
            &lost.reasons,
        )
        .await
        {
            Ok(_) => {
                let reasons: Vec<String> = lost
                    .reasons
                    .iter()
                    .map(|(reason, count)| format!("{reason}: {count}"))
                    .collect();
                // Data OneUptime accepted and lost: an error, never a line LOG_LEVEL=ERROR drops.
                tracing::error!(
                    "TelemetryIngestLoss: of the telemetry that reached OneUptime from {} on, {} batches could not be stored ({}). That time is recorded as time OneUptime was not receiving, so checks that rest on silence do not hold it against any resource, and OneUptime Health in the Admin Dashboard shows it.",
                    lost.earliest_received_at
                        .to_rfc3339_opts(SecondsFormat::Millis, true),
                    lost.lost_batches,
                    reasons.join(", ")
                );
            }
            Err(error) => {
                tracing::error!(
                    %error,
                    "TelemetryIngestLoss: could not record lost telemetry in the ledger; trying again with the next flush."
                );
                {
                    let mut pending = self.pending.lock();
                    match pending.as_mut() {
                        Some(gathered) => gathered.join(lost),
                        None => *pending = Some(lost),
                    }
                }
                self.arm();
            }
        }
    }

    /// Whether anything is gathered and not yet written.
    pub fn has_pending(&self) -> bool {
        self.pending.lock().is_some()
    }
}

/// The process's ledger.
static LEDGER: RwLock<Option<Arc<IngestLossLedger>>> = parking_lot::const_rwlock(None);

/// Puts `ledger` in place for the process, or takes it away with `None`; the one it replaces.
pub fn install(ledger: Option<Arc<IngestLossLedger>>) -> Option<Arc<IngestLossLedger>> {
    std::mem::replace(&mut *LEDGER.write(), ledger)
}

/// The process's ledger, if one is in place.
pub fn installed() -> Option<Arc<IngestLossLedger>> {
    LEDGER.read().clone()
}

/// Batches that reached OneUptime from `earliest_received_at` on were lost just now
/// (`InstanceIngestLossPeriodService.recordLoss`): the current stretch, one a loss was recorded in
/// within [`RECEIVING_GAP_THRESHOLD_MS`], is extended back to them and up to now, or a new one is
/// started, adding `lost_batches` and each reason's count to what the stretch already counts. A
/// stretch begun without a count of its batches keeps none. One statement, on the database's
/// clock, so any number of servers record losses at once. Whether it started a new stretch.
pub async fn record_ingest_loss(
    pool: &PgPool,
    earliest_received_at: DateTime<Utc>,
    lost_batches: i64,
    reasons: &BTreeMap<String, i64>,
) -> Result<bool, sqlx::Error> {
    let reasons: Map<String, Value> = reasons
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|(reason, count)| (reason.clone(), Value::from((*count).min(MAX_LOSS_COUNT))))
        .collect();
    let row = sqlx::query(
        r#"WITH "fresh" AS (
          SELECT "_id" FROM "InstanceIngestLossPeriod"
          WHERE "deletedAt" IS NULL
            AND "lastLostAt" >= now() - make_interval(secs => $2)
          ORDER BY "lastLostAt" DESC
          LIMIT 1
        ), "extended" AS (
          UPDATE "InstanceIngestLossPeriod" AS "period"
          SET "startedAt" = LEAST("period"."startedAt", $1::timestamptz),
              "lastLostAt" = GREATEST("period"."lastLostAt", now()),
              "lostBatches" = CASE
                WHEN $3::bigint IS NULL OR "period"."lostBatches" IS NULL
                  THEN "period"."lostBatches"
                ELSE LEAST(
                  "period"."lostBatches"::numeric + $3::numeric,
                  $5::numeric
                )::bigint
              END,
              "reasons" = CASE
                WHEN $4::jsonb IS NULL THEN "period"."reasons"
                ELSE (
                  SELECT COALESCE(
                    jsonb_object_agg("counted"."reason", "counted"."count"),
                    '{}'::jsonb
                  )
                  FROM (
                    SELECT "each"."key" AS "reason",
                      LEAST(SUM("each"."value"), $5::numeric)::bigint AS "count"
                    FROM (
                      SELECT "key", "value"::numeric AS "value"
                      FROM jsonb_each_text(COALESCE("period"."reasons", '{}'::jsonb))
                      WHERE "value" ~ '^[0-9]{1,16}$'
                      UNION ALL
                      SELECT "key", "value"::numeric AS "value"
                      FROM jsonb_each_text($4::jsonb)
                      WHERE "value" ~ '^[0-9]{1,16}$'
                    ) AS "each"
                    GROUP BY "each"."key"
                  ) AS "counted"
                )
              END,
              "updatedAt" = now()
          FROM "fresh"
          WHERE "period"."_id" = "fresh"."_id"
          RETURNING "period"."_id"
        ), "started" AS (
          INSERT INTO "InstanceIngestLossPeriod" ("startedAt", "lastLostAt", "lostBatches", "reasons", "version",
              "createdByActorType")
          SELECT LEAST($1::timestamptz, now()), now(), $3::bigint, $4::jsonb, 1, 'System'
          WHERE NOT EXISTS (SELECT 1 FROM "extended")
          RETURNING "_id"
        )
        SELECT (SELECT COUNT(*) FROM "started")::int AS "startedCount""#,
    )
    .bind(earliest_received_at)
    .bind((RECEIVING_GAP_THRESHOLD_MS / 1000) as f64)
    .bind(lost_batches.clamp(0, MAX_LOSS_COUNT))
    .bind(Value::Object(reasons))
    .bind(MAX_LOSS_COUNT)
    .fetch_one(pool)
    .await?;
    Ok(row.try_get::<i32, _>("startedCount")? > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    #[test]
    fn losses_gathered_add_their_batches_and_reasons_from_the_earliest() {
        let now = Utc::now();
        let mut gathered = Pending {
            earliest_received_at: now,
            lost_batches: 2,
            reasons: BTreeMap::from([(STORAGE_REFUSED.to_string(), 2)]),
        };
        gathered.join(Pending {
            earliest_received_at: now - ChronoDuration::minutes(3),
            lost_batches: 3,
            reasons: BTreeMap::from([
                (STORAGE_REFUSED.to_string(), 1),
                ("scrub-rules-unreadable".to_string(), 2),
            ]),
        });
        assert_eq!(
            gathered.earliest_received_at,
            now - ChronoDuration::minutes(3)
        );
        assert_eq!(gathered.lost_batches, 5);
        assert_eq!(gathered.reasons[STORAGE_REFUSED], 3);
        assert_eq!(gathered.reasons["scrub-rules-unreadable"], 2);
    }
}
