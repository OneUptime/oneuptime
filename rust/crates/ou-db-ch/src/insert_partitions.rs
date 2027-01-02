//! Partition-span detection and NDJSON slicing for ClickHouse telemetry inserts
//! (Node's `TelemetryInsertPartitions.ts`, #12716).
//!
//! Telemetry of today falls in a day or two and stays on the fast path (coalesced in WAL flushes
//! and sent via `async_insert`). Backfills whose rows span more than [`MERGEABLE_MAX_PARTITIONS`]
//! partitions are isolated from normal batches, grouped by their table's partition key, and sliced
//! into at most [`SLICE_MAX_PARTITIONS`] partitions per synchronous insert so ClickHouse never
//! rejects them with `TOO_MANY_PARTITIONS_PER_INSERT_BLOCK` or fails other pods' async flushes.

use crate::client::collection_name;
use crate::settings::DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK;
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use ou_schema_ir::find_ch_table;
use ou_wire::{ndjson_rows, text_of_row};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Maximum partitions a batch may span and still be merged with other submissions' rows
/// (ClickHouse's default `max_partitions_per_insert_block`, Node's `MERGEABLE_MAX_PARTITIONS`).
pub const MERGEABLE_MAX_PARTITIONS: usize = 100;

/// Maximum partitions written by one isolated synchronous backfill slice (Node's
/// `TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS`).
pub const SLICE_MAX_PARTITIONS: usize = DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK as usize;

/// How many days before it is stored a row may be of without counting as one of a day long past. A
/// phone or a kiosk may be out of reach for some days, and so few of them are no load, however
/// many send theirs.
const RECENT_DAYS: i64 = 7;

/// The first day that is not long past at `now`, as a time begins with it: `YYYY-MM-DD`.
pub fn first_recent_day(now: DateTime<Utc>) -> String {
    let first = now - TimeDelta::days(RECENT_DAYS);
    first.format("%Y-%m-%d").to_string()
}

/// The column of `table` whose day its rows are kept by, each day in parts of its own. `None`
/// where they are not kept by the day.
pub fn day_column(table: &str) -> Option<&'static str> {
    let by_time = table_rows_partition(table)?;
    (by_time.unit == PartitionUnit::Day).then_some(by_time.column)
}

/// Granularity of a single-column ClickHouse time partition expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionUnit {
    /// `toYYYYMMDD(col)` — 10-byte prefix `"YYYY-MM-DD"`.
    Day,
    /// `toYYYYMM(col)` — 7-byte prefix `"YYYY-MM"`.
    Month,
}

/// Partition column and unit parsed from a table's `PARTITION BY` expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowsPartition<'a> {
    /// Column name passed to `toYYYYMMDD(...)` or `toYYYYMM(...)`.
    pub column: &'a str,
    /// Day or month granularity.
    pub unit: PartitionUnit,
}

impl RowsPartition<'_> {
    /// Number of leading ASCII characters of an ISO/ClickHouse timestamp that name the partition.
    pub const fn key_len(&self) -> usize {
        match self.unit {
            PartitionUnit::Day => 10,
            PartitionUnit::Month => 7,
        }
    }
}

/// Parses a single-column `toYYYYMMDD(col)` or `toYYYYMM(col)` partition key expression
/// (accepting optional outer parentheses and whitespace). Returns `None` for any other key.
pub fn parse_partition_key(partition_key: &str) -> Option<RowsPartition<'_>> {
    let mut trimmed = partition_key.trim();
    while let Some(inner) = trimmed.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        trimmed = inner.trim();
    }
    let (unit, rest) = if let Some(rest) = trimmed.strip_prefix("toYYYYMMDD(") {
        (PartitionUnit::Day, rest)
    } else {
        (PartitionUnit::Month, trimmed.strip_prefix("toYYYYMM(")?)
    };
    let column = rest.strip_suffix(')')?.trim();
    if !is_simple_identifier(column) {
        return None;
    }
    Some(RowsPartition { column, unit })
}

/// Returns the parsed partition descriptor for a known ClickHouse analytics table (`table`,
/// `database.table`, or `<table_local>`), or `None` when unknown or not day/month-partitioned.
pub fn table_rows_partition(table: &str) -> Option<RowsPartition<'static>> {
    let bare = collection_name(table);
    let descriptor =
        find_ch_table(bare).or_else(|| bare.strip_suffix("_local").and_then(find_ch_table))?;
    parse_partition_key(descriptor.partition_key)
}

fn is_simple_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Parses an ASCII unsigned integer slice of exact length `expected_len`.
fn parse_fixed_digits(bytes: &[u8], start: usize, expected_len: usize) -> Option<i32> {
    let slice = bytes.get(start..start + expected_len)?;
    if !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(slice).ok()?.parse::<i32>().ok()
}

/// Number of calendar days or months from `earliest` to `latest` inclusive, or `None` when either
/// text does not begin with a valid `YYYY-MM-DD` / `YYYY-MM` date.
fn partitions_between(earliest: &str, latest: &str, unit: PartitionUnit) -> Option<usize> {
    let a = earliest.as_bytes();
    let b = latest.as_bytes();
    match unit {
        PartitionUnit::Day => {
            if a.get(4) != Some(&b'-')
                || a.get(7) != Some(&b'-')
                || b.get(4) != Some(&b'-')
                || b.get(7) != Some(&b'-')
            {
                return None;
            }
            let d1 = NaiveDate::from_ymd_opt(
                parse_fixed_digits(a, 0, 4)?,
                u32::try_from(parse_fixed_digits(a, 5, 2)?).ok()?,
                u32::try_from(parse_fixed_digits(a, 8, 2)?).ok()?,
            )?;
            let d2 = NaiveDate::from_ymd_opt(
                parse_fixed_digits(b, 0, 4)?,
                u32::try_from(parse_fixed_digits(b, 5, 2)?).ok()?,
                u32::try_from(parse_fixed_digits(b, 8, 2)?).ok()?,
            )?;
            let days = d2.signed_duration_since(d1).num_days();
            usize::try_from(days.checked_add(1)?).ok()
        }
        PartitionUnit::Month => {
            if a.get(4) != Some(&b'-') || b.get(4) != Some(&b'-') {
                return None;
            }
            let y1 = parse_fixed_digits(a, 0, 4)?;
            let m1 = parse_fixed_digits(a, 5, 2)?;
            let y2 = parse_fixed_digits(b, 0, 4)?;
            let m2 = parse_fixed_digits(b, 5, 2)?;
            if !(1..=12).contains(&m1) || !(1..=12).contains(&m2) {
                return None;
            }
            let months = (y2 - y1).checked_mul(12)?.checked_add(m2 - m1)?;
            usize::try_from(months.checked_add(1)?).ok()
        }
    }
}

fn partition_prefix(time: &str, key_len: usize) -> String {
    time.chars().take(key_len).collect()
}

fn join_ndjson_lines(lines: &[&[u8]]) -> Vec<u8> {
    let cap: usize = lines.iter().map(|line| line.len() + 1).sum();
    let mut out = Vec::with_capacity(cap);
    for line in lines {
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    out
}

/// Slices `ndjson` rows into chunks that each touch at most `slice_max_partitions` partitions,
/// keeping every partition's rows together in one slice; returns `None` when the rows fall in no
/// more than `mergeable_max_partitions` partitions and may safely stay merged in an async flush.
pub fn slice_ndjson_by_partition(
    ndjson: &[u8],
    partition: RowsPartition<'_>,
    mergeable_max_partitions: usize,
    slice_max_partitions: usize,
) -> Option<Vec<Vec<u8>>> {
    let mut row_count = 0usize;
    let mut earliest: Option<Cow<'_, str>> = None;
    let mut latest: Option<Cow<'_, str>> = None;
    let mut has_non_text = false;

    for row in ndjson_rows(ndjson) {
        row_count += 1;
        let Some(time) = text_of_row(row, partition.column) else {
            has_non_text = true;
            continue;
        };
        if earliest.as_deref().is_none_or(|e| time.as_ref() < e) {
            earliest = Some(time.clone());
        }
        if latest.as_deref().is_none_or(|l| time.as_ref() > l) {
            latest = Some(time);
        }
    }

    if row_count <= mergeable_max_partitions {
        return None;
    }
    let (Some(earliest), Some(latest)) = (earliest, latest) else {
        return None;
    };
    if let Some(spanned) = partitions_between(&earliest, &latest, partition.unit) {
        let bound = spanned.saturating_add(usize::from(has_non_text));
        if bound <= mergeable_max_partitions {
            return None;
        }
    }

    let key_len = partition.key_len();
    let mut by_partition: BTreeMap<String, Vec<&[u8]>> = BTreeMap::new();
    for row in ndjson_rows(ndjson) {
        let key = match text_of_row(row, partition.column) {
            Some(time) => partition_prefix(&time, key_len),
            None => String::new(),
        };
        by_partition.entry(key).or_default().push(row);
    }

    if by_partition.len() <= mergeable_max_partitions {
        return None;
    }

    let per_slice = slice_max_partitions.max(1);
    let mut slices = Vec::with_capacity(by_partition.len().div_ceil(per_slice));
    let mut current_lines: Vec<&[u8]> = Vec::new();
    let mut partitions_in_slice = 0usize;
    for (_, lines) in by_partition {
        if partitions_in_slice == per_slice {
            slices.push(join_ndjson_lines(&current_lines));
            current_lines.clear();
            partitions_in_slice = 0;
        }
        current_lines.extend(lines);
        partitions_in_slice += 1;
    }
    if !current_lines.is_empty() {
        slices.push(join_ndjson_lines(&current_lines));
    }
    Some(slices)
}

/// Splits `ndjson` into two payloads holding disjoint halves of its distinct partition keys, or
/// `None` when the rows fall into at most one partition. Used when ClickHouse returns
/// `TOO_MANY_PARTITIONS` against a custom lower server limit so unsorted backfills converge in
/// `O(log(partitions))` splits instead of `O(rows)`.
pub(crate) fn split_ndjson_by_partition_halves(
    ndjson: &[u8],
    partition: RowsPartition<'_>,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let key_len = partition.key_len();
    let mut by_partition: BTreeMap<String, Vec<&[u8]>> = BTreeMap::new();
    for row in ndjson_rows(ndjson) {
        let key = match text_of_row(row, partition.column) {
            Some(time) => partition_prefix(&time, key_len),
            None => String::new(),
        };
        by_partition.entry(key).or_default().push(row);
    }
    if by_partition.len() <= 1 {
        return None;
    }
    let mid = by_partition.len() / 2;
    let mut left_lines: Vec<&[u8]> = Vec::new();
    let mut right_lines: Vec<&[u8]> = Vec::new();
    for (idx, (_, lines)) in by_partition.into_iter().enumerate() {
        if idx < mid {
            left_lines.extend(lines);
        } else {
            right_lines.extend(lines);
        }
    }
    Some((
        join_ndjson_lines(&left_lines),
        join_ndjson_lines(&right_lines),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn day_line(day_offset: i64, seq: usize, body: &str) -> String {
        let base = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap_or(NaiveDate::MIN);
        let date = base + Duration::days(day_offset);
        format!(
            "{{\"_id\":\"row-{seq}\",\"body\":\"{body}\",\"time\":\"{} 12:00:00.000000000\"}}\n",
            date.format("%Y-%m-%d")
        )
    }

    #[test]
    fn parses_day_and_month_partition_keys_and_known_tables() {
        assert_eq!(
            parse_partition_key("toYYYYMMDD(time)"),
            Some(RowsPartition {
                column: "time",
                unit: PartitionUnit::Day,
            })
        );
        assert_eq!(
            parse_partition_key(" ( toYYYYMM( createdAt ) ) "),
            Some(RowsPartition {
                column: "createdAt",
                unit: PartitionUnit::Month,
            })
        );
        assert_eq!(parse_partition_key("tuple()"), None);
        assert_eq!(parse_partition_key("toYYYYMMDD(time, 1)"), None);
        assert_eq!(parse_partition_key("toYYYYMMDD(123bad)"), None);

        assert_eq!(
            table_rows_partition("LogItemV3"),
            Some(RowsPartition {
                column: "time",
                unit: PartitionUnit::Day,
            })
        );
        assert_eq!(
            table_rows_partition("oneuptime.SpanItemV3_local"),
            Some(RowsPartition {
                column: "startTime",
                unit: PartitionUnit::Day,
            })
        );
        assert_eq!(
            table_rows_partition("AuditLogV2"),
            Some(RowsPartition {
                column: "createdAt",
                unit: PartitionUnit::Month,
            })
        );
        assert_eq!(table_rows_partition("UnknownTableV99"), None);
    }

    #[test]
    fn normal_and_sparse_batches_stay_on_fast_mergeable_path() {
        let part = RowsPartition {
            column: "time",
            unit: PartitionUnit::Day,
        };
        // 300 rows over 2 days -> mergeable (None).
        let mut two_days = String::new();
        for i in 0..300 {
            two_days.push_str(&day_line((i % 2) as i64, i, "ok"));
        }
        assert!(slice_ndjson_by_partition(two_days.as_bytes(), part, 100, 1_000).is_none());

        // 150 rows spread across 500 calendar days but landing on only 50 distinct days -> None.
        let mut sparse = String::new();
        for i in 0..150 {
            sparse.push_str(&day_line(((i % 50) * 10) as i64, i, "sparse"));
        }
        assert!(slice_ndjson_by_partition(sparse.as_bytes(), part, 100, 1_000).is_none());
    }

    #[test]
    fn wide_span_interleaved_backfill_is_grouped_and_sliced_by_partition(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let part = RowsPartition {
            column: "time",
            unit: PartitionUnit::Day,
        };
        // 150 distinct days -> 1 isolated slice (never merged into async flush).
        let mut medium = String::new();
        for i in 0..150 {
            medium.push_str(&day_line(i as i64, i, "medium"));
        }
        let slices = slice_ndjson_by_partition(medium.as_bytes(), part, 100, 1_000);
        assert_eq!(slices.as_ref().map(Vec::len), Some(1));

        // 1,250 distinct days, 2 rows per day in reverse/interleaved order -> 2 slices
        // (1,000 days + 250 days), every day's rows kept together.
        let mut wide = String::new();
        for pass in 0..2 {
            for day in (0..1_250).rev() {
                wide.push_str(&day_line(day as i64, pass * 2_000 + day, "backfill"));
            }
        }
        let slices = slice_ndjson_by_partition(wide.as_bytes(), part, 100, 1_000)
            .ok_or("expected 2 slices for 1,250 days")?;
        assert_eq!(slices.len(), 2);
        let counts: Vec<usize> = slices
            .iter()
            .map(|slice| ndjson_rows(slice).count())
            .collect();
        assert_eq!(counts, [2_000, 500]);

        // Monthly partition slicing (105 distinct months with slice limit 100 -> 2 slices).
        let month_part = RowsPartition {
            column: "createdAt",
            unit: PartitionUnit::Month,
        };
        let mut months = String::new();
        for m in 0..105 {
            let year = 2015 + m / 12;
            let month = (m % 12) + 1;
            months.push_str(&format!(
                "{{\"_id\":\"m-{m}\",\"createdAt\":\"{year:04}-{month:02}-01 00:00:00\"}}\n"
            ));
        }
        let m_slices = slice_ndjson_by_partition(months.as_bytes(), month_part, 100, 100);
        assert_eq!(m_slices.as_ref().map(Vec::len), Some(2));
        Ok(())
    }

    #[test]
    fn split_ndjson_by_partition_halves_separates_interleaved_days() {
        let part = RowsPartition {
            column: "time",
            unit: PartitionUnit::Day,
        };
        let mut payload = String::new();
        for pass in 0..2 {
            for day in (0..10).rev() {
                payload.push_str(&day_line(day, pass * 100 + day as usize, "x"));
            }
        }
        let split = split_ndjson_by_partition_halves(payload.as_bytes(), part);
        assert!(split.is_some());
        if let Some((left, right)) = split {
            let left_days: std::collections::BTreeSet<String> = ndjson_rows(&left)
                .filter_map(|row| text_of_row(row, "time"))
                .map(|t| partition_prefix(&t, 10))
                .collect();
            let right_days: std::collections::BTreeSet<String> = ndjson_rows(&right)
                .filter_map(|row| text_of_row(row, "time"))
                .map(|t| partition_prefix(&t, 10))
                .collect();
            assert_eq!(left_days.len(), 5);
            assert_eq!(right_days.len(), 5);
            assert!(left_days.is_disjoint(&right_days));
        }
    }
}
