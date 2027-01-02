//! What a database's engine reported, read from the metrics its collector sends and stored on the
//! database with the verdict its alert templates give: Node's `DatabaseEngineReadingsScan`, the
//! metrics ingest's `bufferDatabaseEngineReadings` and `flushDatabaseEngineReadings`, and
//! `DatabaseServerService.recordEngineReadings`.
//!
//! Each resource the ingest found a database for adds its datapoints of the queries the
//! templates read ([`reading_queries`]), per database and reporting instance (the members of a
//! replica set share one database). Once the batch's rows are stored, each instance's values are
//! merged into the database's `engineReadings`, judged, and written with `engineReadingsAt` and
//! `engineHealth`: at most once a minute per database and instance, and never failing the batch.

use crate::inventory::heartbeat;
use crate::inventory::snapshot_throttle::{
    compute_fingerprint, with_jitter, FingerprintPart, SnapshotThrottle,
};
use crate::kept_names::in_a_key;
use crate::otlp_codec::{AnyValue, KeyValue, NumberValue, ScopeMetrics};
use crate::ttl_cache::TtlCache;
use chrono::{DateTime, Utc};
use ou_config::js::number_to_string;
use ou_databases::engine_readings::{
    instance_name, merge_readings, reading_metric_names, reading_queries, Aggregation,
};
use ou_databases::health::judge_readings;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// The throttle namespace the ingest's flush is gated by (`"db-engine-readings"`).
pub const SNAPSHOT_NAMESPACE: &str = "db-engine-readings";
/// `ENGINE_READINGS_CACHE_NAMESPACE`: the readings' own gate, one write per database and
/// instance per window.
pub const ENGINE_READINGS_CACHE_NAMESPACE: &str = "database-server-engine-readings";
/// `ENGINE_READINGS_WINDOW_SECONDS`.
pub const ENGINE_READINGS_WINDOW_SECONDS: u64 = 60;
const MEMO_MAX_ENTRIES: usize = 10_000;

static MEMO: LazyLock<Mutex<TtlCache<bool>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MEMO_MAX_ENTRIES)));

/// What one query's matching datapoints add up to (`DatabaseEngineReadingAccumulator`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Accumulator {
    /// Their sum.
    pub sum: f64,
    /// How many.
    pub count: u64,
    /// The lowest.
    pub min: f64,
    /// The highest.
    pub max: f64,
}

/// By reading key.
pub type Accumulators = BTreeMap<String, Accumulator>;

/// `readAttribute`: the first attribute of `key`, as text.
fn read_attribute(attributes: &[KeyValue], key: &str) -> Option<String> {
    let attribute = attributes.iter().find(|attribute| attribute.key == key)?;
    match &attribute.value {
        AnyValue::String(text) => Some(text.clone()),
        AnyValue::Int(number) => Some(number.to_string()),
        AnyValue::Double(number) => Some(number_to_string(*number)),
        AnyValue::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn add_value(accumulators: &mut Accumulators, key: &str, value: f64) {
    match accumulators.get_mut(key) {
        Some(existing) => {
            existing.sum += value;
            existing.count += 1;
            existing.min = existing.min.min(value);
            existing.max = existing.max.max(value);
        }
        None => {
            accumulators.insert(
                key.to_string(),
                Accumulator {
                    sum: value,
                    count: 1,
                    min: value,
                    max: value,
                },
            );
        }
    }
}

/// `accumulateDatabaseEngineReadings`: adds one resource's datapoints to `accumulators`, by
/// reading key: those of a query's metric whose attributes hold the ones it pins. How many
/// datapoints a query read.
pub fn accumulate(accumulators: &mut Accumulators, scope_metrics: &[ScopeMetrics]) -> usize {
    let names = reading_metric_names();
    let queries = reading_queries();
    let mut read = 0;
    for metric in scope_metrics.iter().flat_map(|scope| &scope.metrics) {
        if !names.contains(&metric.name) {
            continue;
        }
        let points = metric.data.number_points();
        for query in queries
            .iter()
            .filter(|query| query.metric_name == metric.name)
        {
            for point in points {
                let pinned = query.attributes.iter().all(|(key, value)| {
                    read_attribute(&point.attributes, key).as_deref() == Some(value.as_str())
                });
                if !pinned {
                    continue;
                }
                let value = match point.value {
                    Some(NumberValue::Int(number)) => number as f64,
                    Some(NumberValue::Double(number)) if number.is_finite() => number,
                    _ => continue,
                };
                add_value(accumulators, &query.key, value);
                read += 1;
            }
        }
    }
    read
}

/// JavaScript's `Math.round(value * 1e6) / 1e6`: half rounds up.
fn round6(value: f64) -> f64 {
    (value * 1_000_000.0 + 0.5).floor() / 1_000_000.0
}

/// `finishDatabaseEngineReadings`: the values a batch's datapoints come to, each folded by its
/// query's aggregation.
pub fn finish(accumulators: &Accumulators) -> BTreeMap<String, f64> {
    let aggregations: BTreeMap<&str, Aggregation> = reading_queries()
        .iter()
        .map(|query| (query.key.as_str(), query.aggregation))
        .collect();
    accumulators
        .iter()
        .filter_map(|(key, accumulator)| {
            let value = match aggregations.get(key.as_str())? {
                Aggregation::Sum => accumulator.sum,
                Aggregation::Count => accumulator.count as f64,
                Aggregation::Max => accumulator.max,
                Aggregation::Min => accumulator.min,
                Aggregation::Avg if accumulator.count > 0 => {
                    accumulator.sum / accumulator.count as f64
                }
                Aggregation::Avg => 0.0,
            };
            value
                .is_finite()
                .then(|| (key.clone(), round6(value)))
                .filter(|(_, value)| value.is_finite())
        })
        .collect()
}

/// `getDatabaseEngineReadingsInstanceFromAttributes`: the instance a resource names, its
/// `server.address` and `server.port`.
pub fn instance_of(resource_attributes: &[KeyValue]) -> String {
    instance_name(
        read_attribute(resource_attributes, "server.address").as_deref(),
        read_attribute(resource_attributes, "server.port").as_deref(),
    )
}

/// A metrics batch's readings so far, by database and then by reporting instance.
#[derive(Debug, Default)]
pub struct EngineReadingsBatch {
    by_database: BTreeMap<String, BTreeMap<String, Accumulators>>,
}

impl EngineReadingsBatch {
    /// `bufferDatabaseEngineReadings`: one resource of a database's telemetry, read for the
    /// queries its templates read. A resource that carries none of them adds nothing.
    pub fn observe(
        &mut self,
        database_id: &str,
        resource_attributes: &[KeyValue],
        scope_metrics: &[ScopeMetrics],
    ) {
        let instance = instance_of(resource_attributes);
        let mut accumulators = self
            .by_database
            .get(database_id)
            .and_then(|by_instance| by_instance.get(&instance))
            .cloned()
            .unwrap_or_default();
        if accumulate(&mut accumulators, scope_metrics) == 0 {
            return;
        }
        self.by_database
            .entry(database_id.to_string())
            .or_default()
            .insert(instance, accumulators);
    }

    /// Whether the batch read nothing.
    pub fn is_empty(&self) -> bool {
        self.by_database.is_empty()
    }

    /// `flushDatabaseEngineReadings`: each database's readings of this batch, stored on it once
    /// the rows have landed. Best effort: a failure is logged, and the next batch writes.
    pub async fn flush(self, pool: &PgPool, throttle: &SnapshotThrottle) {
        for (database_id, by_instance) in self.by_database {
            for (instance, accumulators) in by_instance {
                let values = finish(&accumulators);
                if values.is_empty() {
                    continue;
                }
                let keys = Value::from(values.keys().cloned().collect::<Vec<_>>());
                let selection = throttle
                    .filter_due(
                        SNAPSHOT_NAMESPACE,
                        vec![()],
                        |_| format!("{database_id}:{instance}"),
                        |_| compute_fingerprint(&[FingerprintPart::Json(&keys)]),
                    )
                    .await;
                if selection.due.is_empty() {
                    continue;
                }
                // A write that could not be made lets the next batch try at once. (Node kept the
                // throttle's claim even then, so the retry its own gate allowed waited a window.)
                match record_engine_readings(pool, &database_id, &instance, &values, Utc::now())
                    .await
                {
                    Recorded::Failed => selection.release().await,
                    Recorded::Written | Recorded::NotWritten => selection.commit(),
                }
            }
        }
    }
}

/// What came of [`record_engine_readings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    /// The row holds the readings.
    Written,
    /// Nothing to write, a window already written, no such row, or a row another writer held.
    NotWritten,
    /// The write could not be made; its window is open again.
    Failed,
}

/// `DatabaseServerService.recordEngineReadings`: one instance's readings merged into the
/// database's, judged by its engine's templates, and written with the verdict - at most once per
/// database and instance a window (a reading moves on every scrape, so only the window bounds
/// the writes). Hook-free, and a row another writer holds is left to the next window. Never
/// fails the batch: a write that could not be made is logged and re-opens the window.
pub async fn record_engine_readings(
    pool: &PgPool,
    database_id: &str,
    instance: &str,
    values: &BTreeMap<String, f64>,
    now: DateTime<Utc>,
) -> Recorded {
    if values.is_empty() {
        return Recorded::NotWritten;
    }
    let gate_key = format!("{database_id}:{}", in_a_key(instance));
    {
        let mut memo = MEMO.lock();
        if memo.get(&gate_key, Instant::now()).is_some() {
            return Recorded::NotWritten;
        }
        memo.set(
            &gate_key,
            true,
            Duration::from_secs(ENGINE_READINGS_WINDOW_SECONDS),
            Instant::now(),
        );
    }
    let cache_key = format!("{ENGINE_READINGS_CACHE_NAMESPACE}-{gate_key}");
    // A cache that does not answer lets the write through.
    let admitted = heartbeat::claim_once(
        &cache_key,
        Duration::from_secs(with_jitter(ENGINE_READINGS_WINDOW_SECONDS)),
    )
    .await
    .unwrap_or(true);
    if !admitted {
        return Recorded::NotWritten;
    }
    match write_readings(pool, database_id, instance, values, now).await {
        Ok(true) => Recorded::Written,
        Ok(false) => Recorded::NotWritten,
        Err(error) => {
            // Re-open the window, so the next batch tries again.
            MEMO.lock().delete(&gate_key);
            heartbeat::release_claims(&[&cache_key]).await;
            tracing::warn!(
                "DatabaseServerService: could not record the engine readings of database {database_id}: {error}"
            );
            Recorded::Failed
        }
    }
}

async fn write_readings(
    pool: &PgPool,
    database_id: &str,
    instance: &str,
    values: &BTreeMap<String, f64>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "dbSystem", "engineReadings" FROM "DatabaseServer"
           WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(database_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let engine: Option<String> = row.try_get("dbSystem")?;
    let existing: Option<Value> = row.try_get("engineReadings")?;
    let now = DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now);
    let readings = merge_readings(&existing.unwrap_or(Value::Null), instance, values, now);
    let readings = readings.to_json();
    let verdict = judge_readings(engine.as_deref(), &readings, now)
        .verdict()
        .map(|verdict| verdict.as_str());
    // Telemetry about the database, not an edit of its record: "updatedAt" is left as it is.
    let updated: Option<String> = sqlx::query_scalar(
        r#"WITH "updated" AS (UPDATE "DatabaseServer"
             SET "engineReadings" = $1, "engineReadingsAt" = $2, "engineHealth" = $3
             WHERE "_id" IN (SELECT "_id" FROM "DatabaseServer" WHERE "_id" = $4::uuid
                             FOR UPDATE SKIP LOCKED)
             RETURNING "_id")
           SELECT "_id"::text FROM "updated""#,
    )
    .bind(&readings)
    .bind(now)
    .bind(verdict)
    .bind(database_id)
    .fetch_optional(pool)
    .await?;
    Ok(updated.is_some())
}

/// Forgets this process's windows (tests).
#[cfg(any(test, feature = "testkit"))]
pub fn clear_memo() {
    *MEMO.lock() = TtlCache::new(MEMO_MAX_ENTRIES);
}
