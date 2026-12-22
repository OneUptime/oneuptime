//! Which of a batch of security events are stored already, as Node's `SecurityEventDedupe.ts`
//! asks: a connection's poll, a backfill and the telemetry scan read records again - an overlap,
//! a late sweep, a window judged twice - and store each once.
//!
//! The ids are looked up where a copy of their record can be stored: a security event is kept by
//! its time, so a record with a time of its own is looked for around it ([`stored_time_range`]),
//! and only one whose source gives no time, or moves it, across everything the project has.
//! Every replica is asked, and a read that fails fails the check: an answer some replica did not
//! give would store records twice.

use crate::security_event_rows::is_security_event_time_kept;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError, ParamOptions,
    QuerySettings, SettingValue, Statement, TimeoutOverflowMode,
};
use ou_security::normalized_event::{NormalizedEvent, StoredTimeRange};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::time::Instant;
use uuid::Uuid;

/// The most ids one read asks for (`SECURITY_EVENT_DEDUPE_CHUNK_SIZE`).
pub const SECURITY_EVENT_DEDUPE_CHUNK_SIZE: usize = 1000;
/// The most its ids may take in the request (`MAX_WATCHLIST_BYTES_PER_PARAMETER`).
pub const SECURITY_EVENT_DEDUPE_MAX_CHUNK_ID_BYTES: usize = 100 * 1024;
/// How long one check may take in all (`SECURITY_EVENT_DEDUPE_TIME_LIMIT_MS`).
pub const SECURITY_EVENT_DEDUPE_TIME_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(2 * 60);
/// How long one of its reads may take.
pub const SECURITY_EVENT_DEDUPE_READ_TIME_LIMIT_IN_SECONDS: u32 = 30;
/// How far either side of a record's time its copy is looked for
/// (`SECURITY_EVENT_DEDUPE_TIME_SLACK_MS`).
pub const SECURITY_EVENT_DEDUPE_TIME_SLACK_MS: i64 = 60 * 1000;
/// The most stretches of time one read names.
pub const SECURITY_EVENT_DEDUPE_MAX_TIME_RANGES_PER_READ: usize = 32;
/// How far back a record ahead of the clock is looked for: an earlier read may have stamped it
/// with when it was stored.
pub const SECURITY_EVENT_DEDUPE_AHEAD_OF_CLOCK_LOOKBACK_MS: i64 = 2 * 60 * 60 * 1000;

/// The storage table behind `SecurityEventItemV1`, one part of it on each shard.
const SECURITY_EVENT_STORAGE_TABLE: &str = "SecurityEventItemV1Local";

/// A stretch of time, both ends in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRange {
    /// Its start.
    pub start: DateTime<Utc>,
    /// Its end.
    pub end: DateTime<Utc>,
}

/// The ids of a batch, and where each one's copy can be stored (`SecurityEventDedupeLookup`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DedupeLookup {
    /// Every id and alias, each once, in order.
    pub ids: Vec<String>,
    /// Where a copy of an id can be; one that is not here can be anywhere.
    pub stored_between: HashMap<String, TimeRange>,
}

/// What a caller knows of where a record's copy can be stored, beside its time.
pub type AlsoStoredBetween<'a> = dyn Fn(&NormalizedEvent) -> Option<TimeRange> + Send + Sync + 'a;

/// How a batch is looked up.
#[derive(Clone, Copy)]
pub struct LookupOptions<'a> {
    /// The time of the check.
    pub now: DateTime<Utc>,
    /// Whether a copy can be stored as late as now.
    pub stored_until_now: bool,
    /// The caller's own stretch for a record.
    pub also_stored_between: Option<&'a AlsoStoredBetween<'a>>,
}

impl std::fmt::Debug for LookupOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LookupOptions")
            .field("now", &self.now)
            .field("stored_until_now", &self.stored_until_now)
            .field("also_stored_between", &self.also_stored_between.is_some())
            .finish()
    }
}

impl<'a> LookupOptions<'a> {
    /// A check at `now` that goes by the records' own times.
    pub fn at(now: DateTime<Utc>) -> Self {
        Self {
            now,
            stored_until_now: false,
            also_stored_between: None,
        }
    }
}

fn millis(at: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(at)
}

/// Where a copy of `event` can be stored, `None` for anywhere (`getStoredTimeRange`): around its
/// own time, the producer's stretch and the caller's; anywhere when its source gave no time or
/// moves it, or when a row does not keep its time.
pub fn stored_time_range(
    event: &NormalizedEvent,
    options: &LookupOptions<'_>,
) -> Option<TimeRange> {
    if event.stored_time_range == StoredTimeRange::Anywhere
        || !is_security_event_time_kept(event.time, options.now)
    {
        return None;
    }
    let now_ms = options.now.timestamp_millis();
    let mut start = event.time.timestamp_millis();
    let mut end = start;
    let producer = match &event.stored_time_range {
        StoredTimeRange::Between {
            start_time,
            end_time,
        } => Some(TimeRange {
            start: *start_time,
            end: *end_time,
        }),
        _ => None,
    };
    let caller = options.also_stored_between.and_then(|also| also(event));
    for range in [producer, caller].into_iter().flatten() {
        let (from, to) = (range.start.timestamp_millis(), range.end.timestamp_millis());
        start = start.min(from).min(to);
        end = end.max(from).max(to);
    }
    if options.stored_until_now {
        end = end.max(now_ms);
    }
    if end > now_ms + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS {
        start = start.min(now_ms - SECURITY_EVENT_DEDUPE_AHEAD_OF_CLOCK_LOOKBACK_MS);
    }
    Some(TimeRange {
        start: millis(start - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS)?,
        end: millis(end + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS)?,
    })
}

/// The ids of `events`, and where each one's copy can be (`lookupOf`). An id two records share is
/// looked for where either's copy can be, and anywhere if either can be anywhere.
pub fn lookup_of(events: &[NormalizedEvent], options: &LookupOptions<'_>) -> DedupeLookup {
    let mut lookup = DedupeLookup::default();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut anywhere: HashSet<&str> = HashSet::new();
    for event in events {
        let range = stored_time_range(event, options);
        let uids = std::iter::once(event.event_uid.as_str()).chain(
            event
                .event_uid_aliases
                .iter()
                .map(String::as_str)
                .filter(|alias| !alias.is_empty()),
        );
        for uid in uids {
            if seen.insert(uid) {
                lookup.ids.push(uid.to_string());
            }
            let Some(range) = range else {
                anywhere.insert(uid);
                lookup.stored_between.remove(uid);
                continue;
            };
            if anywhere.contains(uid) {
                continue;
            }
            lookup
                .stored_between
                .entry(uid.to_string())
                .and_modify(|known| {
                    known.start = known.start.min(range.start);
                    known.end = known.end.max(range.end);
                })
                .or_insert(range);
        }
    }
    lookup
}

/// `ranges` in time order, those that overlap as one, and past `max` the closest joined, so every
/// one is still read (`mergeTimeRanges`).
pub fn merge_time_ranges(ranges: &[TimeRange], max: usize) -> Vec<TimeRange> {
    let mut sorted = ranges.to_vec();
    sorted.sort_by_key(|range| range.start);
    let mut merged: Vec<TimeRange> = Vec::new();
    for range in sorted {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    if merged.len() <= max {
        return merged;
    }
    // The widest gaps stay gaps.
    let mut gaps: Vec<(usize, Duration)> = merged
        .windows(2)
        .enumerate()
        .map(|(index, pair)| (index, pair[1].start - pair[0].end))
        .collect();
    gaps.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let kept: BTreeSet<usize> = gaps
        .into_iter()
        .take(max.saturating_sub(1))
        .map(|(index, _)| index)
        .collect();
    let mut limited: Vec<TimeRange> = Vec::new();
    for (index, range) in merged.into_iter().enumerate() {
        match limited.last_mut() {
            Some(last) if !kept.contains(&(index - 1)) => last.end = range.end,
            _ => limited.push(range),
        }
    }
    limited
}

/// One read of a check: its ids, and the stretches they are looked for in, none for everywhere
/// (`SecurityEventDedupeRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DedupeRead {
    /// The ids asked for.
    pub ids: Vec<String>,
    /// Where.
    pub time_ranges: Vec<TimeRange>,
}

/// What a text takes in a request's parameter, escaped and URL encoded
/// (`getParameterTextUrlBytes`).
fn parameter_text_url_bytes(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '0'..='9' | 'A'..='Z' | 'a'..='z' | '*' | '-' | '.' | '_' | ' ' => 1,
            '\t' | '\n' | '\r' => 4,
            '\'' | '\\' => 6,
            c => c.len_utf8() * 3,
        })
        .sum()
}

/// What one value takes inside a list parameter: the value between quotes, and the comma after it
/// (`getWatchlistValueUrlBytes`).
pub fn list_value_url_bytes(value: &str) -> usize {
    parameter_text_url_bytes(value) + 9
}

fn chunk<T>(entries: Vec<T>, id_of: impl Fn(&T) -> &str) -> Vec<Vec<T>> {
    let mut chunks: Vec<Vec<T>> = Vec::new();
    let mut current: Vec<T> = Vec::new();
    let mut bytes = 0;
    for entry in entries {
        let entry_bytes = list_value_url_bytes(id_of(&entry));
        if !current.is_empty()
            && (current.len() >= SECURITY_EVENT_DEDUPE_CHUNK_SIZE
                || bytes + entry_bytes > SECURITY_EVENT_DEDUPE_MAX_CHUNK_ID_BYTES)
        {
            chunks.push(std::mem::take(&mut current));
            bytes = 0;
        }
        current.push(entry);
        bytes += entry_bytes;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// The reads of a check (`planReads`): the ids with a stretch in time order, then the rest, looked
/// for across everything; a thousand at a time, and fewer when they are long.
pub fn plan_reads(lookup: &DedupeLookup) -> Vec<DedupeRead> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut timed: Vec<(&str, TimeRange)> = Vec::new();
    let mut anywhere: Vec<&str> = Vec::new();
    for id in &lookup.ids {
        if !seen.insert(id) {
            continue;
        }
        match lookup.stored_between.get(id) {
            Some(range) if range.start <= range.end => timed.push((id, *range)),
            _ => anywhere.push(id),
        }
    }
    timed.sort_by(|a, b| a.1.start.cmp(&b.1.start).then(a.1.end.cmp(&b.1.end)));
    let mut reads: Vec<DedupeRead> = chunk(timed, |entry| entry.0)
        .into_iter()
        .map(|entries| DedupeRead {
            ids: entries.iter().map(|(id, _)| (*id).to_string()).collect(),
            time_ranges: merge_time_ranges(
                &entries.iter().map(|(_, range)| *range).collect::<Vec<_>>(),
                SECURITY_EVENT_DEDUPE_MAX_TIME_RANGES_PER_READ,
            ),
        })
        .collect();
    reads.extend(
        chunk(anywhere, |id| id)
            .into_iter()
            .map(|entries| DedupeRead {
                ids: entries.into_iter().map(str::to_string).collect(),
                time_ranges: Vec::new(),
            }),
    );
    reads
}

/// The source a check is about: one project's events of one product.
#[derive(Debug, Clone, Copy)]
pub struct DedupeSource<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The events' `vendorName`.
    pub vendor_name: &'a str,
    /// The events' `productName`.
    pub product_name: &'a str,
    /// The ClickHouse cluster (`CLICKHOUSE_CLUSTER_NAME`).
    pub cluster: &'a str,
}

/// The statement of one read, every replica asked (`buildReadStatement`).
pub fn read_statement(
    database: &str,
    source: &DedupeSource<'_>,
    read: &DedupeRead,
    with_stored_at: bool,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT DISTINCT eventUid");
    if with_stored_at {
        stmt.push_sql(", toUnixTimestamp64Milli(time) AS storedAtMs");
    }
    stmt.push_sql(" FROM clusterAllReplicas(");
    stmt.push_param(ChParamType::String, source.cluster);
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::String, database);
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::String, SECURITY_EVENT_STORAGE_TABLE);
    stmt.push_sql(") WHERE projectId = ");
    stmt.push_param(ChParamType::String, source.project_id.to_string());
    stmt.push_sql(" AND vendorName = ");
    stmt.push_text_param(source.vendor_name, ParamOptions::plain());
    stmt.push_sql(" AND productName = ");
    stmt.push_text_param(source.product_name, ParamOptions::plain());
    if !read.time_ranges.is_empty() {
        stmt.push_sql(" AND (");
        for (index, range) in read.time_ranges.iter().enumerate() {
            if index > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.push_sql("(time >= ");
            stmt.push_param(
                ChParamType::DateTime64,
                format_clickhouse_datetime64(range.start),
            );
            stmt.push_sql(" AND time <= ");
            stmt.push_param(
                ChParamType::DateTime64,
                format_clickhouse_datetime64(range.end),
            );
            stmt.push_sql(")");
        }
        stmt.push_sql(")");
    }
    stmt.push_sql(" AND eventUid IN ");
    stmt.push_text_array_param(&read.ids, ParamOptions::plain());
    stmt
}

fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(SECURITY_EVENT_DEDUPE_READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
    .with_additional("skip_unavailable_shards", SettingValue::Int(0))
}

/// Why a check could not answer.
#[derive(Debug, thiserror::Error)]
pub enum DedupeError {
    /// It ran out of time (`SecurityEventDedupeTimeoutError`).
    #[error("Checking which of these records are already stored timed out. A smaller time range checks fewer records at once.")]
    TimedOut,
    /// ClickHouse refused a read.
    #[error("Which of these records are already stored could not be read: {0}")]
    ClickHouse(#[from] ClickHouseError),
    /// The caller's lock could not be kept between two reads.
    #[error("{0}")]
    Lock(String),
}

/// Keeps the caller's lock while a check goes on, asked before each read after the first.
pub type KeepLock<'a> =
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> + Send + Sync + 'a;

/// What a check found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExistingEvents {
    /// The ids that are stored.
    pub ids: HashSet<String>,
    /// When the copies of each are, when the check was asked for it.
    pub stored_at: HashMap<String, Vec<DateTime<Utc>>>,
}

fn stored_at_ms(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::String(text) => text.trim().parse().ok(),
        Value::Number(number) => number.as_i64(),
        _ => None,
    }
}

/// Which of the ids of `lookup` the source has stored (`findExistingEventUids`).
///
/// # Errors
///
/// When ClickHouse cannot answer every read in time: a check that does not know must not let the
/// records be stored again.
pub async fn find_existing_event_uids(
    clickhouse: &ClickHouseClient,
    source: &DedupeSource<'_>,
    lookup: &DedupeLookup,
    keep_lock: Option<&KeepLock<'_>>,
    with_stored_at: bool,
) -> Result<ExistingEvents, DedupeError> {
    let mut existing = ExistingEvents::default();
    let started = Instant::now();
    for (index, read) in plan_reads(lookup).iter().enumerate() {
        if started.elapsed() >= SECURITY_EVENT_DEDUPE_TIME_LIMIT {
            return Err(DedupeError::TimedOut);
        }
        if let Some(keep_lock) = keep_lock.filter(|_| index > 0) {
            keep_lock().await.map_err(DedupeError::Lock)?;
        }
        let statement = read_statement(clickhouse.database(), source, read, with_stored_at);
        let rows = clickhouse
            .query_statement_json_values(&statement, &read_settings())
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    DedupeError::TimedOut
                } else {
                    DedupeError::ClickHouse(error)
                }
            })?;
        for row in rows {
            let Some(uid) = row.get("eventUid").and_then(Value::as_str) else {
                continue;
            };
            if with_stored_at {
                if let Some(at) = stored_at_ms(row.get("storedAtMs")).and_then(millis) {
                    existing
                        .stored_at
                        .entry(uid.to_string())
                        .or_default()
                        .push(at);
                }
            }
            existing.ids.insert(uid.to_string());
        }
    }
    Ok(existing)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60 * 1000;
    const HOUR: i64 = 60 * MINUTE;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-10-05T12:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn at(offset_ms: i64) -> DateTime<Utc> {
        now() + Duration::milliseconds(offset_ms)
    }

    fn event(uid: &str, time: DateTime<Utc>) -> NormalizedEvent {
        NormalizedEvent {
            event_uid: uid.to_string(),
            time,
            ..NormalizedEvent::default()
        }
    }

    fn range(start: i64, end: i64) -> TimeRange {
        TimeRange {
            start: at(start),
            end: at(end),
        }
    }

    #[test]
    fn a_copy_is_looked_for_around_the_records_own_time_and_anywhere_without_one() {
        let options = LookupOptions::at(now());
        assert_eq!(
            stored_time_range(&event("a", at(-3 * HOUR)), &options),
            Some(range(-3 * HOUR - MINUTE, -3 * HOUR + MINUTE))
        );
        let mut stamped = event("a", now());
        stamped.stored_time_range = StoredTimeRange::Anywhere;
        assert_eq!(stored_time_range(&stamped, &options), None);
        // A time a row does not keep: the row has when it was stored.
        for time in [at(-400 * 24 * HOUR), at(2 * HOUR)] {
            assert_eq!(stored_time_range(&event("a", time), &options), None);
        }
        // A little ahead of the clock: an earlier read may have stamped it.
        assert_eq!(
            stored_time_range(&event("a", at(45 * MINUTE)), &options),
            Some(range(-2 * HOUR - MINUTE, 46 * MINUTE))
        );
    }

    #[test]
    fn the_producers_stretch_the_callers_and_up_to_now_are_all_read() {
        let mut read = event("a", at(-10 * MINUTE));
        read.stored_time_range = StoredTimeRange::Between {
            start_time: at(-30 * MINUTE),
            end_time: at(-5 * MINUTE),
        };
        let caller =
            |_: &NormalizedEvent| -> Option<TimeRange> { Some(range(-HOUR, -20 * MINUTE)) };
        let options = LookupOptions {
            now: now(),
            stored_until_now: true,
            also_stored_between: Some(&caller),
        };
        assert_eq!(
            stored_time_range(&read, &options),
            Some(range(-HOUR - MINUTE, MINUTE))
        );
    }

    #[test]
    fn each_id_is_looked_up_once_where_any_of_its_records_can_be() {
        let mut first = event("a", at(-2 * HOUR));
        first.event_uid_aliases = vec!["old-a".to_string(), String::new()];
        let mut anywhere = event("shared", at(-HOUR));
        anywhere.stored_time_range = StoredTimeRange::Anywhere;
        let lookup = lookup_of(
            &[
                first,
                event("a", at(-HOUR)),
                event("shared", at(-HOUR)),
                anywhere,
                event("shared", at(-HOUR)),
            ],
            &LookupOptions::at(now()),
        );
        assert_eq!(lookup.ids, ["a", "old-a", "shared"]);
        assert_eq!(
            lookup.stored_between.get("a"),
            Some(&range(-2 * HOUR - MINUTE, -HOUR + MINUTE))
        );
        assert_eq!(
            lookup.stored_between.get("old-a"),
            Some(&range(-2 * HOUR - MINUTE, -2 * HOUR + MINUTE))
        );
        assert_eq!(lookup.stored_between.get("shared"), None);
    }

    #[test]
    fn stretches_that_overlap_are_one_and_the_closest_are_joined_past_the_most() {
        assert_eq!(
            merge_time_ranges(&[range(10, 20), range(0, 5), range(15, 30)], 32),
            [range(0, 5), range(10, 30)]
        );
        let apart: Vec<TimeRange> = [0, 10, 12, 100, 101, 1000]
            .iter()
            .map(|start| range(start * MINUTE, start * MINUTE + 1))
            .collect();
        assert_eq!(
            merge_time_ranges(&apart, 3),
            [
                range(0, 12 * MINUTE + 1),
                range(100 * MINUTE, 101 * MINUTE + 1),
                range(1000 * MINUTE, 1000 * MINUTE + 1)
            ]
        );
    }

    #[test]
    fn ids_are_read_a_thousand_at_a_time_those_with_a_stretch_first() {
        let events: Vec<NormalizedEvent> = (0..1500)
            .map(|index| event(&format!("e-{index}"), at(-(index as i64) * 1000)))
            .collect();
        let mut lookup = lookup_of(&events, &LookupOptions::at(now()));
        lookup.ids.push("no-time".to_string());
        let reads = plan_reads(&lookup);
        assert_eq!(
            reads.iter().map(|r| r.ids.len()).collect::<Vec<_>>(),
            [1000, 500, 1]
        );
        // In time order: the oldest first.
        assert_eq!(reads[0].ids.first().map(String::as_str), Some("e-1499"));
        assert_eq!(reads[0].time_ranges.len(), 1);
        assert_eq!(reads[2].time_ranges, []);
        // Long ids are split before a parameter would pass what ClickHouse takes.
        let long = DedupeLookup {
            ids: (0..300)
                .map(|i| format!("{i}-{}", "x".repeat(1000)))
                .collect(),
            stored_between: HashMap::new(),
        };
        for read in plan_reads(&long) {
            let bytes: usize = read.ids.iter().map(|id| list_value_url_bytes(id)).sum();
            assert!(bytes <= SECURITY_EVENT_DEDUPE_MAX_CHUNK_ID_BYTES);
        }
    }
}
