//! Local WAL coalescing, error classification, flush delivery, and schema migrations.

use super::deserializer::*;
use super::*;
use crate::insert_partitions::{
    day_column, first_recent_day, slice_ndjson_by_partition, split_ndjson_by_partition_halves,
    table_rows_partition, MERGEABLE_MAX_PARTITIONS, SLICE_MAX_PARTITIONS,
};
use crate::insert_refusals::{of_kept_rows, unreadable_value};
use crate::telemetry_writer::ROWS_REFUSED;
use crate::wal::{LocalDiskWal, WalRecord};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use ou_runtime::app_metrics::telemetry_ingest;
use ou_runtime::turns::out_of_the_way;
use ou_wire::{ndjson_rows, text_of_row};
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Semaphore;

pub(super) async fn join_all_futures<'a, T>(
    mut futures: Vec<Pin<Box<dyn Future<Output = T> + Send + 'a>>>,
) -> Vec<T> {
    let mut results: Vec<Option<T>> = (0..futures.len()).map(|_| None).collect();
    let mut pending: Vec<Option<Pin<Box<dyn Future<Output = T> + Send + 'a>>>> =
        futures.drain(..).map(Some).collect();
    std::future::poll_fn(|cx| {
        let mut all_done = true;
        for (idx, slot) in pending.iter_mut().enumerate() {
            if let Some(fut) = slot.as_mut() {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(val) => {
                        results[idx] = Some(val);
                        *slot = None;
                    }
                    Poll::Pending => {
                        all_done = false;
                    }
                }
            }
        }
        if all_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    results.into_iter().flatten().collect()
}

pub(super) struct MergedWalBatch {
    pub(super) table: String,
    pub(super) payload: Vec<u8>,
    /// Byte ranges of each source `WalRecord` slice coalesced into `payload`, so a permanent
    /// row-data error on one sender's record can retry each source record on its own budget
    /// instead of exhausting a shared split budget and dropping other projects' rows.
    pub(super) record_ranges: Vec<Range<usize>>,
    pub(super) source_records: usize,
    pub(super) rows: usize,
    /// True when this batch is of a backfill ([`take_histories`], or a record that spans more than
    /// `MERGEABLE_MAX_PARTITIONS`): it must be written synchronously, without normal records in it
    /// (#21223).
    pub(super) isolated_by_partition: bool,
}

impl MergedWalBatch {
    /// Its rows as the log keeps them, to be sent again.
    fn into_record(self) -> WalRecord {
        WalRecord {
            table: self.table,
            payload: self.payload,
        }
    }
}

/// `payload` in pieces of at most `max_rows` rows each, in order: itself
/// when it holds no more.
pub(super) fn split_ndjson_rows(payload: Vec<u8>, max_rows: usize) -> Vec<(Vec<u8>, usize)> {
    let rows = ndjson_rows(&payload).count();
    if rows <= max_rows {
        return vec![(payload, rows)];
    }
    let mut pieces = Vec::with_capacity(rows.div_ceil(max_rows));
    let mut piece: Vec<u8> = Vec::new();
    let mut in_piece = 0usize;
    for row in ndjson_rows(&payload) {
        if in_piece == max_rows {
            pieces.push((std::mem::take(&mut piece), in_piece));
            in_piece = 0;
        }
        piece.extend_from_slice(row);
        piece.push(b'\n');
        in_piece += 1;
    }
    if in_piece > 0 {
        pieces.push((piece, in_piece));
    }
    pieces
}

/// The rows of a table that are of no more days long past than this, in a segment, are written with
/// its others: a few devices were out of reach for some weeks. Those of more days are a history.
const FEW_PAST_DAYS: usize = 30;

/// Takes the histories out of `records`, those of a segment: the rows of a table that are of many
/// days long past, whoever sent them. ClickHouse writes a part for each of their days, which takes
/// seconds. So they are written after the others, and those of a day together, in batches of at
/// most [`MERGEABLE_MAX_PARTITIONS`] days, or of fewer where `holds` says that ClickHouse did not
/// get through so many.
pub(super) fn take_histories(
    records: &mut [WalRecord],
    now: DateTime<Utc>,
    max_batch_bytes: usize,
    max_batch_rows: usize,
    holds: &HashMap<WalRows, WalTableHold>,
) -> Vec<MergedWalBatch> {
    let recent = first_recent_day(now);
    let mut histories = Vec::new();
    let tables: BTreeSet<String> = records.iter().map(|record| record.table.clone()).collect();
    for table in tables {
        let Some(column) = day_column(&table) else {
            continue;
        };
        let past_day = |row: &[u8]| {
            let time = text_of_row(row, column)?;
            let day = time.get(..recent.len())?;
            (day < recent.as_str()).then(|| day.to_string())
        };
        let of_table = |record: &WalRecord| record.table == table && !record.payload.is_empty();
        let rows = records.iter().filter(|record| of_table(record));
        let rows = rows.flat_map(|record| ndjson_rows(&record.payload));
        let days: HashSet<String> = rows.filter_map(past_day).collect();
        // What is left of a history that is on hold stays one, however few its days are.
        let hold = holds.get(&WalRows::of_a_history(&table));
        if days.len() <= hold.map_or(FEW_PAST_DAYS, |_| 0) {
            continue;
        }
        let days_at_once = hold.map_or(MERGEABLE_MAX_PARTITIONS, WalTableHold::days_at_once);

        let mut by_day: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        // A record counts with what is left of it, if anything is.
        let mut whole_records = 0;
        for record in records.iter_mut().filter(|record| of_table(record)) {
            let mut others = Vec::new();
            for row in ndjson_rows(&record.payload) {
                let rows = match past_day(row) {
                    Some(day) => by_day.entry(day).or_default(),
                    None => &mut others,
                };
                rows.extend_from_slice(row);
                rows.push(b'\n');
            }
            whole_records += usize::from(others.is_empty());
            record.payload = others;
        }

        let mut batches: Vec<MergedWalBatch> = Vec::new();
        let mut days_in_last = 0;
        for (payload, rows) in by_day
            .into_values()
            .flat_map(|of_day| split_ndjson_rows(of_day, max_batch_rows))
        {
            match batches.last_mut() {
                Some(last)
                    if days_in_last < days_at_once
                        && last.payload.len().saturating_add(payload.len()) <= max_batch_bytes
                        && last.rows.saturating_add(rows) <= max_batch_rows =>
                {
                    last.payload.extend_from_slice(&payload);
                    last.rows += rows;
                    days_in_last += 1;
                }
                _ => {
                    batches.push(MergedWalBatch {
                        table: table.clone(),
                        payload,
                        // By the day, they are no longer those of one record after the other.
                        record_ranges: Vec::new(),
                        source_records: std::mem::take(&mut whole_records),
                        rows,
                        isolated_by_partition: true,
                    });
                    days_in_last = 1;
                }
            }
        }
        histories.append(&mut batches);
    }
    histories
}

pub(super) fn coalesce_segment_records_by_table(
    records: Vec<WalRecord>,
    max_batch_bytes: usize,
    max_batch_rows: usize,
) -> Vec<(String, Vec<MergedWalBatch>)> {
    let cap = max_batch_bytes.max(1);
    let row_cap = max_batch_rows.max(1);
    let mut table_order: Vec<String> = Vec::new();
    let mut by_table: BTreeMap<String, Vec<MergedWalBatch>> = BTreeMap::new();

    for rec in records {
        if rec.payload.is_empty() {
            continue;
        }
        if !by_table.contains_key(&rec.table) {
            table_order.push(rec.table.clone());
        }
        let batches = by_table.entry(rec.table.clone()).or_default();
        // A wide-span backfill (> 100 distinct partitions) is sliced by partition key and kept
        // isolated from normal records so it never enters an async flush with today's rows.
        if let Some(partition_slices) = table_rows_partition(&rec.table).and_then(|partition| {
            slice_ndjson_by_partition(
                &rec.payload,
                partition,
                MERGEABLE_MAX_PARTITIONS,
                SLICE_MAX_PARTITIONS,
            )
        }) {
            let mut is_first = true;
            for slice in partition_slices {
                for (payload, rows) in split_ndjson_rows(slice, row_cap) {
                    let source_records = usize::from(is_first);
                    is_first = false;
                    let len = payload.len();
                    batches.push(MergedWalBatch {
                        table: rec.table.clone(),
                        payload,
                        record_ranges: std::iter::once(0..len).collect(),
                        source_records,
                        rows,
                        isolated_by_partition: true,
                    });
                }
            }
            continue;
        }
        // A record of more rows than an insert holds goes as several; the
        // record counts once, with its first piece.
        for (index, (payload, rows)) in split_ndjson_rows(rec.payload, row_cap)
            .into_iter()
            .enumerate()
        {
            let source_records = usize::from(index == 0);
            let incoming_len = payload.len();
            let can_append = batches.last().is_some_and(|last| {
                !last.isolated_by_partition
                    && last.payload.len().saturating_add(incoming_len) <= cap
                    && last.rows.saturating_add(rows) <= row_cap
            });
            if can_append {
                if let Some(last) = batches.last_mut() {
                    if !last.payload.is_empty() && !last.payload.ends_with(b"\n") {
                        last.payload.push(b'\n');
                    }
                    let start = last.payload.len();
                    last.payload.extend_from_slice(&payload);
                    let end = last.payload.len();
                    last.record_ranges.push(start..end);
                    last.source_records = last.source_records.saturating_add(source_records);
                    last.rows = last.rows.saturating_add(rows);
                }
            } else {
                let len = payload.len();
                batches.push(MergedWalBatch {
                    table: rec.table.clone(),
                    payload,
                    record_ranges: std::iter::once(0..len).collect(),
                    source_records,
                    rows,
                    isolated_by_partition: false,
                });
            }
        }
    }

    table_order
        .into_iter()
        .filter_map(|table| {
            let batches = by_table.remove(&table)?;
            Some((table, batches))
        })
        .collect()
}

/// ClickHouse error codes representing transient overload, timeouts, missing
/// tables/databases during replica or shard rollout, or ambiguous server/storage
/// state (matching Node's `RETRYABLE_CLICKHOUSE_CODES` plus codes 60 and 81, #21749).
pub(super) const RETRYABLE_CLICKHOUSE_INSERT_CODES: &[&str] = &[
    "60", "81", "159", "160", "164", "202", "209", "210", "241", "242", "252", "319", "999",
];

/// ClickHouse error codes representing permanent client, schema, or row-data errors
/// that will never succeed on verbatim retry (matching Node's `ROW_DATA_CLICKHOUSE_CODES`
/// plus missing column/syntax errors).
pub(super) const PERMANENT_CLICKHOUSE_INSERT_CODES: &[&str] = &[
    "6", "16", "25", "26", "27", "32", "33", "36", "38", "41", "47", "53", "62", "69", "70", "72",
    "117", "128", "130", "131", "190", "321", "349", "376", "407", "441", "467", "469", "563",
    "632", "675", "676", "691",
];

/// ClickHouse error codes indicating a table/schema/syntax refusal where splitting rows
/// inside the same batch cannot help.
pub(super) const TABLE_LEVEL_CLICKHOUSE_INSERT_CODES: &[&str] = &["16", "47", "62"];

/// Detects whether a ClickHouse insert error indicates a missing table or database
/// (Code 60 `UNKNOWN_TABLE`, Code 81 `UNKNOWN_DATABASE`, or HTTP 404). These are
/// retried on a fresh connection rather than dead-lettered (#21749) so a newly joined
/// shard or restored host does not cause permanent telemetry loss.
pub fn is_missing_table_or_database_error(err: &ClickHouseError) -> bool {
    let ClickHouseError::Http(msg) = err else {
        return false;
    };
    if clickhouse_error_code_and_type(msg).is_some_and(|(code, _)| matches!(code, "60" | "81")) {
        return true;
    }
    if extract_http_status_code(msg) == Some(404) {
        return true;
    }
    let upper = msg.to_ascii_uppercase();
    upper.contains("UNKNOWN_TABLE") || upper.contains("UNKNOWN_DATABASE")
}

/// ClickHouse error codes caused by malformed or out-of-range row data supplied by a sender
/// (matching Node's `ROW_DATA_CLICKHOUSE_CODES`, excluding table/schema errors).
pub(super) const ROW_DATA_CLICKHOUSE_INSERT_CODES: &[&str] = &[
    "6", "25", "26", "27", "32", "33", "36", "38", "41", "53", "69", "70", "72", "117", "128",
    "130", "131", "190", "321", "349", "376", "407", "441", "467", "469", "563", "632", "675",
    "676", "691",
];

/// Returns `true` when `err` is a row-data refusal (an unreadable, unparseable, or out-of-range
/// value inside the submitted rows) rather than a storage, partition, or schema failure of
/// ClickHouse itself. Row-data refusals belong to the sending project and must not mark the whole
/// installation as not receiving telemetry.
pub fn is_row_data_clickhouse_error(err: &ClickHouseError) -> bool {
    if unreadable_value(err).is_some() {
        return true;
    }
    if is_table_level_clickhouse_error(err) || is_too_many_partitions_error(err) {
        return false;
    }
    let ClickHouseError::Http(msg) = err else {
        return false;
    };
    if let Some((code, _)) = clickhouse_error_code_and_type(msg) {
        return ROW_DATA_CLICKHOUSE_INSERT_CODES.contains(&code);
    }
    if let Some(body) = msg.strip_prefix("telemetry writer HTTP 400: ") {
        if serde_json::from_str::<serde_json::Value>(body)
            .is_ok_and(|val| val.get(ROWS_REFUSED) == Some(&serde_json::Value::Bool(true)))
        {
            return true;
        }
    }
    let upper = msg.to_ascii_uppercase();
    [
        "CANNOT_PARSE",
        "TYPE_MISMATCH",
        "INCORRECT_DATA",
        "VALUE_IS_OUT_OF_RANGE",
        "CANNOT_INSERT_NULL_IN_ORDINARY_COLUMN",
        "DECIMAL_OVERFLOW",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
}

/// Detects whether a ClickHouse insert error is a `TOO_MANY_PARTITIONS` block refusal
/// (Code 252 `Too many partitions for single insert block` or `TOO_MANY_PARTITIONS_PER_INSERT_BLOCK`).
pub fn is_too_many_partitions_error(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::Http(msg) => {
            let lower = msg.to_ascii_lowercase();
            lower.contains("too many partitions for single insert block")
                || lower.contains("too_many_partitions_per_insert_block")
        }
        _ => false,
    }
}

pub(super) fn extract_http_status_code(msg: &str) -> Option<u16> {
    let (_, after) = msg.split_once("HTTP ")?;
    let digits: String = after
        .bytes()
        .take(3)
        .take_while(u8::is_ascii_digit)
        .map(char::from)
        .collect();
    if digits.len() == 3 {
        digits.parse::<u16>().ok()
    } else {
        None
    }
}

/// Returns `true` when `err` represents a permanent ClickHouse client, schema, or
/// row-data error (4xx except 401/403/408/429, or permanent ClickHouse exception codes)
/// that must be dead-lettered/skipped rather than blocking the WAL forever.
///
/// Transient errors (5xx server overload, 408 timeout, 429 rate-limit, network errors,
/// and 401/403 auth/permission outages) return `false` so the WAL stops and retries
/// without discarding data.
pub fn is_permanent_clickhouse_insert_error(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::BadQuery(_)
        | ClickHouseError::Protocol(_)
        | ClickHouseError::TooLarge { .. } => true,
        ClickHouseError::Timeout(_)
        | ClickHouseError::Backpressure { .. }
        | ClickHouseError::Away(_)
        | ClickHouseError::Io(_)
        | ClickHouseError::Schema(_) => false,
        ClickHouseError::Http(msg) => {
            if is_too_many_partitions_error(err) {
                return true;
            }
            if is_missing_table_or_database_error(err) {
                return false;
            }
            if let Some((code, _)) = clickhouse_error_code_and_type(msg) {
                if RETRYABLE_CLICKHOUSE_INSERT_CODES.contains(&code) {
                    return false;
                }
                if PERMANENT_CLICKHOUSE_INSERT_CODES.contains(&code) {
                    return true;
                }
            }
            if let Some(status) = extract_http_status_code(msg) {
                if matches!(status, 401 | 403 | 404 | 408 | 429) {
                    return false;
                }
                if (400..500).contains(&status) {
                    return true;
                }
            }
            let upper = msg.to_ascii_uppercase();
            let permanent_needles = [
                "CANNOT_PARSE",
                "NO_SUCH_COLUMN",
                "TYPE_MISMATCH",
                "INCORRECT_DATA",
                "SYNTAX_ERROR",
                "VALUE_IS_OUT_OF_RANGE",
                "CANNOT_INSERT_NULL_IN_ORDINARY_COLUMN",
            ];
            permanent_needles
                .iter()
                .any(|needle| upper.contains(needle))
        }
    }
}

pub(super) fn is_table_level_clickhouse_error(err: &ClickHouseError) -> bool {
    let ClickHouseError::Http(msg) = err else {
        return false;
    };
    if clickhouse_error_code_and_type(msg)
        .is_some_and(|(code, _)| TABLE_LEVEL_CLICKHOUSE_INSERT_CODES.contains(&code))
    {
        return true;
    }
    let upper = msg.to_ascii_uppercase();
    ["NO_SUCH_COLUMN", "SYNTAX_ERROR"]
        .iter()
        .any(|needle| upper.contains(needle))
}

/// `payload` in two halves of its rows, or `None` when it holds no more than one.
pub(crate) fn split_ndjson_bytes(payload: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let lines: Vec<&[u8]> = ndjson_rows(payload).collect();
    if lines.len() <= 1 {
        return None;
    }
    let mid = lines.len() / 2;
    let join_lines = |slice: &[&[u8]]| -> Vec<u8> {
        let cap: usize = slice.iter().map(|l| l.len() + 1).sum();
        let mut out = Vec::with_capacity(cap);
        for line in slice {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
        out
    };
    Some((join_lines(&lines[..mid]), join_lines(&lines[mid..])))
}

/// Groups NDJSON rows by their `"projectId"` field while preserving first-seen project order.
/// Returns `Some(groups)` only when at least two distinct project groups exist in `payload`, so a
/// single bad project's rows inside one WAL record cannot consume another project's split budget.
fn split_ndjson_by_project(payload: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut order: Vec<Option<String>> = Vec::new();
    let mut groups: HashMap<Option<String>, Vec<u8>> = HashMap::new();
    for line in ndjson_rows(payload) {
        let project_id = serde_json::from_slice::<serde_json::Value>(line)
            .ok()
            .and_then(|val| {
                val.get("projectId")
                    .and_then(serde_json::Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
            });
        if !groups.contains_key(&project_id) {
            order.push(project_id.clone());
        }
        if let Some(buf) = groups.get_mut(&project_id) {
            buf.extend_from_slice(line);
            buf.push(b'\n');
        } else {
            let mut buf = Vec::with_capacity(line.len() + 1);
            buf.extend_from_slice(line);
            buf.push(b'\n');
            groups.insert(project_id, buf);
        }
    }
    if order.len() <= 1 {
        return None;
    }
    Some(
        order
            .into_iter()
            .filter_map(|key| groups.remove(&key))
            .collect(),
    )
}

/// The parts ClickHouse took of a payload, and those it refused for good.
#[derive(Debug, Default)]
pub(super) struct InsertedParts {
    pub(super) flushed: usize,
    pub(super) storage_refused: usize,
    pub(super) row_data_rejected: usize,
}

impl InsertedParts {
    fn record_refused(&mut self, err: &ClickHouseError) {
        if is_row_data_clickhouse_error(err) {
            self.row_data_rejected = self.row_data_rejected.saturating_add(1);
        } else {
            self.storage_refused = self.storage_refused.saturating_add(1);
        }
    }

    fn total_refused(&self) -> usize {
        self.storage_refused.saturating_add(self.row_data_rejected)
    }

    fn merge(&mut self, other: Self) {
        self.flushed = self.flushed.saturating_add(other.flushed);
        self.storage_refused = self.storage_refused.saturating_add(other.storage_refused);
        self.row_data_rejected = self
            .row_data_rejected
            .saturating_add(other.row_data_rejected);
    }
}

pub(super) enum RecordDelivery {
    Flushed,
    DeadLettered {
        flushed_chunks: usize,
        flushed_source_records: usize,
        storage_refused: usize,
        row_data_rejected: usize,
    },
}

/// The rows of a table that are written, and held back, by themselves: those of a history
/// (`take_histories`), which are much work for ClickHouse, or the others.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WalRows {
    table: String,
    are_of_a_history: bool,
}

impl WalRows {
    /// The rows of `table` that are of no history.
    pub fn of_now(table: &str) -> Self {
        Self {
            table: table.to_string(),
            are_of_a_history: false,
        }
    }

    pub(super) fn of_a_history(table: &str) -> Self {
        Self {
            table: table.to_string(),
            are_of_a_history: true,
        }
    }

    /// Whether these rows wait while `holds` says that of rows: a history waits for the others of
    /// its table too, as ClickHouse would not take it then. They do not wait for it.
    fn wait_for(&self, holds: impl Fn(&Self) -> bool) -> bool {
        holds(self) || (self.are_of_a_history && holds(&Self::of_now(&self.table)))
    }
}

impl fmt::Display for WalRows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let of = if self.are_of_a_history {
            " (history)"
        } else {
            ""
        };
        write!(f, "{}{of}", self.table)
    }
}

/// Backoff state of a table's rows tracked across WAL drains so a table ClickHouse
/// transiently refuses does not hold up inserts into healthy tables (#21747).
#[derive(Debug, Clone)]
pub struct WalTableHold {
    pub consecutive_failures: u32,
    pub retry_after: Instant,
    pub last_error: String,
    /// How many of the failures were of inserts that ClickHouse had begun.
    begun: u32,
}

impl WalTableHold {
    /// How many days of a history go into one insert. After two that ClickHouse did not get
    /// through, half as many: the second is the same as the first, as ClickHouse knows an insert
    /// again that it has stored although no answer came, but not a part of one.
    fn days_at_once(&self) -> usize {
        let days = MERGEABLE_MAX_PARTITIONS.checked_shr(self.begun / 2);
        days.unwrap_or_default().max(1)
    }
}

/// Whether ClickHouse had begun the insert that failed with `err`, rather than that it could not
/// be reached: one of fewer rows may get through.
fn had_begun(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::Timeout(_) => true,
        ClickHouseError::Http(said) => clickhouse_error_code_and_type(said).is_some(),
        _ => false,
    }
}

/// Outcome of a WAL flush pass that continues draining healthy tables in later
/// segments even when one table is transiently held (#21747).
#[derive(Debug)]
pub struct WalFlushOutcome {
    pub report: WalFlushReport,
    pub held_tables: Vec<String>,
    pub first_held_error: Option<ClickHouseError>,
}

fn table_hold_backoff(base: Duration, max: Duration, failures: u32) -> Duration {
    if base.is_zero() || max.is_zero() {
        return Duration::ZERO;
    }
    let shift = failures.saturating_sub(1).min(16);
    let factor = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(max)
}

impl ClickHouseClient {
    pub(super) async fn insert_wal_chunk(
        &self,
        table: &str,
        chunk: &[u8],
        isolated_by_partition: bool,
    ) -> Result<(), ClickHouseError> {
        if let Some(writer) = &self.writer {
            let slice = || {
                let partition = table_rows_partition(table).filter(|_| !isolated_by_partition)?;
                slice_ndjson_by_partition(
                    chunk,
                    partition,
                    MERGEABLE_MAX_PARTITIONS,
                    SLICE_MAX_PARTITIONS,
                )
            };
            let Some(slices) = out_of_the_way(chunk.len(), slice).await else {
                return self
                    .insert_through(writer, table, chunk, isolated_by_partition)
                    .await;
            };
            for slice in slices {
                self.insert_through(writer, table, &slice, true).await?;
            }
            return Ok(());
        }
        if isolated_by_partition {
            let sync_settings = self.isolated_sync_insert_settings();
            return self
                .insert_json_each_row_bytes_with_settings(table, chunk, &sync_settings)
                .await;
        }
        self.insert_ndjson_partition_aware(table, chunk).await
    }

    async fn insert_through(
        &self,
        writer: &TelemetryWriterClient,
        table: &str,
        rows: &[u8],
        are_of_a_history: bool,
    ) -> Result<(), ClickHouseError> {
        writer.insert(table, rows, are_of_a_history).await?;
        let tell = || self.notify_insert_accepted(table, rows);
        out_of_the_way(rows.len(), tell).await;
        Ok(())
    }

    /// Inserts `payload`, rows of `table`, telling `on_flushed` of each part ClickHouse takes.
    /// Rows it refuses for good are looked for by halves, so that the others are not lost with
    /// them, and told to `on_refused`. The error comes with the rows that are left when
    /// ClickHouse does not take them for now.
    pub(super) async fn insert_in_parts(
        &self,
        table: &str,
        payload: Bytes,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
        on_refused: &(dyn Fn(Vec<u8>, &ClickHouseError) + Send + Sync),
    ) -> Result<InsertedParts, (Bytes, ClickHouseError)> {
        self.insert_in_parts_isolated(table, payload, false, on_flushed, on_refused)
            .await
    }

    pub(super) async fn insert_in_parts_isolated(
        &self,
        table: &str,
        payload: Bytes,
        isolated_by_partition: bool,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
        on_refused: &(dyn Fn(Vec<u8>, &ClickHouseError) + Send + Sync),
    ) -> Result<InsertedParts, (Bytes, ClickHouseError)> {
        self.insert_in_parts_inner(
            table,
            payload,
            isolated_by_partition,
            true,
            on_flushed,
            on_refused,
        )
        .await
    }

    async fn insert_in_parts_inner(
        &self,
        table: &str,
        payload: Bytes,
        isolated_by_partition: bool,
        allow_project_isolation: bool,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
        on_refused: &(dyn Fn(Vec<u8>, &ClickHouseError) + Send + Sync),
    ) -> Result<InsertedParts, (Bytes, ClickHouseError)> {
        const MAX_SPLITS_PER_RECORD: usize = 64;

        let mut pending_chunks = VecDeque::from([payload]);
        let mut parts = InsertedParts::default();
        let mut splits_performed = 0usize;

        while let Some(chunk) = pending_chunks.pop_front() {
            match of_kept_rows(self.insert_wal_chunk(table, &chunk, isolated_by_partition)).await {
                Ok(()) => {
                    out_of_the_way(chunk.len(), || on_flushed(table, &chunk)).await;
                    parts.flushed += 1;
                }
                Err(err) if is_permanent_clickhouse_insert_error(&err) => {
                    // If one WAL chunk mixes multiple projects and fails with a row-data error,
                    // isolate each project with its own independent split budget so one project's
                    // malformed rows never drop another project's good rows.
                    if allow_project_isolation
                        && splits_performed == 0
                        && is_row_data_clickhouse_error(&err)
                    {
                        let split = || split_ndjson_by_project(&chunk);
                        if let Some(project_groups) = out_of_the_way(chunk.len(), split).await {
                            let mut group_iter = project_groups.into_iter();
                            for group in group_iter.by_ref() {
                                match Box::pin(self.insert_in_parts_inner(
                                    table,
                                    group.into(),
                                    isolated_by_partition,
                                    false,
                                    on_flushed,
                                    on_refused,
                                ))
                                .await
                                {
                                    Ok(sub_parts) => parts.merge(sub_parts),
                                    Err((unsent_group, transient_err)) => {
                                        let mut unsent_payload = Vec::from(unsent_group);
                                        for rem_group in group_iter {
                                            unsent_payload.extend_from_slice(&rem_group);
                                        }
                                        while let Some(rest) = pending_chunks.pop_front() {
                                            unsent_payload.extend_from_slice(&rest);
                                        }
                                        return Err((unsent_payload.into(), transient_err));
                                    }
                                }
                            }
                            continue;
                        }
                    }
                    let can_split = !is_table_level_clickhouse_error(&err)
                        && splits_performed < MAX_SPLITS_PER_RECORD;
                    let split = || {
                        if !can_split {
                            return None;
                        }
                        table_rows_partition(table)
                            .filter(|_| is_too_many_partitions_error(&err))
                            .and_then(|partition| {
                                split_ndjson_by_partition_halves(&chunk, partition)
                            })
                            .or_else(|| split_ndjson_bytes(&chunk))
                    };
                    if let Some((left, right)) = out_of_the_way(chunk.len(), split).await {
                        splits_performed += 1;
                        pending_chunks.push_front(right.into());
                        pending_chunks.push_front(left.into());
                        continue;
                    }
                    on_refused(chunk.into(), &err);
                    parts.record_refused(&err);
                }
                Err(err) => {
                    let mut unsent_payload = Vec::from(chunk);
                    while let Some(rest) = pending_chunks.pop_front() {
                        unsent_payload.extend_from_slice(&rest);
                    }
                    return Err((unsent_payload.into(), err));
                }
            }
        }
        Ok(parts)
    }

    async fn write_dead_letters(wal: &LocalDiskWal, table: &str, refused: Vec<(Vec<u8>, String)>) {
        for (payload, reason) in refused {
            let payload_bytes = payload.len();
            let poison = WalRecord {
                table: table.to_string(),
                payload,
            };
            match wal.dead_letter(poison, reason.clone()).await {
                Ok(()) => {
                    tracing::error!(
                        table,
                        payload_bytes,
                        dead_letter_path = %wal.dead_letter_path().display(),
                        error = %reason,
                        "ClickHouse permanently rejected telemetry WAL record; moved to dead-letter log and continuing WAL drain"
                    );
                }
                Err(dlq_err) => {
                    tracing::error!(
                        table,
                        payload_bytes,
                        error = %reason,
                        dead_letter_error = %dlq_err,
                        "ClickHouse permanently rejected telemetry WAL record and dead-letter write failed; skipping poison record"
                    );
                }
            }
        }
    }

    pub(super) async fn deliver_merged_batch(
        &self,
        wal: &LocalDiskWal,
        batch: MergedWalBatch,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
    ) -> Result<RecordDelivery, (Vec<WalRecord>, ClickHouseError)> {
        let MergedWalBatch {
            table,
            payload,
            record_ranges,
            source_records,
            isolated_by_partition,
            ..
        } = batch;
        let refused = Mutex::new(Vec::new());
        let on_received = |table: &str, rows: &[u8]| {
            self.note_received_telemetry(table, rows);
            on_flushed(table, rows);
        };
        let collect_refused = |chunk: Vec<u8>, reason: &ClickHouseError| {
            refused.lock().push((chunk, reason.to_string()));
        };

        if record_ranges.len() <= 1 {
            let delivered = self
                .insert_in_parts_isolated(
                    &table,
                    payload.into(),
                    isolated_by_partition,
                    &on_received,
                    &collect_refused,
                )
                .await;
            Self::write_dead_letters(wal, &table, refused.into_inner()).await;
            return match delivered {
                Ok(parts) if parts.total_refused() == 0 => Ok(RecordDelivery::Flushed),
                Ok(parts) => Ok(RecordDelivery::DeadLettered {
                    flushed_chunks: parts.flushed,
                    flushed_source_records: if parts.flushed > 0 { source_records } else { 0 },
                    storage_refused: parts.storage_refused,
                    row_data_rejected: parts.row_data_rejected,
                }),
                Err((left, err)) => Err((
                    vec![WalRecord {
                        table,
                        payload: left.into(),
                    }],
                    err,
                )),
            };
        }

        // Fast path: submit the coalesced batch as a single ClickHouse INSERT.
        match of_kept_rows(self.insert_wal_chunk(&table, &payload, isolated_by_partition)).await {
            Ok(()) => {
                out_of_the_way(payload.len(), || on_received(&table, &payload)).await;
                return Ok(RecordDelivery::Flushed);
            }
            Err(err) if !is_permanent_clickhouse_insert_error(&err) => {
                let unsent = record_ranges
                    .into_iter()
                    .filter_map(|range| payload.get(range).map(|s| s.to_vec()))
                    .filter(|s| !s.is_empty())
                    .map(|slice| WalRecord {
                        table: table.clone(),
                        payload: slice,
                    })
                    .collect();
                return Err((unsent, err));
            }
            Err(err) if is_table_level_clickhouse_error(&err) => {
                let mut parts = InsertedParts::default();
                collect_refused(payload, &err);
                parts.record_refused(&err);
                Self::write_dead_letters(wal, &table, refused.into_inner()).await;
                return Ok(RecordDelivery::DeadLettered {
                    flushed_chunks: 0,
                    flushed_source_records: 0,
                    storage_refused: parts.storage_refused,
                    row_data_rejected: parts.row_data_rejected,
                });
            }
            Err(_) => {
                // Coalesced batch hit a permanent row-data or partition refusal: replay each
                // original WAL record on its own with its own split budget so one sender's bad
                // record can never exhaust splits for another project's records.
            }
        }

        let mut total_parts = InsertedParts::default();
        let mut flushed_source_records = 0usize;
        let mut ranges_iter = record_ranges.into_iter();
        for range in ranges_iter.by_ref() {
            let Some(slice) = payload.get(range) else {
                continue;
            };
            if slice.is_empty() {
                continue;
            }
            match self
                .insert_in_parts_isolated(
                    &table,
                    slice.to_vec().into(),
                    isolated_by_partition,
                    &on_received,
                    &collect_refused,
                )
                .await
            {
                Ok(parts) => {
                    if parts.flushed > 0 {
                        flushed_source_records = flushed_source_records.saturating_add(1);
                    }
                    total_parts.merge(parts);
                }
                Err((left, err)) => {
                    Self::write_dead_letters(wal, &table, refused.into_inner()).await;
                    let mut unsent = vec![WalRecord {
                        table: table.clone(),
                        payload: left.into(),
                    }];
                    for rem_range in ranges_iter {
                        if let Some(rem_slice) = payload.get(rem_range) {
                            if !rem_slice.is_empty() {
                                unsent.push(WalRecord {
                                    table: table.clone(),
                                    payload: rem_slice.to_vec(),
                                });
                            }
                        }
                    }
                    return Err((unsent, err));
                }
            }
        }

        Self::write_dead_letters(wal, &table, refused.into_inner()).await;
        if total_parts.total_refused() == 0 {
            Ok(RecordDelivery::Flushed)
        } else {
            Ok(RecordDelivery::DeadLettered {
                flushed_chunks: total_parts.flushed,
                flushed_source_records: flushed_source_records.min(source_records),
                storage_refused: total_parts.storage_refused,
                row_data_rejected: total_parts.row_data_rejected,
            })
        }
    }

    /// Flushes all sealed WAL segments to ClickHouse safely, coalescing small
    /// per-table records up to `insert_settings.max_merged_batch_bytes` and
    /// executing up to `insert_settings.max_concurrent_inserts` distinct table
    /// inserts in parallel. Compacts each segment as soon as it finishes and
    /// dead-letters permanent 4xx poison records without blocking subsequent
    /// segments.
    ///
    /// Rotates any non-empty active segment under the WAL lock before releasing the
    /// lock for network I/O, so records concurrently appended while a flush is in
    /// flight land in a newer segment and are never deleted.
    pub async fn flush_wal_detailed(
        &self,
        wal: &LocalDiskWal,
    ) -> Result<WalFlushReport, ClickHouseError> {
        self.flush_wal_with_observer(wal, &|_, _| {}).await
    }

    /// Like [`Self::flush_wal_detailed`], invoking `on_flushed(table, ndjson_chunk)` right
    /// after each NDJSON chunk is accepted by ClickHouse (never for dead-lettered or failed
    /// chunks). Continues draining healthy tables in later segments when another table hits a
    /// transient ClickHouse refusal, returning the first transient error after the pass.
    pub async fn flush_wal_with_observer(
        &self,
        wal: &LocalDiskWal,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
    ) -> Result<WalFlushReport, ClickHouseError> {
        let mut no_holds = HashMap::new();
        let outcome = self
            .flush_wal_with_holds(
                wal,
                &mut no_holds,
                Duration::ZERO,
                Duration::ZERO,
                on_flushed,
            )
            .await?;
        if let Some(err) = outcome.first_held_error {
            return Err(err);
        }
        Ok(outcome.report)
    }

    /// Flushes all sealed WAL segments while isolating per-table transient failures.
    /// Tables present in `holds` whose `retry_after` has not yet elapsed, or tables
    /// that fail transiently in an earlier segment of this pass, keep their records
    /// in place while healthy tables across all remaining segments drain and compact.
    /// A history is held by itself: the other rows of its table are written all the same.
    pub async fn flush_wal_with_holds(
        &self,
        wal: &LocalDiskWal,
        holds: &mut HashMap<WalRows, WalTableHold>,
        base_backoff: Duration,
        max_backoff: Duration,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
    ) -> Result<WalFlushOutcome, ClickHouseError> {
        let _flush_guard = wal.lock_flush().await;
        let segments = wal.sealed_segments().await?;
        if segments.is_empty() {
            return Ok(WalFlushOutcome {
                report: WalFlushReport::default(),
                held_tables: Vec::new(),
                first_held_error: None,
            });
        }

        let max_concurrent = self.config.insert_settings.max_concurrent_inserts.max(1);
        let max_batch_bytes = self.config.insert_settings.max_merged_batch_bytes.max(1);
        let max_batch_rows = self.config.insert_settings.max_merged_batch_rows.max(1);
        let semaphore = Arc::new(Semaphore::new(max_concurrent));

        let mut report = WalFlushReport::default();
        let mut held_in_pass: HashSet<WalRows> = HashSet::new();
        let mut skipped_by_backoff: HashSet<WalRows> = HashSet::new();
        let mut written: HashSet<WalRows> = HashSet::new();
        // The first error of each, and whether ClickHouse had begun one of its inserts.
        let mut failed: HashMap<WalRows, (String, bool)> = HashMap::new();
        let mut first_held_error: Option<ClickHouseError> = None;

        for seg_id in segments {
            let mut records = wal.read_sealed_segment(seg_id).await?;
            if records.is_empty() {
                if wal.compact_sealed_segment(seg_id).await? {
                    report.compacted_segments += 1;
                }
                continue;
            }

            let bytes = records.iter().map(|record| record.payload.len()).sum();
            let coalesce = || {
                let now = Utc::now();
                let mut histories =
                    take_histories(&mut records, now, max_batch_bytes, max_batch_rows, holds);
                let mut to_write = Vec::new();
                let per_table =
                    coalesce_segment_records_by_table(records, max_batch_bytes, max_batch_rows);
                for (table, batches) in per_table {
                    let (wide, others): (Vec<_>, Vec<_>) = batches
                        .into_iter()
                        .partition(|batch| batch.isolated_by_partition);
                    histories.extend(wide);
                    if !others.is_empty() {
                        to_write.push((WalRows::of_now(&table), others));
                    }
                }
                let histories = histories.into_iter();
                to_write.extend(
                    histories.map(|batch| (WalRows::of_a_history(&batch.table), vec![batch])),
                );
                to_write
            };
            let to_write = out_of_the_way(bytes, coalesce).await;
            if to_write.is_empty() {
                if wal.compact_sealed_segment(seg_id).await? {
                    report.compacted_segments += 1;
                }
                continue;
            }
            let held: usize = to_write
                .iter()
                .flat_map(|(_, batches)| batches)
                .map(|batch| batch.payload.len())
                .sum();

            type TableFlushResult = (
                WalRows,
                usize,
                usize,
                usize,
                usize,
                Vec<WalRecord>,
                Option<ClickHouseError>,
            );
            type TableFlushFuture<'a> = Pin<Box<dyn Future<Output = TableFlushResult> + Send + 'a>>;

            let now = Instant::now();
            let mut remaining = Vec::new();
            // The rows that were not taken: no more of them are tried in this segment.
            let refusing: Mutex<HashSet<WalRows>> = Mutex::default();
            let mut futures: Vec<TableFlushFuture<'_>> = Vec::with_capacity(to_write.len());
            let mut of_histories: Vec<TableFlushFuture<'_>> = Vec::new();

            for (rows, batches) in to_write {
                let is_backed_off =
                    |rows: &WalRows| holds.get(rows).is_some_and(|hold| now < hold.retry_after);
                let backed_off = rows.wait_for(is_backed_off);
                if rows.wait_for(|rows| held_in_pass.contains(rows)) || backed_off {
                    if backed_off {
                        skipped_by_backoff.insert(rows);
                    }
                    remaining.extend(batches.into_iter().map(MergedWalBatch::into_record));
                    continue;
                }
                let sem = Arc::clone(&semaphore);
                let refusing = &refusing;
                let round = if rows.are_of_a_history {
                    &mut of_histories
                } else {
                    &mut futures
                };
                round.push(Box::pin(async move {
                    let mut flushed_recs = 0usize;
                    let mut inserts_done = 0usize;
                    let mut storage_refused_recs = 0usize;
                    let mut row_data_rejected_recs = 0usize;
                    let mut unsent = Vec::new();
                    let mut first_err: Option<ClickHouseError> = None;

                    let mut iter = batches.into_iter();
                    for batch in iter.by_ref() {
                        let Ok(_permit) = sem.acquire().await else {
                            unsent.push(batch.into_record());
                            first_err = Some(ClickHouseError::Protocol(
                                "WAL flush semaphore closed".to_string(),
                            ));
                            break;
                        };
                        if rows.wait_for(|rows| refusing.lock().contains(rows)) {
                            unsent.push(batch.into_record());
                            break;
                        }
                        let source_records = batch.source_records;
                        let flushing =
                            FlushedBatch::start(&batch.table, batch.rows, batch.payload.len());
                        let delivered = self.deliver_merged_batch(wal, batch, on_flushed).await;
                        flushing.finish(&delivered);
                        match delivered {
                            Ok(RecordDelivery::Flushed) => {
                                flushed_recs = flushed_recs.saturating_add(source_records);
                                inserts_done = inserts_done.saturating_add(1);
                            }
                            Ok(RecordDelivery::DeadLettered {
                                flushed_chunks,
                                flushed_source_records,
                                storage_refused,
                                row_data_rejected,
                            }) => {
                                if flushed_chunks > 0 {
                                    flushed_recs =
                                        flushed_recs.saturating_add(flushed_source_records);
                                    inserts_done = inserts_done.saturating_add(flushed_chunks);
                                }
                                storage_refused_recs =
                                    storage_refused_recs.saturating_add(storage_refused);
                                row_data_rejected_recs =
                                    row_data_rejected_recs.saturating_add(row_data_rejected);
                            }
                            Err((unsent_recs, err)) => {
                                refusing.lock().insert(rows.clone());
                                unsent.extend(unsent_recs);
                                first_err = Some(err);
                                break;
                            }
                        }
                    }

                    unsent.extend(iter.map(MergedWalBatch::into_record));

                    (
                        rows,
                        flushed_recs,
                        inserts_done,
                        storage_refused_recs,
                        row_data_rejected_recs,
                        unsent,
                        first_err,
                    )
                }));
            }

            let mut outcomes = join_all_futures(futures).await;
            outcomes.extend(join_all_futures(of_histories).await);
            let mut segment_dead_lettered = 0usize;
            let mut segment_storage_refused = 0usize;
            for (
                rows,
                flushed_recs,
                inserts_done,
                storage_refused_recs,
                row_data_rejected_recs,
                unsent,
                err,
            ) in outcomes
            {
                let dlq_recs = storage_refused_recs.saturating_add(row_data_rejected_recs);
                report.flushed_records = report.flushed_records.saturating_add(flushed_recs);
                report.merged_inserts = report.merged_inserts.saturating_add(inserts_done);
                report.storage_refused_records = report
                    .storage_refused_records
                    .saturating_add(storage_refused_recs);
                report.row_data_rejected_records = report
                    .row_data_rejected_records
                    .saturating_add(row_data_rejected_recs);
                report.dead_lettered_records =
                    report.dead_lettered_records.saturating_add(dlq_recs);
                segment_dead_lettered = segment_dead_lettered.saturating_add(dlq_recs);
                segment_storage_refused =
                    segment_storage_refused.saturating_add(storage_refused_recs);
                if let Some(err) = err {
                    held_in_pass.insert(rows.clone());
                    let (_, begun) = failed
                        .entry(rows)
                        .or_insert_with(|| (err.to_string(), false));
                    *begun |= had_begun(&err);
                    if first_held_error.is_none() {
                        first_held_error = Some(err);
                    }
                } else if unsent.is_empty() {
                    written.insert(rows);
                }
                remaining.extend(unsent);
            }
            // What was dead-lettered of the segment was received from about when it was begun.
            if segment_dead_lettered > 0 {
                let begun = wal
                    .segment_begun_at(seg_id)
                    .await
                    .unwrap_or_else(SystemTime::now);
                report.dead_lettered_since = Some(
                    report
                        .dead_lettered_since
                        .map_or(begun, |since| since.min(begun)),
                );
                if segment_storage_refused > 0 {
                    report.storage_refused_since = Some(
                        report
                            .storage_refused_since
                            .map_or(begun, |since| since.min(begun)),
                    );
                }
            }

            if remaining.is_empty() {
                if wal.compact_sealed_segment(seg_id).await? {
                    report.compacted_segments += 1;
                }
            } else {
                // Keep only unsent/held records in this sealed segment so already-delivered
                // tables/records are never re-sent on the next retry. While every table in the
                // segment is held, skip rewriting so no redundant fsync occurs (#18363).
                let left: usize = remaining.iter().map(|record| record.payload.len()).sum();
                if left < held {
                    wal.rewrite_sealed_segment(seg_id, remaining).await?;
                }
            }
        }

        holds.retain(|rows, _| failed.contains_key(rows) || !written.contains(rows));
        let now = Instant::now();
        for (rows, (last_error, begun)) in failed {
            let entry = holds.entry(rows).or_insert(WalTableHold {
                consecutive_failures: 0,
                retry_after: now,
                last_error: String::new(),
                begun: 0,
            });
            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
            entry.begun = entry.begun.saturating_add(u32::from(begun));
            let delay = table_hold_backoff(base_backoff, max_backoff, entry.consecutive_failures);
            entry.retry_after = now + delay;
            entry.last_error = last_error;
        }

        let held = held_in_pass.union(&skipped_by_backoff);
        let mut held_tables: Vec<String> = held.map(WalRows::to_string).collect();
        held_tables.sort();

        Ok(WalFlushOutcome {
            report,
            held_tables,
            first_held_error,
        })
    }

    /// Flushes all pending WAL segments to ClickHouse and compacts acknowledged segments.
    #[cfg(any(test, feature = "testing"))]
    pub async fn flush_wal(&self, wal: &LocalDiskWal) -> Result<usize, ClickHouseError> {
        Ok(self.flush_wal_detailed(wal).await?.flushed_records)
    }
}

/// A table as the metrics name it (`db.collection.name`): without its database.
pub fn collection_name(table: &str) -> &str {
    table.rsplit('.').next().unwrap_or(table)
}

/// The write-ahead log's batches this process is writing to ClickHouse now.
pub(super) static ACTIVE_WAL_INSERTS: AtomicUsize = AtomicUsize::new(0);

/// The write-ahead log's batches this process is writing to ClickHouse now, as Node's fan-in
/// writer counted its inserts in flight (`oneuptime.telemetry.fanin.active_inserts`).
pub fn active_wal_inserts() -> usize {
    ACTIVE_WAL_INSERTS.load(Ordering::Relaxed)
}

/// One batch the write-ahead log hands on, to ClickHouse or to the telemetry writer, counted
/// as Node's fan-in writer counted each flush (`dispatchInsert`): its rows and bytes, and by its
/// outcome how many and how long. One that failed for a while is written again later: a retry.
/// It is in flight ([`active_wal_inserts`]) until it is finished, or dropped unfinished.
pub(super) struct FlushedBatch {
    pub(super) table: String,
    pub(super) started: Instant,
}

impl FlushedBatch {
    pub(super) fn start(table: &str, rows: usize, bytes: usize) -> Self {
        let collection = [("db.collection.name", collection_name(table))];
        telemetry_ingest::FANIN_BATCH_ROWS.record(rows as f64, &collection);
        if bytes > 0 {
            telemetry_ingest::FANIN_BATCH_BYTES.record(bytes as f64, &collection);
        }
        ACTIVE_WAL_INSERTS.fetch_add(1, Ordering::Relaxed);
        Self {
            table: table.to_string(),
            started: Instant::now(),
        }
    }

    pub(super) fn finish(
        self,
        delivered: &Result<RecordDelivery, (Vec<WalRecord>, ClickHouseError)>,
    ) {
        let collection = collection_name(&self.table);
        let outcome = match delivered {
            Ok(RecordDelivery::Flushed) => "success",
            _ => "failure",
        };
        let attributes = [("db.collection.name", collection), ("outcome", outcome)];
        telemetry_ingest::FANIN_FLUSH_COUNT.add(1.0, &attributes);
        telemetry_ingest::FANIN_FLUSH_DURATION
            .record(self.started.elapsed().as_secs_f64() * 1000.0, &attributes);
        if delivered.is_err() {
            telemetry_ingest::FANIN_RETRY_COUNT.add(1.0, &[("db.collection.name", collection)]);
        }
    }
}

impl Drop for FlushedBatch {
    fn drop(&mut self) {
        ACTIVE_WAL_INSERTS.fetch_sub(1, Ordering::Relaxed);
    }
}
