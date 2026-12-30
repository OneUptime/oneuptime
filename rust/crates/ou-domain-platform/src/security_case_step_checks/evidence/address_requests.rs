//! App requests from an address across ClickHouse `SpanItemV3` & `LogItemV3` with quarter-hour
//! Valkey bucket caching (`AddressRequestBuckets.ts` + `AddressRequests.ts`).

use crate::security_automatic_response::signed_in::{
    address_spellings, addresses_in, addresses_of, has_any_of, read_clickhouse_time, values_of,
};
use crate::security_case_step_checks::helpers::{get_proxy_of_addresses, ProxyKind};
use crate::security_case_step_checks::types::{
    AddressCoverage, AddressCoverageReading, AddressRequestsReading, EvidenceReadError,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, span_address_attributes, AddressAttributes,
};
use ou_security::log_parsers::web_attack::log_address_attributes;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// Quarter-hour bucket size in minutes (`ADDRESS_REQUESTS_BUCKET_MINUTES`).
pub const ADDRESS_REQUESTS_BUCKET_MINUTES: i64 = 15;
/// Bucket duration in milliseconds (`ADDRESS_REQUESTS_BUCKET_MS`).
pub const ADDRESS_REQUESTS_BUCKET_MS: i64 = ADDRESS_REQUESTS_BUCKET_MINUTES * 60 * 1000;
/// Settle time after a quarter hour ends before caching (`ADDRESS_REQUESTS_SETTLE_MINUTES`).
pub const ADDRESS_REQUESTS_SETTLE_MINUTES: i64 = 60;
/// Maximum quarter hours counted in one ClickHouse catch-up query (`ADDRESS_REQUESTS_BUCKETS_PER_READ`).
pub const ADDRESS_REQUESTS_BUCKETS_PER_READ: usize = 4;
/// Maximum quarter hours cached for one window (`ADDRESS_REQUESTS_MAX_BUCKETS`).
pub const ADDRESS_REQUESTS_MAX_BUCKETS: i64 = 7 * 24 * 4;
/// Catch-up time budget per check (`ADDRESS_REQUESTS_CATCH_UP_BUDGET_MS`).
pub const ADDRESS_REQUESTS_CATCH_UP_BUDGET_MS: u64 = 20_000;
/// Bucket cache TTL in seconds (4 days; `ADDRESS_REQUESTS_BUCKET_EXPIRES_IN_SECONDS`).
pub const ADDRESS_REQUESTS_BUCKET_EXPIRES_IN_SECONDS: u64 = 4 * 24 * 60 * 60;
/// GlobalCache namespace (`ADDRESS_REQUESTS_BUCKET_CACHE_NAMESPACE`): another one when what is
/// counted changes, as the kept counts are days old.
pub const ADDRESS_REQUESTS_BUCKET_CACHE_NAMESPACE: &str = "security-case-address-requests-v2";
/// Maximum through trace IDs retained (`ADDRESS_REQUESTS_MAX_TRACES`).
pub const ADDRESS_REQUESTS_MAX_TRACES: usize = 20;
/// Top client addresses reported by coverage (`COVERAGE_TOP_ADDRESSES`).
pub const COVERAGE_TOP_ADDRESSES: usize = 5;
/// ClickHouse query timeout in seconds (`ADDRESS_REQUESTS_READ_LIMIT`).
pub const ADDRESS_REQUESTS_READ_TIMEOUT_SECS: u32 = 30;

const SPAN_STATUS: &str = "toUInt16OrZero(if(attributes['http.response.status_code'] != '', attributes['http.response.status_code'], attributes['http.status_code']))";
const LOG_STATUS: &str = r#"toUInt16OrZero(multiIf(attributes['http.response.status_code'] != '', attributes['http.response.status_code'], attributes['http.status_code'] != '', attributes['http.status_code'], extract(body, '" ([1-5][0-9][0-9]) ') != '', extract(body, '" ([1-5][0-9][0-9]) '), extract(body, '"(?:status|status_code)"\\s*:\\s*"?([1-5][0-9][0-9])')))"#;

/// Source of app requests (`AddressRequestsSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressRequestsSource {
    /// OpenTelemetry server spans (`SpanItemV3`).
    Spans,
    /// Access logs (`LogItemV3`).
    Logs,
}

impl AddressRequestsSource {
    /// Wire key used in Valkey bucket cache keys.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spans => "spans",
            Self::Logs => "logs",
        }
    }

    /// The names it holds the addresses of a request under: those an event's address is read from.
    fn address_attributes(self) -> AddressAttributes {
        match self {
            Self::Spans => span_address_attributes(),
            Self::Logs => log_address_attributes(),
        }
    }
}

/// One quarter-hour bucket (`AddressRequestsBucket`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressRequestsBucket {
    /// Bucket start (multiple of 15 min).
    pub start: DateTime<Utc>,
    /// Total requests.
    pub total: i64,
    /// Earliest request.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Latest request.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// 4xx rejected requests.
    pub rejected: i64,
    /// 2xx/3xx/5xx/error-span requests.
    pub through: i64,
    /// Unreadable status requests.
    pub unknown: i64,
    /// Earliest through request.
    pub first_through_at: Option<DateTime<Utc>>,
    /// Up to 20 trace IDs of through requests.
    pub through_trace_ids: Vec<String>,
}

impl AddressRequestsBucket {
    /// Empty bucket for `start` (`getEmptyBucket`).
    pub fn empty(start: DateTime<Utc>) -> Self {
        Self {
            start,
            total: 0,
            first_seen_at: None,
            last_seen_at: None,
            rejected: 0,
            through: 0,
            unknown: 0,
            first_through_at: None,
            through_trace_ids: Vec::new(),
        }
    }
}

/// Time range read from ClickHouse (`AddressRequestsTimeRange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressRequestsTimeRange {
    /// Range start (inclusive).
    pub start: DateTime<Utc>,
    /// Range end.
    pub end: DateTime<Utc>,
    /// True for `<= end`, false for `< end`.
    pub is_end_included: bool,
}

/// Per-source aggregate reading (`AddressRequestsSourceReading`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressRequestsSourceReading {
    /// Total requests.
    pub total: i64,
    /// Earliest request.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Latest request.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Requests strictly after `since`.
    pub after_since: i64,
    /// Earliest request after `since`.
    pub first_after_since: Option<DateTime<Utc>>,
    /// 4xx rejected requests.
    pub rejected: i64,
    /// Through requests.
    pub through: i64,
    /// Unknown-status requests.
    pub unknown: i64,
    /// Through requests strictly after `since`.
    pub through_after_since: i64,
    /// Earliest through request after `since`.
    pub first_through_after_since: Option<DateTime<Utc>>,
    /// Recent requests (`>= recent_since`).
    pub recent: i64,
    /// Through trace IDs.
    pub through_trace_ids: Vec<String>,
}

/// Planned read splitting cached buckets from uncached ranges (`AddressRequestsReadPlan`).
#[derive(Debug, Clone)]
pub struct AddressRequestsReadPlan {
    /// Cached buckets wholly usable without re-querying.
    pub counted: Vec<AddressRequestsBucket>,
    /// Uncached / split ranges to query from ClickHouse.
    pub ranges: Vec<AddressRequestsTimeRange>,
}

/// Quarter hours eligible for caching (`getCountedBucketStarts`).
pub fn get_counted_bucket_starts(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    now: DateTime<Utc>,
    recent_since: DateTime<Utc>,
) -> Vec<DateTime<Utc>> {
    let settle_cutoff = now.timestamp_millis() - ADDRESS_REQUESTS_SETTLE_MINUTES * 60 * 1000;
    let settled_by = end
        .timestamp_millis()
        .min(settle_cutoff)
        .min(recent_since.timestamp_millis());

    let start_ms = start.timestamp_millis();
    let ceil_div = start_ms.div_euclid(ADDRESS_REQUESTS_BUCKET_MS)
        + i64::from(start_ms.rem_euclid(ADDRESS_REQUESTS_BUCKET_MS) != 0);
    let max_floor =
        settled_by.div_euclid(ADDRESS_REQUESTS_BUCKET_MS) - ADDRESS_REQUESTS_MAX_BUCKETS;
    let first_start = ceil_div.max(max_floor) * ADDRESS_REQUESTS_BUCKET_MS;

    let mut starts = Vec::new();
    let mut cursor = first_start;
    while cursor + ADDRESS_REQUESTS_BUCKET_MS <= settled_by {
        if let Some(dt) = DateTime::from_timestamp_millis(cursor) {
            starts.push(dt);
        }
        cursor += ADDRESS_REQUESTS_BUCKET_MS;
    }
    starts
}

/// Contiguous batch of quarter-hour buckets read in one ClickHouse catch-up query:
/// `(start, end, bucket_starts)`.
pub type CatchUpRead = (DateTime<Utc>, DateTime<Utc>, Vec<DateTime<Utc>>);

/// Groups uncached bucket starts into contiguous runs of at most 4 buckets, newest first
/// (`getCatchUpReads`).
pub fn get_catch_up_reads(starts: &[DateTime<Utc>]) -> Vec<CatchUpRead> {
    let mut newest_first = starts.to_vec();
    newest_first.sort_by(|a, b| b.cmp(a));
    let mut reads = Vec::new();
    let mut run: Vec<DateTime<Utc>> = Vec::new();

    let flush = |run: &mut Vec<DateTime<Utc>>, reads: &mut Vec<CatchUpRead>| {
        if run.is_empty() {
            return;
        }
        run.reverse();
        let start = run[0];
        let end = run[run.len() - 1] + Duration::milliseconds(ADDRESS_REQUESTS_BUCKET_MS);
        reads.push((start, end, std::mem::take(run)));
    };

    for start in newest_first {
        let should_flush = run.last().is_some_and(|prev| {
            (prev.timestamp_millis() - start.timestamp_millis()) != ADDRESS_REQUESTS_BUCKET_MS
                || run.len() >= ADDRESS_REQUESTS_BUCKETS_PER_READ
        });
        if should_flush {
            flush(&mut run, &mut reads);
        }
        run.push(start);
    }
    flush(&mut run, &mut reads);
    reads
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SinceShare {
    All,
    None,
    Split,
}

fn get_since_share(bucket: &AddressRequestsBucket, since: Option<DateTime<Utc>>) -> SinceShare {
    let Some(since) = since else {
        return SinceShare::All;
    };
    let moment = since.timestamp_millis();
    let start = bucket.start.timestamp_millis();
    if start > moment {
        return SinceShare::All;
    }
    if start + ADDRESS_REQUESTS_BUCKET_MS <= moment || bucket.total == 0 {
        return SinceShare::None;
    }
    if bucket
        .last_seen_at
        .is_some_and(|last| last.timestamp_millis() < moment)
    {
        return SinceShare::None;
    }
    if bucket
        .first_seen_at
        .is_some_and(|first| first.timestamp_millis() > moment)
    {
        return SinceShare::All;
    }
    SinceShare::Split
}

/// Plans cached vs live ClickHouse reads (`planAddressRequestsRead`).
pub fn plan_address_requests_read(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    since: Option<DateTime<Utc>>,
    buckets: Vec<AddressRequestsBucket>,
) -> AddressRequestsReadPlan {
    let mut counted: Vec<AddressRequestsBucket> = buckets
        .into_iter()
        .filter(|b| {
            b.start >= start
                && b.start.timestamp_millis() + ADDRESS_REQUESTS_BUCKET_MS <= end.timestamp_millis()
                && get_since_share(b, since) != SinceShare::Split
        })
        .collect();
    counted.sort_by_key(|b| b.start);

    let mut ranges = Vec::new();
    let mut read_from = start.timestamp_millis();
    for bucket in &counted {
        let b_start = bucket.start.timestamp_millis();
        if b_start > read_from {
            if let Some(from_dt) = DateTime::from_timestamp_millis(read_from) {
                ranges.push(AddressRequestsTimeRange {
                    start: from_dt,
                    end: bucket.start,
                    is_end_included: false,
                });
            }
        }
        read_from = read_from.max(b_start + ADDRESS_REQUESTS_BUCKET_MS);
    }
    if read_from <= end.timestamp_millis() {
        if let Some(from_dt) = DateTime::from_timestamp_millis(read_from) {
            ranges.push(AddressRequestsTimeRange {
                start: from_dt,
                end,
                is_end_included: true,
            });
        }
    }
    AddressRequestsReadPlan { counted, ranges }
}

fn earliest(left: Option<DateTime<Utc>>, right: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (left, right) {
        (Some(l), Some(r)) => Some(l.min(r)),
        (l, r) => l.or(r),
    }
}

fn latest(left: Option<DateTime<Utc>>, right: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (left, right) {
        (Some(l), Some(r)) => Some(l.max(r)),
        (l, r) => l.or(r),
    }
}

/// Sums cached buckets into one [`AddressRequestsSourceReading`] (`sumBuckets`).
pub fn sum_buckets(
    buckets: &[AddressRequestsBucket],
    since: Option<DateTime<Utc>>,
    max_traces: usize,
) -> AddressRequestsSourceReading {
    let mut reading = AddressRequestsSourceReading::default();
    let mut trace_ids: Vec<String> = Vec::new();
    let mut seen_traces: HashSet<String> = HashSet::new();
    let mut newest_first: Vec<&AddressRequestsBucket> = buckets.iter().collect();
    newest_first.sort_by_key(|a| std::cmp::Reverse(a.start));

    for bucket in newest_first {
        if bucket.total == 0 {
            continue;
        }
        reading.total += bucket.total;
        reading.first_seen_at = earliest(reading.first_seen_at, bucket.first_seen_at);
        reading.last_seen_at = latest(reading.last_seen_at, bucket.last_seen_at);
        reading.rejected += bucket.rejected;
        reading.through += bucket.through;
        reading.unknown += bucket.unknown;

        if get_since_share(bucket, since) == SinceShare::All {
            reading.after_since += bucket.total;
            reading.first_after_since = earliest(reading.first_after_since, bucket.first_seen_at);
            reading.through_after_since += bucket.through;
            reading.first_through_after_since =
                earliest(reading.first_through_after_since, bucket.first_through_at);
        }

        for tid in &bucket.through_trace_ids {
            if trace_ids.len() < max_traces && seen_traces.insert(tid.clone()) {
                trace_ids.push(tid.clone());
            }
        }
    }
    reading.through_trace_ids = trace_ids;
    reading
}

/// Valkey cache key (with namespace prefix matching Node `GlobalCache`: `{ns}-{key}`;
/// `getBucketCacheKey`).
pub fn get_bucket_cache_key(
    project_id: Uuid,
    source: AddressRequestsSource,
    address: &str,
    start: DateTime<Utc>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(address.as_bytes());
    let hex_full = hex::encode(hasher.finalize());
    let hash_prefix = &hex_full[..32];
    format!(
        "{ADDRESS_REQUESTS_BUCKET_CACHE_NAMESPACE}-{project_id}-{}-{hash_prefix}-{}",
        source.as_str(),
        start.timestamp_millis()
    )
}

/// Serializes one bucket to compact JSON (`writeBucket`).
pub fn write_bucket(bucket: &AddressRequestsBucket) -> String {
    if bucket.total == 0 {
        return json!({ "t": 0 }).to_string();
    }
    json!({
        "t": bucket.total,
        "f": bucket.first_seen_at.map(|d| d.timestamp_millis()),
        "l": bucket.last_seen_at.map(|d| d.timestamp_millis()),
        "r": bucket.rejected,
        "h": bucket.through,
        "u": bucket.unknown,
        "ft": bucket.first_through_at.map(|d| d.timestamp_millis()),
        "ids": bucket.through_trace_ids,
    })
    .to_string()
}

/// Deserializes a cached bucket (`readBucket`).
pub fn read_bucket(value: Option<&str>, start: DateTime<Utc>) -> Option<AddressRequestsBucket> {
    let parsed: Value = serde_json::from_str(value?).ok()?;
    let obj = parsed.as_object()?;
    let read_whole = |key: &str| -> Option<i64> {
        let v = obj.get(key)?;
        v.as_i64().filter(|&n| n >= 0)
    };
    let read_moment = |key: &str| -> Option<DateTime<Utc>> {
        let ms = obj.get(key)?.as_i64().filter(|&n| n > 0)?;
        DateTime::from_timestamp_millis(ms)
    };
    let total = read_whole("t")?;
    if total == 0 {
        return Some(AddressRequestsBucket::empty(start));
    }
    let first_seen_at = read_moment("f")?;
    let last_seen_at = read_moment("l")?;
    let rejected = read_whole("r")?;
    let through = read_whole("h")?;
    let unknown = read_whole("u")?;
    let trace_ids = obj
        .get("ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Some(AddressRequestsBucket {
        start,
        total,
        first_seen_at: Some(first_seen_at),
        last_seen_at: Some(last_seen_at),
        rejected,
        through,
        unknown,
        first_through_at: read_moment("ft"),
        through_trace_ids: trace_ids,
    })
}

/// Merges spans and logs readings as max-per-count (`mergeSourceReadings`).
pub fn merge_source_readings(
    spans: &AddressRequestsSourceReading,
    logs: &AddressRequestsSourceReading,
) -> AddressRequestsSourceReading {
    let mut trace_ids = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for tid in spans
        .through_trace_ids
        .iter()
        .chain(logs.through_trace_ids.iter())
    {
        if trace_ids.len() < ADDRESS_REQUESTS_MAX_TRACES && seen.insert(tid.clone()) {
            trace_ids.push(tid.clone());
        }
    }
    AddressRequestsSourceReading {
        total: spans.total.max(logs.total),
        first_seen_at: earliest(spans.first_seen_at, logs.first_seen_at),
        last_seen_at: latest(spans.last_seen_at, logs.last_seen_at),
        after_since: spans.after_since.max(logs.after_since),
        first_after_since: earliest(spans.first_after_since, logs.first_after_since),
        rejected: spans.rejected.max(logs.rejected),
        through: spans.through.max(logs.through),
        unknown: if spans.total >= logs.total {
            spans.unknown
        } else {
            logs.unknown
        },
        through_after_since: spans.through_after_since.max(logs.through_after_since),
        first_through_after_since: earliest(
            spans.first_through_after_since,
            logs.first_through_after_since,
        ),
        recent: spans.recent.max(logs.recent),
        through_trace_ids: trace_ids,
    }
}

/// Adds two non-overlapping source readings (`addSourceReadings`).
pub fn add_source_readings(
    first: &AddressRequestsSourceReading,
    second: &AddressRequestsSourceReading,
) -> AddressRequestsSourceReading {
    let mut trace_ids = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for tid in first
        .through_trace_ids
        .iter()
        .chain(second.through_trace_ids.iter())
    {
        if trace_ids.len() < ADDRESS_REQUESTS_MAX_TRACES && seen.insert(tid.clone()) {
            trace_ids.push(tid.clone());
        }
    }
    AddressRequestsSourceReading {
        total: first.total + second.total,
        first_seen_at: earliest(first.first_seen_at, second.first_seen_at),
        last_seen_at: latest(first.last_seen_at, second.last_seen_at),
        after_since: first.after_since + second.after_since,
        first_after_since: earliest(first.first_after_since, second.first_after_since),
        rejected: first.rejected + second.rejected,
        through: first.through + second.through,
        unknown: first.unknown + second.unknown,
        through_after_since: first.through_after_since + second.through_after_since,
        first_through_after_since: earliest(
            first.first_through_after_since,
            second.first_through_after_since,
        ),
        recent: first.recent + second.recent,
        through_trace_ids: trace_ids,
    }
}

/// Every spelling an address may appear under in telemetry (`getAddressRequestSpellings`).
pub fn get_address_request_spellings(address: &str) -> Vec<String> {
    let canonical = canonical_address(address).unwrap_or_else(|| address.to_string());
    let spellings = address_spellings(&canonical);
    if spellings.is_empty() {
        vec![address.to_string()]
    } else {
        spellings
    }
}

/// JSON body needles for an access log line (`getLogJsonClientNeedles`).
pub fn get_log_json_client_needles(address: &str) -> Vec<String> {
    log_address_attributes()
        .single()
        .iter()
        .flat_map(|field| {
            [
                format!(r#""{field}":"{address}""#),
                format!(r#""{field}": "{address}""#),
            ]
        })
        .collect()
}

/// Classifies telemetry coverage (`getAddressCoverage`).
pub fn get_address_coverage(
    server_spans: i64,
    with_address: i64,
    top_addresses: &[String],
    logs: i64,
) -> AddressCoverage {
    if server_spans == 0 {
        return if logs == 0 {
            AddressCoverage::NoTelemetry
        } else {
            AddressCoverage::Sees
        };
    }
    if with_address == 0 {
        return AddressCoverage::NoClientAddress;
    }
    match get_proxy_of_addresses(top_addresses) {
        Some(ProxyKind::Cloudflare) => AddressCoverage::ProxyAddresses,
        Some(ProxyKind::LoadBalancer) => AddressCoverage::LoadBalancerAddresses,
        None => AddressCoverage::Sees,
    }
}

fn read_ch_count(row: &Map<String, Value>, key: &str) -> i64 {
    let Some(val) = row.get(key) else {
        return 0;
    };
    let parsed = match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match parsed {
        Some(n) if n.is_finite() && n > 0.0 => n.trunc() as i64,
        _ => 0,
    }
}

fn read_ch_moment(row: &Map<String, Value>, key: &str) -> Option<DateTime<Utc>> {
    let dt = read_clickhouse_time(row.get(key))?;
    (dt.timestamp_millis() > 0).then_some(dt)
}

fn read_source_row(row: Option<&Map<String, Value>>) -> AddressRequestsSourceReading {
    let Some(row) = row else {
        return AddressRequestsSourceReading::default();
    };
    let total = read_ch_count(row, "total");
    if total == 0 {
        return AddressRequestsSourceReading::default();
    }
    let trace_ids = row
        .get("throughTraceIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string))
                .take(ADDRESS_REQUESTS_MAX_TRACES)
                .collect()
        })
        .unwrap_or_default();
    AddressRequestsSourceReading {
        total,
        first_seen_at: read_ch_moment(row, "firstSeen"),
        last_seen_at: read_ch_moment(row, "lastSeen"),
        after_since: read_ch_count(row, "afterSince"),
        first_after_since: read_ch_moment(row, "firstAfterSince"),
        rejected: read_ch_count(row, "rejected"),
        through: read_ch_count(row, "through"),
        unknown: read_ch_count(row, "unknown"),
        through_after_since: read_ch_count(row, "throughAfterSince"),
        first_through_after_since: read_ch_moment(row, "firstThroughAfterSince"),
        recent: read_ch_count(row, "recent"),
        through_trace_ids: trace_ids,
    }
}

fn read_bucket_rows(
    rows: &[Map<String, Value>],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Vec<AddressRequestsBucket> {
    let mut by_start: HashMap<i64, &Map<String, Value>> = HashMap::new();
    for row in rows {
        if let Some(val) = row.get("requestBucket") {
            let bucket_idx = match val {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => s.trim().parse::<i64>().ok(),
                _ => None,
            };
            if let Some(idx) = bucket_idx {
                by_start.insert(idx * ADDRESS_REQUESTS_BUCKET_MS, row);
            }
        }
    }
    let mut buckets = Vec::new();
    let mut cursor = start.timestamp_millis();
    while cursor < end.timestamp_millis() {
        if let Some(dt) = DateTime::from_timestamp_millis(cursor) {
            let reading = read_source_row(by_start.get(&cursor).copied());
            buckets.push(AddressRequestsBucket {
                start: dt,
                total: reading.total,
                first_seen_at: reading.first_seen_at,
                last_seen_at: reading.last_seen_at,
                rejected: reading.rejected,
                through: reading.through,
                unknown: reading.unknown,
                first_through_at: reading.first_through_after_since,
                through_trace_ids: reading.through_trace_ids,
            });
        }
        cursor += ADDRESS_REQUESTS_BUCKET_MS;
    }
    buckets
}

fn ch_query_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(ADDRESS_REQUESTS_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

/// The requests that hold the address under one of the names an event's address is read from, or
/// among those a forwarding header names: a count cannot ask of each header who wrote it.
fn push_is_from(stmt: &mut Statement, source: AddressRequestsSource, address: &str) {
    let spellings = get_address_request_spellings(address);
    let names = source.address_attributes();
    // A span holds one address where one belongs. A log line's field may add its port.
    let (whole, several) = match source {
        AddressRequestsSource::Spans => (names.single(), names.headers()),
        AddressRequestsSource::Logs => (Vec::new(), names.all()),
    };
    stmt.push_sql(" AND (");
    if !whole.is_empty() {
        stmt.push_sql("hasAny(");
        stmt.push_text_array_param(&spellings, ParamOptions::keep_out_of_plan());
        stmt.push_sql(&format!(", {}) OR ", values_of(&whole)));
    }
    stmt.push_sql(&format!("({} AND hasAny(", has_any_of(&several)));
    stmt.push_text_array_param(&spellings, ParamOptions::keep_out_of_plan());
    stmt.push_sql(&format!(", {}))", addresses_of(&several)));
    if source == AddressRequestsSource::Logs {
        let in_header = addresses_in(&format!(
            "arrayStringConcat(extractAll(body, '{}'), ' ')",
            json_header_pattern(&names.headers())
        ));
        for spelling in &spellings {
            stmt.push_sql(" OR (position(body, ");
            stmt.push_text_param(spelling, ParamOptions::keep_out_of_plan());
            stmt.push_sql(") > 0 AND (startsWith(body, ");
            stmt.push_text_param(&format!("{spelling} "), ParamOptions::keep_out_of_plan());
            stmt.push_sql(") OR multiSearchAny(body, ");
            let needles = get_log_json_client_needles(spelling);
            stmt.push_text_array_param(&needles, ParamOptions::keep_out_of_plan());
            stmt.push_sql(&format!(") OR has({in_header}, "));
            stmt.push_text_param(spelling, ParamOptions::keep_out_of_plan());
            stmt.push_sql(")))");
        }
    }
    stmt.push_sql(")");
}

/// What the headers of a JSON access log line hold, as a pattern in a ClickHouse literal.
fn json_header_pattern(names: &[&'static str]) -> String {
    let names: Vec<String> = names.iter().map(|name| name.replace('.', "[.]")).collect();
    format!(r#""(?:{})"\\s*:\\s*"([^"]*)""#, names.join("|"))
}

#[allow(clippy::too_many_arguments)]
fn build_requests_statement(
    database: &str,
    source: AddressRequestsSource,
    project_id: Uuid,
    address: &str,
    ranges: &[AddressRequestsTimeRange],
    since: Option<DateTime<Utc>>,
    recent_since: DateTime<Utc>,
    is_by_bucket: bool,
) -> Statement {
    let (table, time_col, status_expr, has_error_col) = match source {
        AddressRequestsSource::Spans => ("SpanItemV3", "startTime", SPAN_STATUS, true),
        AddressRequestsSource::Logs => ("LogItemV3", "time", LOG_STATUS, false),
    };
    let through_expr = if has_error_col {
        format!("(({status_expr} >= 200 AND {status_expr} < 400) OR {status_expr} >= 500 OR ({status_expr} = 0 AND statusCode = 2))")
    } else {
        format!("(({status_expr} >= 200 AND {status_expr} < 400) OR {status_expr} >= 500)")
    };
    let unknown_expr = if has_error_col {
        format!("({status_expr} = 0 AND statusCode != 2)")
    } else {
        format!("({status_expr} = 0)")
    };
    let since_dt =
        since.unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap_or(recent_since));
    let since_str = format_clickhouse_datetime64(since_dt);
    let recent_str = format_clickhouse_datetime64(recent_since);

    let mut stmt = Statement::new();
    stmt.push_sql("SELECT ");
    if is_by_bucket {
        stmt.push_sql(&format!(
            "intDiv(toUnixTimestamp64Milli({time_col}), {ADDRESS_REQUESTS_BUCKET_MS}) AS requestBucket, "
        ));
    }
    stmt.push_sql(&format!(
        "count() AS total, min({time_col}) AS firstSeen, max({time_col}) AS lastSeen, countIf({time_col} > "
    ));
    stmt.push_param(ChParamType::DateTime64, since_str.clone());
    stmt.push_sql(&format!(") AS afterSince, minIf({time_col}, {time_col} > "));
    stmt.push_param(ChParamType::DateTime64, since_str.clone());
    stmt.push_sql(&format!(
        ") AS firstAfterSince, countIf({status_expr} >= 400 AND {status_expr} < 500) AS rejected, countIf({through_expr}) AS through, countIf({unknown_expr}) AS unknown, countIf({through_expr} AND {time_col} > "
    ));
    stmt.push_param(ChParamType::DateTime64, since_str.clone());
    stmt.push_sql(&format!(
        ") AS throughAfterSince, minIf({time_col}, {through_expr} AND {time_col} > "
    ));
    stmt.push_param(ChParamType::DateTime64, since_str);
    stmt.push_sql(&format!(
        ") AS firstThroughAfterSince, countIf({time_col} >= "
    ));
    stmt.push_param(ChParamType::DateTime64, recent_str);
    stmt.push_sql(&format!(
        ") AS recent, groupUniqArrayIf({ADDRESS_REQUESTS_MAX_TRACES})(traceId, {through_expr} AND traceId != '') AS throughTraceIds FROM {database}.{table} WHERE projectId = "
    ));
    stmt.push_param(ChParamType::String, project_id.to_string());

    // Time ranges
    if let (Some(first), Some(last)) = (ranges.first(), ranges.last()) {
        let op = if last.is_end_included { "<=" } else { "<" };
        stmt.push_sql(&format!(" AND {time_col} >= "));
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(first.start),
        );
        stmt.push_sql(&format!(" AND {time_col} {op} "));
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(last.end),
        );

        if ranges.len() >= 2 {
            stmt.push_sql(" AND (");
            for (idx, r) in ranges.iter().enumerate() {
                let r_op = if r.is_end_included { "<=" } else { "<" };
                stmt.push_sql(if idx == 0 { "(" } else { " OR (" });
                stmt.push_sql(&format!("{time_col} >= "));
                stmt.push_param(
                    ChParamType::DateTime64,
                    format_clickhouse_datetime64(r.start),
                );
                stmt.push_sql(&format!(" AND {time_col} {r_op} "));
                stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(r.end));
                stmt.push_sql(")");
            }
            stmt.push_sql(")");
        }
    }

    if source == AddressRequestsSource::Spans {
        stmt.push_sql(" AND kind = ");
        stmt.push_param(ChParamType::String, "SPAN_KIND_SERVER");
    }
    push_is_from(&mut stmt, source, address);

    if is_by_bucket {
        stmt.push_sql(" GROUP BY requestBucket");
    }
    stmt
}

/// Bucket cache store trait (`AddressRequestsBucketStore`).
#[async_trait]
pub trait BucketStore: Send + Sync {
    /// Reads cached buckets for `starts`.
    async fn read(&self, starts: &[DateTime<Utc>]) -> HashMap<i64, AddressRequestsBucket>;
    /// Persists counted buckets, returning true if stored.
    async fn keep(&self, buckets: &[AddressRequestsBucket]) -> bool;
}

/// Cache-backed quarter-hour bucket store (`getCachedBucketStore`).
pub struct CacheBucketStore {
    cache: Option<Arc<dyn CacheBackend>>,
    project_id: Uuid,
    source: AddressRequestsSource,
    address: String,
}

impl std::fmt::Debug for CacheBucketStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheBucketStore")
            .field("has_cache", &self.cache.is_some())
            .field("project_id", &self.project_id)
            .field("source", &self.source)
            .field("address", &self.address)
            .finish()
    }
}

#[async_trait]
impl BucketStore for CacheBucketStore {
    async fn read(&self, starts: &[DateTime<Utc>]) -> HashMap<i64, AddressRequestsBucket> {
        let mut kept = HashMap::new();
        let Some(cache) = &self.cache else {
            return kept;
        };
        for &start in starts {
            let key = get_bucket_cache_key(self.project_id, self.source, &self.address, start);
            match cache.get(&key).await {
                Ok(raw) => {
                    if let Some(bucket) = read_bucket(raw.as_deref(), start) {
                        kept.insert(start.timestamp_millis(), bucket);
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        "AddressRequestBuckets: could not read cached {} bucket for project {}: {err}",
                        self.source.as_str(),
                        self.project_id
                    );
                    break;
                }
            }
        }
        kept
    }

    async fn keep(&self, buckets: &[AddressRequestsBucket]) -> bool {
        if buckets.is_empty() {
            return true;
        }
        let Some(cache) = &self.cache else {
            return false;
        };
        let ttl = StdDuration::from_secs(ADDRESS_REQUESTS_BUCKET_EXPIRES_IN_SECONDS);
        for bucket in buckets {
            let key =
                get_bucket_cache_key(self.project_id, self.source, &self.address, bucket.start);
            if let Err(err) = cache.set(&key, write_bucket(bucket), ttl).await {
                tracing::warn!(
                    "AddressRequestBuckets: could not keep {} bucket for project {}: {err}",
                    self.source.as_str(),
                    self.project_id
                );
                return false;
            }
        }
        true
    }
}

async fn read_ch_rows(
    ch: &ClickHouseClient,
    stmt: Statement,
) -> Result<Vec<Map<String, Value>>, EvidenceReadError> {
    let settings = ch_query_settings();
    ch.query_statement_rows::<Map<String, Value>>(&stmt, &settings)
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))
}

#[allow(clippy::too_many_arguments)]
async fn read_source_requests(
    ch: &ClickHouseClient,
    cache: Option<Arc<dyn CacheBackend>>,
    project_id: Uuid,
    source: AddressRequestsSource,
    address: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    since: Option<DateTime<Utc>>,
    recent_since: DateTime<Utc>,
    now: DateTime<Utc>,
    started_at: Instant,
) -> Result<AddressRequestsSourceReading, EvidenceReadError> {
    let store = CacheBucketStore {
        cache,
        project_id,
        source,
        address: address.to_string(),
    };
    let starts = get_counted_bucket_starts(start, end, now, recent_since);
    let mut counted = store.read(&starts).await;
    let mut kept: usize = 0;

    let uncached: Vec<DateTime<Utc>> = starts
        .iter()
        .copied()
        .filter(|s| !counted.contains_key(&s.timestamp_millis()))
        .collect();

    for (range_start, range_end, _batch_starts) in get_catch_up_reads(&uncached) {
        if started_at.elapsed().as_millis() >= u128::from(ADDRESS_REQUESTS_CATCH_UP_BUDGET_MS) {
            break;
        }
        let stmt = build_requests_statement(
            ch.database(),
            source,
            project_id,
            address,
            &[AddressRequestsTimeRange {
                start: range_start,
                end: range_end,
                is_end_included: false,
            }],
            None,
            range_end,
            true,
        );
        let rows = read_ch_rows(ch, stmt).await?;
        let buckets = read_bucket_rows(&rows, range_start, range_end);
        if store.keep(&buckets).await {
            kept += buckets.len();
        }
        for bucket in buckets {
            counted.insert(bucket.start.timestamp_millis(), bucket);
        }
    }

    let uncounted = starts
        .iter()
        .filter(|s| !counted.contains_key(&s.timestamp_millis()))
        .count();
    if uncounted > 0 {
        return Err(EvidenceReadError::StillReading { uncounted, kept });
    }

    let buckets_for_plan: Vec<AddressRequestsBucket> = starts
        .iter()
        .filter_map(|s| counted.remove(&s.timestamp_millis()))
        .collect();
    let plan = plan_address_requests_read(start, end, since, buckets_for_plan);
    let read = if plan.ranges.is_empty() {
        AddressRequestsSourceReading::default()
    } else {
        let stmt = build_requests_statement(
            ch.database(),
            source,
            project_id,
            address,
            &plan.ranges,
            since,
            recent_since,
            false,
        );
        let rows = read_ch_rows(ch, stmt).await?;
        read_source_row(rows.first())
    };
    let summed = sum_buckets(&plan.counted, since, ADDRESS_REQUESTS_MAX_TRACES);
    Ok(add_source_readings(&read, &summed))
}

fn pick_requests_read_error(errors: Vec<EvidenceReadError>) -> EvidenceReadError {
    for err in &errors {
        if matches!(err, EvidenceReadError::Failed(_)) {
            return err.clone();
        }
    }
    errors
        .into_iter()
        .min_by_key(|e| match e {
            EvidenceReadError::StillReading { kept, .. } => *kept,
            EvidenceReadError::Failed(_) => 0,
        })
        .unwrap_or_else(|| EvidenceReadError::Failed("The read failed.".to_string()))
}

/// Reads requests from `address` across `SpanItemV3` and `LogItemV3` (`AddressRequests.read`).
#[allow(clippy::too_many_arguments)]
pub async fn read_address_requests(
    ch: &ClickHouseClient,
    cache: Option<Arc<dyn CacheBackend>>,
    project_id: Uuid,
    address: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    since: Option<DateTime<Utc>>,
    recent_since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<AddressRequestsReading, EvidenceReadError> {
    let canonical = canonical_address(address).unwrap_or_else(|| address.to_string());
    let started_at = Instant::now();
    let (spans_res, logs_res) = tokio::join!(
        read_source_requests(
            ch,
            cache.clone(),
            project_id,
            AddressRequestsSource::Spans,
            &canonical,
            start,
            end,
            since,
            recent_since,
            now,
            started_at,
        ),
        read_source_requests(
            ch,
            cache,
            project_id,
            AddressRequestsSource::Logs,
            &canonical,
            start,
            end,
            since,
            recent_since,
            now,
            started_at,
        ),
    );
    match (spans_res, logs_res) {
        (Ok(spans), Ok(logs)) => {
            let merged = merge_source_readings(&spans, &logs);
            Ok(AddressRequestsReading {
                address: canonical,
                window_start: start,
                window_end: end,
                since,
                total: merged.total,
                first_seen_at: merged.first_seen_at,
                last_seen_at: merged.last_seen_at,
                after_since: merged.after_since,
                first_after_since: merged.first_after_since,
                rejected: merged.rejected,
                through: merged.through,
                unknown: merged.unknown,
                through_after_since: merged.through_after_since,
                first_through_after_since: merged.first_through_after_since,
                recent: merged.recent,
                through_trace_ids: merged.through_trace_ids,
            })
        }
        (s, l) => {
            let mut errs = Vec::new();
            if let Err(e) = s {
                errs.push(e);
            }
            if let Err(e) = l {
                errs.push(e);
            }
            Err(pick_requests_read_error(errs))
        }
    }
}

/// Counts total requests from `address` in `[start, end]` (`AddressRequests.countInWindow`).
pub async fn count_address_requests_in_window(
    ch: &ClickHouseClient,
    cache: Option<Arc<dyn CacheBackend>>,
    project_id: Uuid,
    address: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<i64, EvidenceReadError> {
    let reading =
        read_address_requests(ch, cache, project_id, address, start, end, None, end, now).await?;
    Ok(reading.total)
}

/// Reads address telemetry coverage over the last hour (`AddressRequests.readCoverage`).
pub async fn read_address_coverage(
    ch: &ClickHouseClient,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<AddressCoverageReading, EvidenceReadError> {
    let since = now - Duration::hours(1);
    let since_str = format_clickhouse_datetime64(since);
    let db = ch.database();

    // The client's address as the app reports it, the first a header names, or the connection's.
    let names = span_address_attributes();
    let client_expr = format!(
        "arrayFirst(value -> value != '', arrayConcat({}, [arrayElement({}, 1)], {}))",
        values_of(&names.forwarded_client),
        addresses_of(&names.headers()),
        values_of(&names.peer)
    );
    let mut span_stmt = Statement::new();
    span_stmt.push_sql(&format!(
        "SELECT count() AS serverSpans, countIf({client_expr} != '') AS withAddress, uniqIf({client_expr}, {client_expr} != '') AS addressCount, topKIf({COVERAGE_TOP_ADDRESSES})({client_expr}, {client_expr} != '') AS topAddresses FROM {db}.SpanItemV3 WHERE projectId = "
    ));
    span_stmt.push_param(ChParamType::String, project_id.to_string());
    span_stmt.push_sql(" AND startTime >= ");
    span_stmt.push_param(ChParamType::DateTime64, since_str.clone());
    span_stmt.push_sql(" AND kind = ");
    span_stmt.push_param(ChParamType::String, "SPAN_KIND_SERVER");

    let mut log_stmt = Statement::new();
    log_stmt.push_sql(&format!(
        "SELECT count() AS logs FROM {db}.LogItemV3 WHERE projectId = "
    ));
    log_stmt.push_param(ChParamType::String, project_id.to_string());
    log_stmt.push_sql(" AND time >= ");
    log_stmt.push_param(ChParamType::DateTime64, since_str);

    let (span_rows, log_rows) =
        tokio::try_join!(read_ch_rows(ch, span_stmt), read_ch_rows(ch, log_stmt),)?;
    let span_row = span_rows.first();
    let log_row = log_rows.first();
    let server_spans = span_row
        .map(|r| read_ch_count(r, "serverSpans"))
        .unwrap_or(0);
    let with_address = span_row
        .map(|r| read_ch_count(r, "withAddress"))
        .unwrap_or(0);
    let address_count = span_row
        .map(|r| read_ch_count(r, "addressCount"))
        .unwrap_or(0);
    let top_addresses: Vec<String> = span_row
        .and_then(|r| r.get("topAddresses"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let logs = log_row.map(|r| read_ch_count(r, "logs")).unwrap_or(0);

    let coverage = get_address_coverage(server_spans, with_address, &top_addresses, logs);
    Ok(AddressCoverageReading {
        coverage: Some(coverage),
        top_addresses,
        address_count,
    })
}
