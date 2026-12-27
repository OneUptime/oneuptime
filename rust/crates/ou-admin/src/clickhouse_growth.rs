//! When each of ClickHouse's disks fills, at what a day of telemetry takes and
//! how long it stays (Node's `ClickhouseGrowth.ts` and `ClickhouseDiskForecasts.ts`,
//! #12799 / #15614).
//!
//! ClickHouse already knows what each day of telemetry takes. OneUptime's
//! telemetry tables are partitioned by the day of their rows, and `system.parts`
//! says what each partition holds on each disk, and the latest expiry of its
//! rows ([`PartitionFootprint`]). Each disk is forecast from its partitions
//! first where they tell enough (at least three complete days on the disk), and
//! from its hourly samples otherwise.
//!
//! The partitions are read one read at a time and kept for ten minutes, and for
//! six hours when a read fails or is slower than its caller waits: a disk
//! forecast to fill soon stays so through a slow ClickHouse rather than flipping
//! healthy for one refresh.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::watch;

use crate::clickhouse_retention::{
    day_start_ms, read_partition_footprint, PartitionFootprint, RETENTION_GRACE_DAYS,
};
use crate::instance_capacity::{
    clickhouse_disk_scope, sample_forecast, series_key, to_forecast_with_settles_at, CapacityCheck,
    CapacityForecast, ForecastBasis, Growth, TrendPoint, GROWTH_FORECAST_MAXIMUM_DAYS,
};
use crate::instance_capacity_read::read_trends;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const DAY_MS_F64: f64 = 86_400_000.0;

/// Complete UTC days averaged to measure a day of telemetry (`CLICKHOUSE_GROWTH_WINDOW_DAYS`).
pub const CLICKHOUSE_GROWTH_WINDOW_DAYS: usize = 7;

/// Minimum complete UTC days on a disk to forecast from partitions (`CLICKHOUSE_GROWTH_MINIMUM_DAYS`).
pub const CLICKHOUSE_GROWTH_MINIMUM_DAYS: usize = 3;

/// A table whose rows all expire within half a day of their partition's day is
/// partitioned by expiry day (`RumSessionChunk`, `ProfileStack`), not write day.
const EXPIRY_DAY_PARTITION_MS: i64 = DAY_MS / 2;

/// The headers of session replays, by the day they began. One that is pinned is kept for as long
/// as its pin, which may have no end, and says nothing about how long the others stay.
const SESSION_REPLAY_HEADERS: &str = "RumSessionV1Local";

/// The longest retention an application may give its session replays: 90 days.
const LONGEST_SESSION_REPLAY_RETENTION_MS: i64 = 90 * DAY_MS;

/// How long a fresh read of `system.parts` is reused (`PARTITIONS_FRESH_MS` = 10 min).
pub const PARTITIONS_FRESH_MS: i64 = 10 * 60 * 1000;

/// How long the last successful read of `system.parts` is kept when a later read
/// fails or exceeds the caller's wait (`PARTITIONS_KEPT_ON_FAILURE_MS` = 6 hours).
pub const PARTITIONS_KEPT_ON_FAILURE_MS: i64 = 6 * 60 * 60 * 1000;

/// Maximum duration for reading `system.parts` across the cluster + standalone fallback
/// (`PARTITIONS_READ_TIMEOUT_MS` = 25s).
pub const PARTITIONS_READ_TIMEOUT: Duration = Duration::from_secs(25);

/// How long OneUptime Health waits for ClickHouse's partitions before falling back
/// to the last kept ones (`CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT_MS` = 3s).
pub const CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT: Duration = Duration::from_secs(3);

/// Partition-based growth forecast for one ClickHouse disk (`ClickhouseDiskGrowth`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClickhouseDiskGrowth {
    /// When the disk fills (`Full`, `Days(d)`, `NotGrowing`, or `NotEnoughHistory`).
    pub forecast: Growth,
    /// Mean bytes per day across daily-partitioned tables; `None` when too few days tell.
    pub bytes_per_day: Option<f64>,
    /// What disk usage settles at under current rate and retention; `None` when it does
    /// not settle (e.g. no TTL or retention late) or cannot be told.
    pub settles_at_in_bytes: Option<f64>,
}

/// Input describing one local writable ClickHouse disk (`ClickhouseDiskForecastInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClickhouseDiskForecastInput {
    pub host: String,
    pub disk_name: String,
    pub used_in_bytes: f64,
    pub total_in_bytes: f64,
}

/// One disk's forecast and 30-day sample trend (`ClickhouseDiskOutlook`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClickhouseDiskOutlook {
    pub forecast: CapacityForecast,
    pub trend: Vec<TrendPoint>,
}

/// Inputs used to compute all disks' outlooks (`ClickhouseDiskForecastReads`).
#[derive(Debug, Clone, Default)]
pub struct ClickhouseDiskForecastReads {
    /// Partition footprints across replicas, or `None` when unread and nothing kept.
    pub partitions: Option<Vec<PartitionFootprint>>,
    /// Hourly sample trends keyed by [`series_key`].
    pub trends: HashMap<String, Vec<TrendPoint>>,
    /// `true` when the caller did not wait for the first partition read and none were kept:
    /// no disk is forecast on this look.
    pub is_still_reading: bool,
}

/// Canonical disk key matching Node's `getClickhouseDiskKey`.
pub fn clickhouse_disk_key(host: &str, disk: &str) -> String {
    format!("{host}\n{disk}")
}

#[derive(Default)]
struct TableDays {
    bytes_by_age: HashMap<usize, f64>,
    longest_kept_ms: Option<i64>,
    is_retention_late: bool,
}

struct TableGrowth {
    bytes_per_day: f64,
    oldest_age: usize,
    observed: Vec<f64>,
    oldest_share: f64,
    last_age: Option<usize>,
    ages: Vec<usize>,
    bytes: Vec<f64>,
    shares: Vec<f64>,
    shares_before: Vec<f64>,
}

impl TableGrowth {
    fn share_at(&self, age: usize) -> f64 {
        if age <= self.oldest_age {
            return self.observed.get(age).copied().unwrap_or(1.0);
        }
        match self.last_age {
            None => self.oldest_share,
            Some(last) if age <= last => self.oldest_share,
            Some(_) => 0.0,
        }
    }

    fn bytes_to_come(&mut self, days: usize) -> f64 {
        while self.shares_before.len() <= days {
            let count = self.shares_before.len();
            let prev = self.shares_before[count - 1];
            let next_share = self.share_at(count - 1);
            self.shares_before.push(prev + next_share);
        }
        self.bytes_per_day * self.shares_before[days]
    }

    fn bytes_at(&mut self, days: usize) -> f64 {
        let mut total = 0.0;
        for index in 0..self.ages.len() {
            let share = self.shares[index];
            let day_bytes = self.bytes[index];
            let future_age = self.ages[index].saturating_add(days);
            let remaining = if share > 0.0 {
                day_bytes * (self.share_at(future_age) / share).min(1.0)
            } else {
                day_bytes
            };
            total += remaining;
        }
        total + self.bytes_to_come(days)
    }
}

fn positive_bytes(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

fn read_table_days(
    partitions: &[PartitionFootprint],
    today_start: i64,
    now_ms: i64,
) -> HashMap<&str, TableDays> {
    let mut tables: HashMap<&str, TableDays> = HashMap::new();
    let late_cutoff = now_ms - RETENTION_GRACE_DAYS * DAY_MS;

    for partition in partitions {
        let bytes = positive_bytes(partition.bytes);
        let Some(day_start) = day_start_ms(&partition.partition_id) else {
            continue;
        };
        if bytes == 0.0 {
            continue;
        }
        let table = tables.entry(partition.table.as_str()).or_default();
        if let Some(ttl_max) = partition.ttl_max {
            let ttl_ms = ttl_max.timestamp_millis();
            if ttl_ms > 0 {
                let mut kept_ms = ttl_ms - (day_start + DAY_MS);
                if partition.table == SESSION_REPLAY_HEADERS {
                    kept_ms = kept_ms.min(LONGEST_SESSION_REPLAY_RETENTION_MS);
                }
                if ttl_ms < late_cutoff {
                    table.is_retention_late = true;
                }
                table.longest_kept_ms = Some(
                    table
                        .longest_kept_ms
                        .map_or(kept_ms, |prev| prev.max(kept_ms)),
                );
            }
        }
        // Tomorrow's partition is today's on a ClickHouse whose clock is ahead of UTC;
        // anything further out teaches retention only, not what a day takes.
        if day_start <= today_start + DAY_MS {
            let age_f = ((today_start - day_start) as f64 / DAY_MS_F64)
                .round()
                .max(0.0);
            let age = age_f as usize;
            *table.bytes_by_age.entry(age).or_insert(0.0) += bytes;
        }
    }
    tables
}

fn read_table_growth(table: &TableDays) -> Option<(TableGrowth, usize)> {
    if let Some(longest) = table.longest_kept_ms {
        if longest < EXPIRY_DAY_PARTITION_MS {
            return None;
        }
    }

    let window = CLICKHOUSE_GROWTH_WINDOW_DAYS;
    let mut window_bytes = 0.0;
    let mut window_days = 0usize;
    let mut oldest_age = 0usize;

    for (&age, &bytes) in &table.bytes_by_age {
        oldest_age = oldest_age.max(age);
        if (1..=window).contains(&age) {
            window_bytes += bytes;
            window_days = window_days.max(age);
        }
    }

    let bytes_per_day = if window_days > 0 {
        window_bytes / window_days as f64
    } else {
        0.0
    };
    let kept_days: Option<usize> = match table.longest_kept_ms {
        None => None,
        Some(_) if table.is_retention_late => None,
        Some(longest) => {
            let days = (longest as f64 / DAY_MS_F64).ceil();
            if days.is_finite() && days >= 0.0 {
                Some(days as usize)
            } else {
                Some(0)
            }
        }
    };

    let mut observed = vec![1.0_f64; oldest_age + 1];
    for age in (0..=oldest_age).rev() {
        observed[age] = if age <= window || bytes_per_day <= 0.0 {
            1.0
        } else if let Some(&bytes) = table.bytes_by_age.get(&age) {
            (bytes / bytes_per_day).min(1.0)
        } else {
            observed.get(age + 1).copied().unwrap_or(1.0)
        };
    }

    let oldest_share = observed.get(oldest_age).copied().unwrap_or(1.0);
    let last_age = kept_days.map(|kept| oldest_age.max(kept));

    let mut ages = Vec::with_capacity(table.bytes_by_age.len());
    let mut bytes = Vec::with_capacity(table.bytes_by_age.len());
    let mut shares = Vec::with_capacity(table.bytes_by_age.len());
    for (&age, &day_bytes) in &table.bytes_by_age {
        ages.push(age);
        bytes.push(day_bytes);
        shares.push(if age <= oldest_age {
            observed.get(age).copied().unwrap_or(1.0)
        } else {
            oldest_share
        });
    }

    Some((
        TableGrowth {
            bytes_per_day,
            oldest_age,
            observed,
            oldest_share,
            last_age,
            ages,
            bytes,
            shares,
            shares_before: vec![0.0],
        },
        window_days,
    ))
}

fn not_enough_history() -> ClickhouseDiskGrowth {
    ClickhouseDiskGrowth {
        forecast: Growth::NotEnoughHistory,
        bytes_per_day: None,
        settles_at_in_bytes: None,
    }
}

/// Forecasts when one ClickHouse disk fills from its partitions (`getClickhouseDiskGrowth`).
pub fn clickhouse_disk_growth(
    used_in_bytes: f64,
    total_in_bytes: f64,
    partitions: &[PartitionFootprint],
    now: DateTime<Utc>,
    maximum_days: Option<f64>,
) -> ClickhouseDiskGrowth {
    if !total_in_bytes.is_finite() || total_in_bytes <= 0.0 || !used_in_bytes.is_finite() {
        return not_enough_history();
    }

    let now_ms = now.timestamp_millis();
    let today_start = now_ms.div_euclid(DAY_MS) * DAY_MS;
    let tables = read_table_days(partitions, today_start, now_ms);

    let mut growths: Vec<TableGrowth> = Vec::new();
    let mut window_days = 0usize;
    for table in tables.values() {
        if let Some((growth, days)) = read_table_growth(table) {
            growths.push(growth);
            window_days = window_days.max(days);
        }
    }

    if window_days < CLICKHOUSE_GROWTH_MINIMUM_DAYS {
        return not_enough_history();
    }

    let mut settled_after: Option<usize> = Some(0);
    for growth in &growths {
        match (settled_after, growth.last_age) {
            (Some(current), Some(last)) => {
                settled_after = Some(current.max(last.saturating_add(1)));
            }
            _ => {
                settled_after = None;
                break;
            }
        }
    }

    let bytes_per_day: f64 = growths.iter().map(|g| g.bytes_per_day).sum();
    let bytes_now: Vec<f64> = growths.iter_mut().map(|g| g.bytes_at(0)).collect();

    let mut used_at = |days: usize| -> f64 {
        let mut change = 0.0;
        for (index, growth) in growths.iter_mut().enumerate() {
            change += growth.bytes_at(days) - bytes_now[index];
        }
        used_in_bytes + change
    };

    let settles_at_in_bytes = settled_after.map(|days| used_at(days).max(0.0));

    if used_in_bytes >= total_in_bytes {
        return ClickhouseDiskGrowth {
            forecast: Growth::Full,
            bytes_per_day: Some(bytes_per_day),
            settles_at_in_bytes,
        };
    }

    let max_days = maximum_days.unwrap_or(GROWTH_FORECAST_MAXIMUM_DAYS);
    let max_day_step = max_days.ceil().max(0.0) as usize;
    let mut before = used_in_bytes;

    for day in 1..=max_day_step {
        let after = used_at(day);
        if after >= total_in_bytes {
            let fraction = if after > before {
                (total_in_bytes - before) / (after - before)
            } else {
                1.0
            };
            let days = (day - 1) as f64 + fraction;
            let forecast = if days > max_days {
                Growth::NotGrowing
            } else {
                Growth::Days(days)
            };
            return ClickhouseDiskGrowth {
                forecast,
                bytes_per_day: Some(bytes_per_day),
                settles_at_in_bytes,
            };
        }
        before = after;
    }

    ClickhouseDiskGrowth {
        forecast: Growth::NotGrowing,
        bytes_per_day: Some(bytes_per_day),
        settles_at_in_bytes,
    }
}

/// Each disk's growth from one read of every disk's partitions, keyed by
/// [`clickhouse_disk_key`] (`getClickhouseDiskGrowths`).
pub fn clickhouse_disk_growths(
    disks: &[ClickhouseDiskForecastInput],
    partitions: &[PartitionFootprint],
    now: DateTime<Utc>,
) -> HashMap<String, ClickhouseDiskGrowth> {
    let mut by_disk: HashMap<String, Vec<PartitionFootprint>> = HashMap::new();
    for partition in partitions {
        let key = clickhouse_disk_key(&partition.host, &partition.disk);
        by_disk.entry(key).or_default().push(partition.clone());
    }

    let mut out = HashMap::with_capacity(disks.len());
    for disk in disks {
        let key = clickhouse_disk_key(&disk.host, &disk.disk_name);
        let disk_parts = by_disk.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let growth = clickhouse_disk_growth(
            disk.used_in_bytes,
            disk.total_in_bytes,
            disk_parts,
            now,
            None,
        );
        out.insert(key, growth);
    }
    out
}

/// Forecasts one disk from its partitions where they tell enough, else from its
/// hourly samples (`getClickhouseDiskForecast`).
pub fn disk_forecast(
    disk: &ClickhouseDiskForecastInput,
    growth: Option<&ClickhouseDiskGrowth>,
    trend: &[TrendPoint],
    now: DateTime<Utc>,
) -> CapacityForecast {
    if let Some(growth) = growth {
        if growth.forecast != Growth::NotEnoughHistory {
            let free = (disk.total_in_bytes - disk.used_in_bytes).max(0.0);
            let per_day = match growth.forecast {
                Growth::Days(days) if days > 0.0 => Some(free / days),
                _ => None,
            };
            return to_forecast_with_settles_at(
                growth.forecast,
                per_day,
                Some(ForecastBasis::Partitions),
                now,
                Some(growth.settles_at_in_bytes),
            );
        }
    }
    sample_forecast(
        trend,
        disk.used_in_bytes,
        (disk.total_in_bytes > 0.0).then_some(disk.total_in_bytes),
        now,
    )
}

/// Computes every disk's outlook keyed by [`clickhouse_disk_scope`]
/// (`getClickhouseDiskOutlooks`). Returns empty while a first read of the
/// partitions is still under way.
pub fn disk_outlooks(
    disks: &[ClickhouseDiskForecastInput],
    reads: &ClickhouseDiskForecastReads,
    now: DateTime<Utc>,
) -> HashMap<String, ClickhouseDiskOutlook> {
    if reads.is_still_reading {
        return HashMap::new();
    }

    let growths = reads
        .partitions
        .as_deref()
        .map(|partitions| clickhouse_disk_growths(disks, partitions, now));

    let mut outlooks = HashMap::with_capacity(disks.len());
    for disk in disks {
        let scope = clickhouse_disk_scope(&disk.host, &disk.disk_name);
        let trend = reads
            .trends
            .get(&series_key(CapacityCheck::ClickhouseDisk.as_str(), &scope))
            .cloned()
            .unwrap_or_default();
        let growth = growths
            .as_ref()
            .and_then(|map| map.get(&clickhouse_disk_key(&disk.host, &disk.disk_name)));
        let forecast = disk_forecast(disk, growth, &trend, now);
        outlooks.insert(scope, ClickhouseDiskOutlook { forecast, trend });
    }
    outlooks
}

// ============================================================================
// Single-flight partition footprint cache (10m fresh, 6h kept on failure)
// ============================================================================

#[derive(Debug, Clone)]
struct CachedPartitions {
    read_at_ms: i64,
    partitions: Vec<PartitionFootprint>,
}

type InFlightRx = watch::Receiver<Option<Option<Vec<PartitionFootprint>>>>;
type CacheEntryMap = HashMap<(String, String), Arc<Mutex<CacheEntry>>>;

#[derive(Debug, Default)]
struct CacheEntry {
    last: Option<CachedPartitions>,
    in_flight: Option<InFlightRx>,
}

/// Single-flight cache of ClickHouse `system.parts` partition footprints, kept
/// for [`PARTITIONS_FRESH_MS`] (10 minutes) and [`PARTITIONS_KEPT_ON_FAILURE_MS`]
/// (6 hours) when a refresh fails or exceeds the caller's wait.
#[derive(Debug, Default)]
pub struct PartitionFootprintCache {
    entries: Mutex<CacheEntryMap>,
}

/// Result of reading partitions through [`PartitionFootprintCache`].
#[derive(Debug, Clone)]
pub struct PartitionsRead {
    /// Cached or freshly read partition footprints, when available.
    pub partitions: Option<Vec<PartitionFootprint>>,
    /// `true` when the read timed out while an in-flight query is still running.
    pub is_still_reading: bool,
}

impl PartitionFootprintCache {
    /// Clears all cached entries (for tests).
    pub fn forget(&self) {
        self.entries.lock().clear();
    }

    fn entry(&self, database: &str, cluster: &str) -> Arc<Mutex<CacheEntry>> {
        let mut entries = self.entries.lock();
        Arc::clone(
            entries
                .entry((database.to_string(), cluster.to_string()))
                .or_default(),
        )
    }

    /// Reads partitions with single-flight coalescing, 10-minute freshness,
    /// 6-hour stale-on-failure retention, and optional caller wait timeout.
    pub async fn read_with<F, Fut>(
        &self,
        database: &str,
        cluster: &str,
        now_ms: i64,
        wait: Option<Duration>,
        fetch_timeout: Duration,
        fetcher: F,
    ) -> PartitionsRead
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Vec<PartitionFootprint>, String>> + Send + 'static,
    {
        let entry = self.entry(database, cluster);
        let (kept_on_failure, mut rx) = {
            let mut guard = entry.lock();
            if let Some(kept) = guard.last.as_ref() {
                let age = now_ms - kept.read_at_ms;
                if (0..PARTITIONS_FRESH_MS).contains(&age) {
                    return PartitionsRead {
                        partitions: Some(kept.partitions.clone()),
                        is_still_reading: false,
                    };
                }
            }
            let kept_on_failure = guard.last.as_ref().and_then(|kept| {
                let age = now_ms - kept.read_at_ms;
                (0..PARTITIONS_KEPT_ON_FAILURE_MS)
                    .contains(&age)
                    .then(|| kept.partitions.clone())
            });

            let rx = if let Some(existing) = guard.in_flight.as_ref() {
                existing.clone()
            } else {
                let (tx, rx) = watch::channel(None);
                guard.in_flight = Some(rx.clone());
                let entry_for_task = Arc::clone(&entry);
                ou_runtime::requests::spawn(async move {
                    let outcome = match tokio::time::timeout(fetch_timeout, fetcher()).await {
                        Ok(Ok(parts)) => Some(parts),
                        Ok(Err(err)) => {
                            tracing::warn!(
                                error = %err,
                                "ClickhouseDiskForecasts: could not read ClickHouse's partitions; each disk is forecast from the last ones read, up to six hours old, or else from its samples."
                            );
                            None
                        }
                        Err(_) => {
                            tracing::warn!(
                                "ClickhouseDiskForecasts: reading ClickHouse's partitions timed out; each disk is forecast from the last ones read, up to six hours old, or else from its samples."
                            );
                            None
                        }
                    };
                    {
                        let mut guard = entry_for_task.lock();
                        if let Some(parts) = outcome.as_ref() {
                            guard.last = Some(CachedPartitions {
                                read_at_ms: now_ms,
                                partitions: parts.clone(),
                            });
                        }
                        guard.in_flight = None;
                    }
                    let _ = tx.send(Some(outcome));
                });
                rx
            };
            (kept_on_failure, rx)
        };

        let await_read = async move {
            loop {
                if let Some(outcome) = rx.borrow().clone() {
                    return outcome;
                }
                if rx.changed().await.is_err() {
                    return None;
                }
            }
        };

        match wait {
            None => {
                let outcome = await_read.await;
                PartitionsRead {
                    partitions: outcome.or(kept_on_failure),
                    is_still_reading: false,
                }
            }
            Some(wait_dur) => match tokio::time::timeout(wait_dur, await_read).await {
                Ok(outcome) => PartitionsRead {
                    partitions: outcome.or(kept_on_failure),
                    is_still_reading: false,
                },
                Err(_) => {
                    if kept_on_failure.is_some() {
                        tracing::warn!(
                            wait_ms = wait_dur.as_millis() as u64,
                            "ClickhouseDiskForecasts: ClickHouse's partitions were not read within wait; its disks are forecast from the last ones read."
                        );
                    } else {
                        tracing::warn!(
                            wait_ms = wait_dur.as_millis() as u64,
                            "ClickhouseDiskForecasts: ClickHouse's partitions were not read within wait; its disks are said without when they fill."
                        );
                    }
                    let is_still_reading = kept_on_failure.is_none();
                    PartitionsRead {
                        partitions: kept_on_failure,
                        is_still_reading,
                    }
                }
            },
        }
    }
}

fn default_partition_cache() -> &'static PartitionFootprintCache {
    static CACHE: OnceLock<PartitionFootprintCache> = OnceLock::new();
    CACHE.get_or_init(PartitionFootprintCache::default)
}

/// Forgets cached ClickHouse disk partitions across the process (for tests;
/// Node's `forgetClickhouseDiskPartitions`).
#[cfg(any(test, feature = "testkit"))]
pub fn forget_clickhouse_disk_partitions() {
    default_partition_cache().forget();
}

/// Reads ClickHouse's partitions (via the 10-minute / 6-hour single-flight cache)
/// and hourly disk trends in parallel (`readClickhouseDiskForecastReads`).
pub async fn read_clickhouse_disk_forecast_reads(
    client: &ClickHouseClient,
    cluster: &str,
    pool: Option<&PgPool>,
    now: DateTime<Utc>,
    wait: Option<Duration>,
) -> ClickhouseDiskForecastReads {
    let client_owned = client.clone();
    let cluster_owned = cluster.to_string();
    let database = client.database().to_string();
    let (partitions_read, trends) = tokio::join!(
        default_partition_cache().read_with(
            &database,
            cluster,
            now.timestamp_millis(),
            wait,
            PARTITIONS_READ_TIMEOUT,
            move || async move {
                read_partition_footprint(&client_owned, &cluster_owned)
                    .await
                    .map(|(partitions, _every)| partitions)
            },
        ),
        async {
            match pool {
                Some(pool) => read_trends(pool, now).await,
                None => HashMap::new(),
            }
        }
    );

    ClickhouseDiskForecastReads {
        partitions: partitions_read.partitions,
        trends,
        is_still_reading: partitions_read.is_still_reading,
    }
}

/// Reads each disk's outlook (`readClickhouseDiskOutlooks`).
pub async fn read_clickhouse_disk_outlooks(
    client: &ClickHouseClient,
    cluster: &str,
    pool: Option<&PgPool>,
    disks: &[ClickhouseDiskForecastInput],
    now: DateTime<Utc>,
    wait: Option<Duration>,
) -> HashMap<String, ClickhouseDiskOutlook> {
    if disks.is_empty() {
        return HashMap::new();
    }
    let reads = read_clickhouse_disk_forecast_reads(client, cluster, pool, now, wait).await;
    disk_outlooks(disks, &reads, now)
}

/// Attaches `forecast` and `trend` to each `diskByNode` JSON entry in place
/// (`addClickhouseDiskOutlooks`).
pub async fn add_clickhouse_disk_outlooks(
    client: &ClickHouseClient,
    cluster: &str,
    pool: Option<&PgPool>,
    nodes: &mut [Value],
    now: DateTime<Utc>,
) {
    let mut inputs: Vec<(usize, ClickhouseDiskForecastInput)> = Vec::new();
    for (idx, node) in nodes.iter().enumerate() {
        let Some(total) = node.get("totalInBytes").and_then(Value::as_f64) else {
            continue;
        };
        let Some(free) = node.get("freeInBytes").and_then(Value::as_f64) else {
            continue;
        };
        if !total.is_finite() || !free.is_finite() || total <= 0.0 {
            continue;
        }
        let host = node
            .get("host")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let disk_name = node
            .get("diskName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        inputs.push((
            idx,
            ClickhouseDiskForecastInput {
                host,
                disk_name,
                used_in_bytes: (total - free).clamp(0.0, total),
                total_in_bytes: total,
            },
        ));
    }
    if inputs.is_empty() {
        return;
    }
    let disk_inputs: Vec<ClickhouseDiskForecastInput> =
        inputs.iter().map(|(_, input)| input.clone()).collect();
    let outlooks =
        read_clickhouse_disk_outlooks(client, cluster, pool, &disk_inputs, now, None).await;
    for (idx, input) in inputs {
        let scope = clickhouse_disk_scope(&input.host, &input.disk_name);
        if let Some(outlook) = outlooks.get(&scope) {
            if let Some(obj) = nodes[idx].as_object_mut() {
                obj.insert("forecast".to_string(), json!(outlook.forecast));
                obj.insert("trend".to_string(), json!(outlook.trend));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const GB: f64 = 1_000_000_000.0;

    fn at_utc(year: i32, month: u32, day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, 12, 0, 0)
            .single()
            .unwrap_or_else(Utc::now)
    }

    fn part(
        table: &str,
        days_ago: i64,
        bytes: f64,
        ttl_days: Option<i64>,
        now: DateTime<Utc>,
    ) -> PartitionFootprint {
        let day = now - chrono::Duration::days(days_ago);
        let partition_id = day.format("%Y%m%d").to_string();
        let day_end = Utc
            .timestamp_millis_opt(day_start_ms(&partition_id).unwrap_or(0) + DAY_MS)
            .single();
        let ttl_max =
            ttl_days.and_then(|keep| day_end.map(|end| end + chrono::Duration::days(keep)));
        PartitionFootprint {
            host: "ch-0".to_string(),
            disk: "default".to_string(),
            table: table.to_string(),
            partition_id,
            parts: 1.0,
            bytes,
            bytes_without_ttl: if ttl_days.is_some() { 0.0 } else { bytes },
            ttl_max,
        }
    }

    #[test]
    fn young_install_settling_under_retention_says_not_growing() {
        let now = at_utc(2026, 12, 15);
        // 5 complete days of 5 GB/day with 14-day retention -> settles around 75 GB,
        // well below 200 GB disk even though recent samples grew 5 GB/day.
        let partitions: Vec<PartitionFootprint> = (0..=5)
            .map(|age| part("LogItemV3Local", age, 5.0 * GB, Some(14), now))
            .collect();
        let growth = clickhouse_disk_growth(30.0 * GB, 200.0 * GB, &partitions, now, None);
        assert_eq!(growth.forecast, Growth::NotGrowing);
        assert_eq!(growth.bytes_per_day, Some(5.0 * GB));
        let settles = growth.settles_at_in_bytes.unwrap_or(0.0);
        // 15 days * 5 GB = 75 GB (ages 0..=14).
        assert!((settles - 75.0 * GB).abs() < 1.0, "settles={settles}");

        // Sample fallback would have said ~34 days, but disk_forecast uses Partitions!
        let disk = ClickhouseDiskForecastInput {
            host: "ch-0".to_string(),
            disk_name: "default".to_string(),
            used_in_bytes: 30.0 * GB,
            total_in_bytes: 200.0 * GB,
        };
        let forecast = disk_forecast(&disk, Some(&growth), &[], now);
        assert_eq!(forecast.basis, Some(ForecastBasis::Partitions));
        assert_eq!(forecast.growth, Growth::NotGrowing);
        assert_eq!(forecast.settles_at, Some(Some(settles)));
    }

    #[test]
    fn late_retention_or_no_ttl_forecasts_filling_within_days() {
        let now = at_utc(2026, 12, 15);
        // 5 complete days of 10 GB/day with no TTL on a 100 GB disk (50 GB used -> 5 days left).
        let partitions: Vec<PartitionFootprint> = (1..=5)
            .map(|age| part("LogItemV3Local", age, 10.0 * GB, None, now))
            .collect();
        let growth = clickhouse_disk_growth(50.0 * GB, 100.0 * GB, &partitions, now, None);
        assert!(
            matches!(growth.forecast, Growth::Days(days) if (days - 5.0).abs() < 0.01),
            "{:?}",
            growth.forecast
        );
        assert_eq!(growth.settles_at_in_bytes, None);

        // Late retention (a partition expired 5 days ago is still present) also stays for good.
        let mut with_late_ttl: Vec<PartitionFootprint> = (1..=5)
            .map(|age| part("LogItemV3Local", age, 10.0 * GB, Some(15), now))
            .collect();
        with_late_ttl.push(part("LogItemV3Local", 20, 10.0 * GB, Some(15), now));
        let late_growth = clickhouse_disk_growth(60.0 * GB, 100.0 * GB, &with_late_ttl, now, None);
        assert_eq!(late_growth.settles_at_in_bytes, None);
        assert!(
            matches!(late_growth.forecast, Growth::Days(days) if (days - 4.0).abs() < 0.01),
            "{:?}",
            late_growth.forecast
        );
    }

    #[test]
    fn mixed_retention_accounts_for_shrinkage_after_short_ttl() {
        let now = at_utc(2026, 12, 20);
        // Days 1..=7 take 10 GB/day (all projects). Days 8..=10 shrunk to 1 GB/day (10% long retention),
        // with longest TTL 90 days. At 10 GB/day for 8 days (ages 0..=7) + 1 GB/day for 83 days (ages 8..=90)
        // = 80 + 83 = 163 GB -> settles below 200 GB!
        let mut partitions = Vec::new();
        for age in 0..=7 {
            partitions.push(part("LogItemV3Local", age, 10.0 * GB, Some(90), now));
        }
        for age in 8..=10 {
            partitions.push(part("LogItemV3Local", age, 1.0 * GB, Some(90), now));
        }
        let growth = clickhouse_disk_growth(83.0 * GB, 200.0 * GB, &partitions, now, None);
        assert_eq!(growth.forecast, Growth::NotGrowing);
        let settles = growth.settles_at_in_bytes.unwrap_or(0.0);
        assert!((settles - 163.0 * GB).abs() < 1.0, "settles={settles}");
    }

    /// A pinned recording is kept until 2100: its table still settles, as its other rows go.
    #[test]
    fn a_pinned_session_replay_does_not_keep_the_headers_of_the_others() {
        let now = at_utc(2026, 12, 20);
        let mut partitions: Vec<PartitionFootprint> = (1..=5)
            .map(|age| part("RumSessionV1Local", age, GB, Some(30), now))
            .collect();
        partitions.push(part("RumSessionV1Local", 0, GB, Some(26_000), now));
        let growth = clickhouse_disk_growth(6.0 * GB, 200.0 * GB, &partitions, now, None);
        assert_eq!(growth.forecast, Growth::NotGrowing);
        let settles = growth.settles_at_in_bytes.unwrap_or(0.0);
        // Today and the 90 days before it, the longest a recording without a pin is kept.
        assert!((settles - 91.0 * GB).abs() < 1.0, "settles={settles}");
    }

    #[test]
    fn fewer_than_three_days_or_expiry_partitioned_falls_back_to_samples() {
        let now = at_utc(2026, 12, 15);
        // Only 2 complete days -> NotEnoughHistory.
        let short: Vec<PartitionFootprint> = (1..=2)
            .map(|age| part("LogItemV3Local", age, 10.0 * GB, None, now))
            .collect();
        let growth = clickhouse_disk_growth(20.0 * GB, 100.0 * GB, &short, now, None);
        assert_eq!(growth.forecast, Growth::NotEnoughHistory);

        // Expiry-day partitioned table (ttl_max == end of partition day -> longest_kept_ms = 0).
        let expiry_partitioned: Vec<PartitionFootprint> = (1..=5)
            .map(|age| part("ProfileStackV1Local", age, 10.0 * GB, Some(0), now))
            .collect();
        let expiry_growth =
            clickhouse_disk_growth(50.0 * GB, 100.0 * GB, &expiry_partitioned, now, None);
        assert_eq!(expiry_growth.forecast, Growth::NotEnoughHistory);

        // Fallback to samples produces ForecastBasis::Samples without settlesAt.
        let disk = ClickhouseDiskForecastInput {
            host: "ch-0".to_string(),
            disk_name: "default".to_string(),
            used_in_bytes: 50.0 * GB,
            total_in_bytes: 100.0 * GB,
        };
        let trend: Vec<TrendPoint> = (0..10)
            .rev()
            .map(|days_ago| TrendPoint {
                time: (now - chrono::Duration::days(days_ago)).timestamp_millis(),
                value: (50.0 - 5.0 * days_ago as f64) * GB,
                limit: Some(100.0 * GB),
            })
            .collect();
        let forecast = disk_forecast(&disk, Some(&growth), &trend, now);
        assert_eq!(forecast.basis, Some(ForecastBasis::Samples));
        assert_eq!(forecast.settles_at, None);
        assert!(
            matches!(forecast.growth, Growth::Days(days) if (days - 10.0).abs() < 0.5),
            "{:?}",
            forecast.growth
        );
    }

    #[tokio::test]
    async fn cache_keeps_ten_minutes_fresh_six_hours_on_failure_and_handles_slow_wait() {
        let cache = PartitionFootprintCache::default();
        let now = at_utc(2026, 12, 15);
        let t0 = now.timestamp_millis();
        let calls = Arc::new(AtomicUsize::new(0));
        let p = vec![part("LogItemV3Local", 1, 5.0 * GB, Some(14), now)];

        // First read populates cache.
        let c1 = Arc::clone(&calls);
        let p1 = p.clone();
        let r1 = cache
            .read_with(
                "db",
                "cl",
                t0,
                None,
                Duration::from_secs(5),
                move || async move {
                    c1.fetch_add(1, Ordering::SeqCst);
                    Ok(p1)
                },
            )
            .await;
        assert!(!r1.is_still_reading);
        assert_eq!(r1.partitions.as_deref(), Some(p.as_slice()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Within 10 minutes: served from cache without calling fetcher.
        let c2 = Arc::clone(&calls);
        let r2 = cache
            .read_with(
                "db",
                "cl",
                t0 + 5 * 60 * 1000,
                None,
                Duration::from_secs(5),
                move || async move {
                    c2.fetch_add(1, Ordering::SeqCst);
                    Ok(Vec::new())
                },
            )
            .await;
        assert_eq!(r2.partitions.as_deref(), Some(p.as_slice()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // After 10 minutes, a failing refresh keeps previous partitions (within 6h).
        let c3 = Arc::clone(&calls);
        let r3 = cache
            .read_with(
                "db",
                "cl",
                t0 + PARTITIONS_FRESH_MS + 1_000,
                None,
                Duration::from_secs(5),
                move || async move {
                    c3.fetch_add(1, Ordering::SeqCst);
                    Err("clickhouse down".to_string())
                },
            )
            .await;
        assert!(!r3.is_still_reading);
        assert_eq!(r3.partitions.as_deref(), Some(p.as_slice()));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // After 6 hours, a failing refresh no longer returns stale partitions.
        let c4 = Arc::clone(&calls);
        let r4 = cache
            .read_with(
                "db",
                "cl",
                t0 + PARTITIONS_KEPT_ON_FAILURE_MS + 1_000,
                None,
                Duration::from_secs(5),
                move || async move {
                    c4.fetch_add(1, Ordering::SeqCst);
                    Err("clickhouse still down".to_string())
                },
            )
            .await;
        assert!(!r4.is_still_reading);
        assert!(r4.partitions.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // Slow first read exceeding caller wait returns is_still_reading = true, then
        // populates the cache in the background for the next call.
        cache.forget();
        let p_slow = p.clone();
        let slow = cache
            .read_with(
                "db",
                "cl",
                t0,
                Some(Duration::from_millis(15)),
                Duration::from_secs(5),
                move || async move {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    Ok(p_slow)
                },
            )
            .await;
        assert!(slow.is_still_reading);
        assert!(slow.partitions.is_none());
        tokio::time::sleep(Duration::from_millis(80)).await;
        let next = cache
            .read_with(
                "db",
                "cl",
                t0 + 100,
                Some(Duration::from_millis(15)),
                Duration::from_secs(5),
                || async { Err("should be cached".to_string()) },
            )
            .await;
        assert!(!next.is_still_reading);
        assert_eq!(next.partitions.as_deref(), Some(p.as_slice()));
    }
}
