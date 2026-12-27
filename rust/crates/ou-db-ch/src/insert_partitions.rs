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
use chrono::NaiveDate;
use ou_schema_ir::find_ch_table;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Maximum partitions a batch may span and still be merged with other submissions' rows
/// (ClickHouse's default `max_partitions_per_insert_block`, Node's `MERGEABLE_MAX_PARTITIONS`).
pub const MERGEABLE_MAX_PARTITIONS: usize = 100;

/// Maximum partitions written by one isolated synchronous backfill slice (Node's
/// `TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS`).
pub const SLICE_MAX_PARTITIONS: usize = DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK as usize;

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

/// Advances `pos` past JSON ASCII whitespace.
fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while let Some(&b) = bytes.get(*pos) {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            *pos += 1;
        } else {
            break;
        }
    }
}

/// Scans a JSON string literal starting at `bytes[*pos] == b'"'`, returning `(inner_slice, has_escape)`.
fn scan_json_string<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<(&'a [u8], bool)> {
    if bytes.get(*pos) != Some(&b'"') {
        return None;
    }
    *pos += 1;
    let start = *pos;
    let mut has_escape = false;
    while let Some(&b) = bytes.get(*pos) {
        if b == b'\\' {
            has_escape = true;
            *pos += 2;
            if *pos > bytes.len() {
                return None;
            }
        } else if b == b'"' {
            let slice = &bytes[start..*pos];
            *pos += 1;
            return Some((slice, has_escape));
        } else {
            *pos += 1;
        }
    }
    None
}

/// Skips one JSON value (string, nested object/array, or primitive token) starting at `*pos`.
fn skip_json_value(bytes: &[u8], pos: &mut usize) -> bool {
    skip_ws(bytes, pos);
    let Some(&first) = bytes.get(*pos) else {
        return false;
    };
    match first {
        b'"' => scan_json_string(bytes, pos).is_some(),
        b'{' | b'[' => {
            let mut depth = 0usize;
            while let Some(&b) = bytes.get(*pos) {
                match b {
                    b'"' => {
                        if scan_json_string(bytes, pos).is_none() {
                            return false;
                        }
                    }
                    b'{' | b'[' => {
                        depth += 1;
                        *pos += 1;
                    }
                    b'}' | b']' => {
                        depth = depth.saturating_sub(1);
                        *pos += 1;
                        if depth == 0 {
                            return true;
                        }
                    }
                    _ => *pos += 1,
                }
            }
            false
        }
        _ => {
            let start = *pos;
            while let Some(&b) = bytes.get(*pos) {
                if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                    break;
                }
                *pos += 1;
            }
            *pos > start
        }
    }
}

/// Extracts top-level JSON string field `column` from one NDJSON object line without allocating
/// on unescaped timestamps and without confusing nested keys inside `body` or `attributes`.
fn extract_top_level_string_field<'a>(line: &'a [u8], column: &str) -> Option<Cow<'a, str>> {
    let target = column.as_bytes();
    let mut pos = 0usize;
    skip_ws(line, &mut pos);
    if line.get(pos) != Some(&b'{') {
        return None;
    }
    pos += 1;
    loop {
        skip_ws(line, &mut pos);
        match line.get(pos) {
            Some(&b'}') | None => return None,
            Some(&b'"') => {}
            _ => return None,
        }
        let (key_bytes, key_escaped) = scan_json_string(line, &mut pos)?;
        let key_matches = if !key_escaped {
            key_bytes == target
        } else {
            // Fall back to serde_json if a key uses escapes.
            return serde_json::from_slice::<Value>(line)
                .ok()?
                .get(column)
                .and_then(Value::as_str)
                .map(|s| Cow::Owned(s.to_string()));
        };
        skip_ws(line, &mut pos);
        if line.get(pos) != Some(&b':') {
            return None;
        }
        pos += 1;
        skip_ws(line, &mut pos);
        if key_matches {
            if line.get(pos) != Some(&b'"') {
                return None;
            }
            let (val_bytes, val_escaped) = scan_json_string(line, &mut pos)?;
            if !val_escaped {
                return std::str::from_utf8(val_bytes).ok().map(Cow::Borrowed);
            }
            return serde_json::from_slice::<Value>(line)
                .ok()?
                .get(column)
                .and_then(Value::as_str)
                .map(|s| Cow::Owned(s.to_string()));
        }
        if !skip_json_value(line, &mut pos) {
            return None;
        }
        skip_ws(line, &mut pos);
        match line.get(pos) {
            Some(&b',') => pos += 1,
            Some(&b'}') | None => return None,
            _ => return None,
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

    for raw in ndjson.split(|&b| b == b'\n') {
        let line = raw.trim_ascii();
        if line.is_empty() {
            continue;
        }
        row_count += 1;
        let Some(time) = extract_top_level_string_field(line, partition.column) else {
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
    for raw in ndjson.split(|&b| b == b'\n') {
        let line = raw.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let key = match extract_top_level_string_field(line, partition.column) {
            Some(time) => partition_prefix(&time, key_len),
            None => String::new(),
        };
        by_partition.entry(key).or_default().push(line);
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
    for raw in ndjson.split(|&b| b == b'\n') {
        let line = raw.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let key = match extract_top_level_string_field(line, partition.column) {
            Some(time) => partition_prefix(&time, key_len),
            None => String::new(),
        };
        by_partition.entry(key).or_default().push(line);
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
    fn extractor_ignores_nested_time_keys_inside_body_or_attributes() {
        let line = br#"{"body":"nested \"time\":\"1970-01-01 00:00:00\"","attributes":{"time":"1980-01-01"},"time":"2026-06-15 08:30:00.000000000"}"#;
        assert_eq!(
            extract_top_level_string_field(line, "time").as_deref(),
            Some("2026-06-15 08:30:00.000000000")
        );
        let escaped = br#"{"time":"2026\u002d06\u002d15 08:30:00"}"#;
        assert_eq!(
            extract_top_level_string_field(escaped, "time").as_deref(),
            Some("2026-06-15 08:30:00")
        );
        let non_text = br#"{"time":123456}"#;
        assert_eq!(extract_top_level_string_field(non_text, "time"), None);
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
            .map(|s| s.split(|&b| b == b'\n').filter(|l| !l.is_empty()).count())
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
            let left_days: std::collections::BTreeSet<String> = left
                .split(|&b| b == b'\n')
                .filter(|l| !l.is_empty())
                .filter_map(|l| extract_top_level_string_field(l, "time"))
                .map(|t| partition_prefix(&t, 10))
                .collect();
            let right_days: std::collections::BTreeSet<String> = right
                .split(|&b| b == b'\n')
                .filter(|l| !l.is_empty())
                .filter_map(|l| extract_top_level_string_field(l, "time"))
                .map(|t| partition_prefix(&t, 10))
                .collect();
            assert_eq!(left_days.len(), 5);
            assert_eq!(right_days.len(), 5);
            assert!(left_days.is_disjoint(&right_days));
        }
    }
}
