//! Local WAL coalescing, error classification, flush delivery, and schema migrations.

use super::deserializer::*;
use super::*;
use crate::insert_partitions::{
    slice_ndjson_by_partition, split_ndjson_by_partition_halves, table_rows_partition,
    MERGEABLE_MAX_PARTITIONS, SLICE_MAX_PARTITIONS,
};
use crate::insert_refusals::of_kept_rows;
use crate::wal::{LocalDiskWal, WalRecord};
use bytes::Bytes;
use ou_runtime::app_metrics::telemetry_ingest;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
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
    pub(super) source_records: usize,
    pub(super) rows: usize,
    /// True when this batch came from a wide-span backfill (> `MERGEABLE_MAX_PARTITIONS`) and
    /// must be written synchronously without coalescing with normal records (#21223).
    pub(super) isolated_by_partition: bool,
}

/// The rows of an NDJSON payload: its lines that hold anything.
pub(super) fn ndjson_rows(payload: &[u8]) -> usize {
    payload
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
        .count()
}

/// `payload` in pieces of at most `max_rows` rows each, in order: itself
/// when it holds no more.
pub(super) fn split_ndjson_rows(payload: Vec<u8>, max_rows: usize) -> Vec<(Vec<u8>, usize)> {
    let rows = ndjson_rows(&payload);
    if rows <= max_rows {
        return vec![(payload, rows)];
    }
    let mut pieces = Vec::with_capacity(rows.div_ceil(max_rows));
    let mut piece: Vec<u8> = Vec::new();
    let mut in_piece = 0usize;
    for line in payload.split(|byte| *byte == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if in_piece == max_rows {
            pieces.push((std::mem::take(&mut piece), in_piece));
            in_piece = 0;
        }
        piece.extend_from_slice(line);
        piece.push(b'\n');
        in_piece += 1;
    }
    if in_piece > 0 {
        pieces.push((piece, in_piece));
    }
    pieces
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
                    batches.push(MergedWalBatch {
                        table: rec.table.clone(),
                        payload,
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
                    last.payload.extend_from_slice(&payload);
                    last.source_records = last.source_records.saturating_add(source_records);
                    last.rows = last.rows.saturating_add(rows);
                }
            } else {
                batches.push(MergedWalBatch {
                    table: rec.table.clone(),
                    payload,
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
    let lines: Vec<&[u8]> = payload
        .split(|&b| b == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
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

/// The parts ClickHouse took of a payload, and those it refused for good.
#[derive(Debug, Default)]
pub(super) struct InsertedParts {
    pub(super) flushed: usize,
    pub(super) refused: usize,
}

pub(super) enum RecordDelivery {
    Flushed,
    DeadLettered {
        flushed_chunks: usize,
        dead_lettered: usize,
    },
}

/// Per-table backoff state tracked across WAL drains so a table ClickHouse
/// transiently refuses does not hold up inserts into healthy tables (#21747).
#[derive(Debug, Clone)]
pub struct WalTableHold {
    pub consecutive_failures: u32,
    pub retry_after: Instant,
    pub last_error: String,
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
            if !isolated_by_partition {
                if let Some(slices) = table_rows_partition(table).and_then(|partition| {
                    slice_ndjson_by_partition(
                        chunk,
                        partition,
                        MERGEABLE_MAX_PARTITIONS,
                        SLICE_MAX_PARTITIONS,
                    )
                }) {
                    for slice in slices {
                        writer.insert(table, &slice).await?;
                        self.notify_insert_accepted(table, &slice);
                    }
                    return Ok(());
                }
            }
            writer.insert(table, chunk).await?;
            self.notify_insert_accepted(table, chunk);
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
        const MAX_SPLITS_PER_RECORD: usize = 64;

        let mut pending_chunks = VecDeque::from([payload]);
        let mut parts = InsertedParts::default();
        let mut splits_performed = 0usize;

        while let Some(chunk) = pending_chunks.pop_front() {
            match of_kept_rows(self.insert_wal_chunk(table, &chunk, isolated_by_partition)).await {
                Ok(()) => {
                    on_flushed(table, &chunk);
                    parts.flushed += 1;
                }
                Err(err) if is_permanent_clickhouse_insert_error(&err) => {
                    let can_split = !is_table_level_clickhouse_error(&err)
                        && splits_performed < MAX_SPLITS_PER_RECORD;
                    let split = if !can_split {
                        None
                    } else if is_too_many_partitions_error(&err) {
                        table_rows_partition(table)
                            .and_then(|partition| {
                                split_ndjson_by_partition_halves(&chunk, partition)
                            })
                            .or_else(|| split_ndjson_bytes(&chunk))
                    } else {
                        split_ndjson_bytes(&chunk)
                    };
                    if let Some((left, right)) = split {
                        splits_performed += 1;
                        pending_chunks.push_front(right.into());
                        pending_chunks.push_front(left.into());
                        continue;
                    }
                    on_refused(chunk.into(), &err);
                    parts.refused += 1;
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

    pub(super) async fn deliver_wal_record(
        &self,
        wal: &LocalDiskWal,
        record: WalRecord,
        isolated_by_partition: bool,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
    ) -> Result<RecordDelivery, (WalRecord, ClickHouseError)> {
        let WalRecord { table, payload } = record;
        // Kept until the rest is written: the log still holds them meanwhile.
        let refused = Mutex::new(Vec::new());
        let on_received = |table: &str, rows: &[u8]| {
            self.note_received_telemetry(table, rows);
            on_flushed(table, rows);
        };
        let delivered = self
            .insert_in_parts_isolated(
                &table,
                payload.into(),
                isolated_by_partition,
                &on_received,
                &|payload, reason| {
                    refused.lock().push((payload, reason.to_string()));
                },
            )
            .await;
        for (payload, reason) in refused.into_inner() {
            let payload_bytes = payload.len();
            let poison = WalRecord {
                table: table.clone(),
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
        match delivered {
            Ok(InsertedParts { refused: 0, .. }) => Ok(RecordDelivery::Flushed),
            Ok(InsertedParts { flushed, refused }) => Ok(RecordDelivery::DeadLettered {
                flushed_chunks: flushed,
                dead_lettered: refused,
            }),
            Err((left, err)) => {
                let payload = left.into();
                Err((WalRecord { table, payload }, err))
            }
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
    pub async fn flush_wal_with_holds(
        &self,
        wal: &LocalDiskWal,
        holds: &mut HashMap<String, WalTableHold>,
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
        let mut held_in_pass: HashSet<String> = HashSet::new();
        let mut skipped_by_backoff: HashSet<String> = HashSet::new();
        let mut attempted_tables: HashSet<String> = HashSet::new();
        let mut failed_tables: HashMap<String, String> = HashMap::new();
        let mut first_held_error: Option<ClickHouseError> = None;

        for seg_id in segments {
            let records = wal.read_sealed_segment(seg_id).await?;
            if records.is_empty() {
                if wal.compact_sealed_segment(seg_id).await? {
                    report.compacted_segments += 1;
                }
                continue;
            }

            let per_table =
                coalesce_segment_records_by_table(records, max_batch_bytes, max_batch_rows);
            if per_table.is_empty() {
                if wal.compact_sealed_segment(seg_id).await? {
                    report.compacted_segments += 1;
                }
                continue;
            }
            let held: usize = per_table
                .iter()
                .flat_map(|(_, batches)| batches)
                .map(|batch| batch.payload.len())
                .sum();

            type TableFlushResult = (
                String,
                usize,
                usize,
                usize,
                Vec<WalRecord>,
                Option<ClickHouseError>,
            );
            type TableFlushFuture<'a> = Pin<Box<dyn Future<Output = TableFlushResult> + Send + 'a>>;

            let now = Instant::now();
            let mut remaining = Vec::new();
            let mut futures: Vec<TableFlushFuture<'_>> = Vec::with_capacity(per_table.len());

            for (table, batches) in per_table {
                let backed_off = holds.get(&table).is_some_and(|hold| now < hold.retry_after);
                if held_in_pass.contains(&table) || backed_off {
                    if backed_off {
                        skipped_by_backoff.insert(table);
                    }
                    for batch in batches {
                        remaining.push(WalRecord {
                            table: batch.table,
                            payload: batch.payload,
                        });
                    }
                    continue;
                }
                attempted_tables.insert(table.clone());
                let sem = Arc::clone(&semaphore);
                futures.push(Box::pin(async move {
                    let mut flushed_recs = 0usize;
                    let mut inserts_done = 0usize;
                    let mut dlq_recs = 0usize;
                    let mut unsent = Vec::new();
                    let mut first_err: Option<ClickHouseError> = None;

                    let mut iter = batches.into_iter();
                    for batch in iter.by_ref() {
                        let Ok(_permit) = sem.acquire().await else {
                            unsent.push(WalRecord {
                                table: batch.table,
                                payload: batch.payload,
                            });
                            first_err = Some(ClickHouseError::Protocol(
                                "WAL flush semaphore closed".to_string(),
                            ));
                            break;
                        };
                        let source_records = batch.source_records;
                        let isolated_by_partition = batch.isolated_by_partition;
                        let rec = WalRecord {
                            table: batch.table,
                            payload: batch.payload,
                        };
                        let flushing = FlushedBatch::start(&rec);
                        let delivered = self
                            .deliver_wal_record(wal, rec, isolated_by_partition, on_flushed)
                            .await;
                        flushing.finish(&delivered);
                        match delivered {
                            Ok(RecordDelivery::Flushed) => {
                                flushed_recs = flushed_recs.saturating_add(source_records);
                                inserts_done = inserts_done.saturating_add(1);
                            }
                            Ok(RecordDelivery::DeadLettered {
                                flushed_chunks,
                                dead_lettered,
                            }) => {
                                if flushed_chunks > 0 {
                                    flushed_recs = flushed_recs.saturating_add(source_records);
                                    inserts_done = inserts_done.saturating_add(flushed_chunks);
                                }
                                dlq_recs = dlq_recs.saturating_add(dead_lettered);
                            }
                            Err((unsent_rec, err)) => {
                                unsent.push(unsent_rec);
                                first_err = Some(err);
                                break;
                            }
                        }
                    }

                    if first_err.is_some() {
                        for rem in iter {
                            unsent.push(WalRecord {
                                table: rem.table,
                                payload: rem.payload,
                            });
                        }
                    }

                    (
                        table,
                        flushed_recs,
                        inserts_done,
                        dlq_recs,
                        unsent,
                        first_err,
                    )
                }));
            }

            let outcomes = join_all_futures(futures).await;
            let mut segment_dead_lettered = 0usize;
            for (table, flushed_recs, inserts_done, dlq_recs, unsent, err) in outcomes {
                report.flushed_records = report.flushed_records.saturating_add(flushed_recs);
                report.merged_inserts = report.merged_inserts.saturating_add(inserts_done);
                report.dead_lettered_records =
                    report.dead_lettered_records.saturating_add(dlq_recs);
                segment_dead_lettered = segment_dead_lettered.saturating_add(dlq_recs);
                remaining.extend(unsent);
                if let Some(err) = err {
                    held_in_pass.insert(table.clone());
                    failed_tables
                        .entry(table)
                        .or_insert_with(|| err.to_string());
                    if first_held_error.is_none() {
                        first_held_error = Some(err);
                    }
                }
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

        for table in &attempted_tables {
            if !failed_tables.contains_key(table) {
                holds.remove(table);
            }
        }
        let now = Instant::now();
        for (table, last_error) in failed_tables {
            let entry = holds.entry(table).or_insert(WalTableHold {
                consecutive_failures: 0,
                retry_after: now,
                last_error: String::new(),
            });
            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
            let delay = table_hold_backoff(base_backoff, max_backoff, entry.consecutive_failures);
            entry.retry_after = now + delay;
            entry.last_error = last_error;
        }

        let mut held_tables: Vec<String> =
            held_in_pass.union(&skipped_by_backoff).cloned().collect();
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

/// The rows of a JSONEachRow body: its lines that hold anything.
pub(crate) fn ndjson_row_count(ndjson: &[u8]) -> usize {
    ndjson
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.trim_ascii().is_empty())
        .count()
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
    pub(super) fn start(record: &WalRecord) -> Self {
        let collection = [("db.collection.name", collection_name(&record.table))];
        telemetry_ingest::FANIN_BATCH_ROWS
            .record(ndjson_row_count(&record.payload) as f64, &collection);
        if !record.payload.is_empty() {
            telemetry_ingest::FANIN_BATCH_BYTES.record(record.payload.len() as f64, &collection);
        }
        ACTIVE_WAL_INSERTS.fetch_add(1, Ordering::Relaxed);
        Self {
            table: record.table.clone(),
            started: Instant::now(),
        }
    }

    pub(super) fn finish(self, delivered: &Result<RecordDelivery, (WalRecord, ClickHouseError)>) {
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
