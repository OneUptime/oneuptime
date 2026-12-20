//! Telemetry kept past its retention, as OneUptime Health says it (#14998,
//! the `clickhouse-health` row of table 2; the Node release's
//! `retention-not-applied`, `ClickhouseRetention` and
//! `ClickhousePartitionFootprint`, #12779).
//!
//! ClickHouse applies OneUptime's retention by TTL: each row's expiry is
//! worked out when it is written, and ClickHouse deletes the rows past it in
//! its background merges. Nothing said when that stopped - merges that
//! cannot run on a nearly full disk, a TTL never given to the parts written
//! before it, a mutation that failed - and the disk filled faster than the
//! retention settings allow.
//!
//! What says it, from `system.parts` alone, on every replica: each
//! partition's bytes on each disk, and the latest expiry of the rows in its
//! parts.
//!
//! - Parts whose every row expired more than two days ago should be gone.
//! - A part that carries no expiry, in a table whose other parts do, was
//!   written before the table had its TTL: in a daily partition it is past
//!   its retention once its day is older than the longest retention the
//!   table's other partitions show, and two days.
//!
//! A partition counts only when all of it is past, on every node, so every
//! partition named can be dropped on the whole cluster without losing a row
//! still within its retention. Where the cluster cannot be asked, nothing
//! is judged: a day past its retention on this node can still hold rows
//! within theirs on another shard.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use ou_db_ch::ClickHouseClient;
use serde::Deserialize;
use serde_json::Value;

use crate::health_catalogue::catalogue;

/// The finding's `InstallationHealthFindingId`.
pub const RETENTION_NOT_APPLIED: &str = "retention-not-applied";

/// How long past its expiry a row may stay before it is said
/// (`CLICKHOUSE_RETENTION_GRACE_DAYS`).
pub const RETENTION_GRACE_DAYS: i64 = 2;

/// How many tables the finding names (`MAX_RETENTION_BACKLOG_TABLES`).
pub const MAX_RETENTION_BACKLOG_TABLES: usize = 5;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// How long the read of `system.parts` may run.
const QUERY_SECONDS: u64 = 10;

/// One partition of a table on one disk of one ClickHouse node
/// (`ClickhousePartitionFootprint`).
#[derive(Debug, Clone, PartialEq)]
pub struct PartitionFootprint {
    /// The node.
    pub host: String,
    /// Its disk.
    pub disk: String,
    /// The table as `system.parts` names it: `LogItemV3Local`.
    pub table: String,
    /// The partition's id.
    pub partition_id: String,
    /// Its active parts.
    pub parts: f64,
    /// Their bytes on the disk.
    pub bytes: f64,
    /// Of those, the bytes of the parts that carry no expiry.
    pub bytes_without_ttl: f64,
    /// The latest expiry of a row in the parts that carry one; `None` when none does.
    pub ttl_max: Option<DateTime<Utc>>,
}

/// A table's partitions past their retention, on every disk
/// (`ClickhouseRetentionBacklogTable`).
#[derive(Debug, Clone, PartialEq)]
pub struct RetentionBacklogTable {
    /// The table as `system.parts` names it.
    pub table: String,
    /// Every replica's copy counted.
    pub bytes: f64,
    /// How many partitions.
    pub partitions: u64,
    /// The first and the last of them, by partition id.
    pub oldest_partition_id: String,
    pub newest_partition_id: String,
}

/// The telemetry kept past its retention (`ClickhouseRetentionBacklog`).
#[derive(Debug, Clone, PartialEq)]
pub struct RetentionBacklog {
    /// Its bytes.
    pub bytes: f64,
    /// Most bytes first, [`MAX_RETENTION_BACKLOG_TABLES`] at most.
    pub tables: Vec<RetentionBacklogTable>,
    /// How many tables keep telemetry past its retention, named or not.
    pub table_count: usize,
    /// The database and the cluster the fix's commands name.
    pub database: String,
    pub cluster: String,
}

/// A table's name as ClickHouse gives it (`readClickhouseTableName`).
fn table_name(text: &str) -> Option<&str> {
    let text = text.trim();
    let is_name = !text.is_empty()
        && text.len() <= 200
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
    is_name.then_some(text)
}

/// A partition's id as ClickHouse writes it: digits for a day or a month, a
/// hash otherwise (`readClickhousePartitionId`).
fn partition_id(text: &str) -> Option<&str> {
    let text = text.trim();
    let is_id = !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    is_id.then_some(text)
}

/// The day a daily partition (`20261112`) holds, at its midnight, in
/// milliseconds; `None` for any other partition (`getClickhousePartitionDayStart`).
pub(crate) fn day_start_ms(partition_id: &str) -> Option<i64> {
    if partition_id.len() != 8 || !partition_id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let date = NaiveDate::parse_from_str(partition_id, "%Y%m%d").ok()?;
    Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis())
}

/// A partition as a person reads it: the day of a daily one (`2026-11-12`),
/// the month of a monthly one (`2026-11`), any other by its id
/// (`formatClickhousePartition`).
pub fn format_partition(partition_id: &str) -> String {
    let all_digits = partition_id.bytes().all(|byte| byte.is_ascii_digit());
    if all_digits && day_start_ms(partition_id).is_some() {
        return format!(
            "{}-{}-{}",
            &partition_id[..4],
            &partition_id[4..6],
            &partition_id[6..8]
        );
    }
    if all_digits && partition_id.len() == 6 {
        let month: u32 = partition_id[4..6].parse().unwrap_or(0);
        if (1..=12).contains(&month) {
            return format!("{}-{}", &partition_id[..4], &partition_id[4..6]);
        }
    }
    partition_id.to_string()
}

/// A table as a person reads it: OneUptime's telemetry tables by what they
/// hold - `Log` for `LogItemV3` and its storage table `LogItemV3Local` -
/// and any other by its name (`getClickhouseTableTitle`).
pub fn table_title(table: &str) -> String {
    let base = table
        .strip_suffix("Local")
        .filter(|base| !base.is_empty())
        .unwrap_or(table);
    catalogue()
        .clickhouse_table_titles
        .get(base)
        .cloned()
        .unwrap_or_else(|| table.to_string())
}

/// When the last of a partition's bytes on one disk should have gone: the
/// latest expiry its parts carry and, for its parts that carry none, the end
/// of its day and the table's longest retention; `None` when that cannot be
/// told (`expiryOf`).
fn expiry_of(partition: &PartitionFootprint, longest_retention: Option<i64>) -> Option<i64> {
    let bytes = partition.bytes.max(0.0);
    let without_ttl = partition.bytes_without_ttl.max(0.0).min(bytes);
    let mut expiry = None;
    if bytes > without_ttl {
        expiry = Some(partition.ttl_max?.timestamp_millis());
    }
    if without_ttl > 0.0 {
        let due = day_start_ms(&partition.partition_id)? + DAY_MS + longest_retention?;
        expiry = Some(expiry.map_or(due, |expiry: i64| expiry.max(due)));
    }
    expiry
}

/// The telemetry kept past its retention, of `partitions` read on every node
/// (`getClickhouseRetentionBacklog`).
pub fn retention_backlog(
    partitions: &[PartitionFootprint],
    now: DateTime<Utc>,
    database: &str,
    cluster: &str,
) -> RetentionBacklog {
    let cutoff = now.timestamp_millis() - RETENTION_GRACE_DAYS * DAY_MS;
    let partitions: Vec<&PartitionFootprint> = partitions
        .iter()
        .filter(|partition| {
            table_name(&partition.table) == Some(partition.table.as_str())
                && partition_id(&partition.partition_id) == Some(partition.partition_id.as_str())
        })
        .collect();
    // The longest retention each table's daily partitions show: from the end
    // of a partition's day to the latest expiry of its rows.
    let mut longest: BTreeMap<&str, i64> = BTreeMap::new();
    for partition in &partitions {
        let (Some(day), Some(ttl_max)) = (day_start_ms(&partition.partition_id), partition.ttl_max)
        else {
            continue;
        };
        let retention = (ttl_max.timestamp_millis() - (day + DAY_MS)).max(0);
        let kept = longest.entry(partition.table.as_str()).or_insert(0);
        *kept = (*kept).max(retention);
    }
    // Each partition of each table, on every node and disk together.
    let mut tallies: BTreeMap<(&str, &str), (f64, bool)> = BTreeMap::new();
    for partition in &partitions {
        let bytes = partition.bytes.max(0.0);
        if bytes == 0.0 {
            continue;
        }
        let expiry = expiry_of(partition, longest.get(partition.table.as_str()).copied());
        let tally = tallies
            .entry((partition.table.as_str(), partition.partition_id.as_str()))
            .or_insert((0.0, true));
        tally.0 += bytes;
        tally.1 = tally.1 && expiry.is_some_and(|expiry| expiry < cutoff);
    }
    let mut tables: BTreeMap<&str, RetentionBacklogTable> = BTreeMap::new();
    for ((table, id), (bytes, is_past)) in tallies {
        if !is_past {
            continue;
        }
        let entry = tables
            .entry(table)
            .or_insert_with(|| RetentionBacklogTable {
                table: table.to_string(),
                bytes: 0.0,
                partitions: 0,
                oldest_partition_id: id.to_string(),
                newest_partition_id: id.to_string(),
            });
        entry.bytes += bytes;
        entry.partitions += 1;
        if id < entry.oldest_partition_id.as_str() {
            entry.oldest_partition_id = id.to_string();
        }
        if id > entry.newest_partition_id.as_str() {
            entry.newest_partition_id = id.to_string();
        }
    }
    let mut tables: Vec<RetentionBacklogTable> = tables.into_values().collect();
    tables.sort_by(|left, right| {
        right
            .bytes
            .total_cmp(&left.bytes)
            .then_with(|| left.table.cmp(&right.table))
    });
    let table_count = tables.len();
    let bytes = tables.iter().map(|table| table.bytes).sum();
    tables.truncate(MAX_RETENTION_BACKLOG_TABLES);
    RetentionBacklog {
        bytes,
        tables,
        table_count,
        database: table_name(database).unwrap_or("oneuptime").to_string(),
        cluster: table_name(cluster).unwrap_or("oneuptime").to_string(),
    }
}

/// The tables a finding names, by what they hold, each with its bytes and
/// the partitions it keeps past retention: `"Log 202 GB, 2026-11-12 –
/// 2026-11-17; Span 10 GB, 2026-11-20"`, and an ellipsis when there are more
/// (`formatClickhouseRetentionTables`).
pub fn format_tables(backlog: &RetentionBacklog, format_bytes: impl Fn(f64) -> String) -> String {
    let mut named: Vec<String> = backlog
        .tables
        .iter()
        .map(|table| {
            let oldest = format_partition(&table.oldest_partition_id);
            let newest = format_partition(&table.newest_partition_id);
            let span = if oldest == newest {
                oldest
            } else {
                format!("{oldest} – {newest}")
            };
            format!(
                "{} {}, {span}",
                table_title(&table.table),
                format_bytes(table.bytes)
            )
        })
        .collect();
    if backlog.table_count > named.len() {
        named.push("…".to_string());
    }
    named.join("; ")
}

/// A database or table name as a query holds it (`quoteIdentifier`).
fn quote_identifier(name: &str) -> String {
    let is_plain = name
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if is_plain {
        name.to_string()
    } else {
        format!("`{name}`")
    }
}

/// What frees the oldest partition past retention of the table that keeps
/// the most, in clickhouse-client, on every node of the cluster: having
/// ClickHouse apply the table's TTL to it, or dropping it at once; `None`
/// when nothing is past (`getClickhouseRetentionCommands`).
pub fn retention_commands(backlog: &RetentionBacklog) -> Option<(String, String)> {
    let table = backlog.tables.first()?;
    let target = format!(
        "ALTER TABLE {}.{} ON CLUSTER '{}'",
        quote_identifier(&backlog.database),
        quote_identifier(&table.table),
        backlog.cluster
    );
    Some((
        format!(
            "{target} MATERIALIZE TTL IN PARTITION ID '{}'",
            table.oldest_partition_id
        ),
        format!(
            "{target} DROP PARTITION ID '{}' SETTINGS max_partition_size_to_drop = 0",
            table.oldest_partition_id
        ),
    ))
}

#[derive(Deserialize)]
struct FootprintRow {
    #[serde(default)]
    host: String,
    #[serde(default)]
    disk: String,
    table: String,
    partition_id: Value,
    #[serde(default)]
    parts: Value,
    #[serde(default)]
    bytes: Value,
    #[serde(default)]
    bytes_without_ttl: Value,
    #[serde(default)]
    ttl_max: Value,
}

/// A number ClickHouse answered as a number or a text: 64-bit counts come as
/// texts in JSON (`toPositive`).
fn positive(value: &Value) -> f64 {
    let parsed = match value {
        Value::String(text) => text.parse::<f64>().ok(),
        other => other.as_f64(),
    };
    parsed.filter(|n| n.is_finite() && *n > 0.0).unwrap_or(0.0)
}

/// Seconds since 1970 as a time; `None` for none, as ClickHouse writes a
/// part's expiry as 1970-01-01 when it carries none (`toTime`).
fn time_of(value: &Value) -> Option<DateTime<Utc>> {
    let seconds = positive(value);
    (seconds > 0.0)
        .then(|| DateTime::from_timestamp_millis((seconds * 1000.0) as i64))
        .flatten()
}

fn parse_row(row: FootprintRow) -> Option<PartitionFootprint> {
    let table = table_name(&row.table)?.to_string();
    let id_text = match &row.partition_id {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    let partition_id = partition_id(&id_text)?.to_string();
    Some(PartitionFootprint {
        host: row.host,
        disk: row.disk,
        table,
        partition_id,
        parts: positive(&row.parts),
        bytes: positive(&row.bytes),
        bytes_without_ttl: positive(&row.bytes_without_ttl),
        ttl_max: time_of(&row.ttl_max),
    })
}

fn literal(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\'', "\\'")
}

/// Every partition of OneUptime's tables on each disk of every replica that
/// answers, and whether every replica was asked: the one asked alone where
/// the cluster cannot be read (`readClickhousePartitionFootprint`).
pub async fn read_partition_footprint(
    client: &ClickHouseClient,
    cluster: &str,
) -> Result<(Vec<PartitionFootprint>, bool), String> {
    let database = literal(client.database());
    let sql_of = |source: &str| {
        format!(
            "SELECT hostName() AS host, disk_name AS disk, table, partition_id, count() AS parts, \
             sum(bytes_on_disk) AS bytes, \
             sumIf(bytes_on_disk, toUnixTimestamp(delete_ttl_info_max) = 0) AS bytes_without_ttl, \
             max(toUnixTimestamp(delete_ttl_info_max)) AS ttl_max \
             FROM {source} WHERE active AND database = '{database}' \
             GROUP BY host, disk, table, partition_id"
        )
    };
    // Every replica, or none: a replica that does not answer fails the read,
    // and this node's parts alone are read (`readClickhouseSystemTable`).
    let across = format!("clusterAllReplicas('{}', system.parts)", literal(cluster));
    let (rows, every_replica) = match client
        .query_readonly_json_rows::<FootprintRow>(&sql_of(&across), QUERY_SECONDS)
        .await
    {
        Ok(rows) => (rows, true),
        Err(err) => {
            tracing::debug!(error = %err, "Reading ClickHouse's partitions on the replica asked alone.");
            let rows = client
                .query_readonly_json_rows::<FootprintRow>(&sql_of("system.parts"), QUERY_SECONDS)
                .await
                .map_err(|err| err.to_string())?;
            (rows, false)
        }
    };
    Ok((
        rows.into_iter().filter_map(parse_row).collect(),
        every_replica,
    ))
}

/// The telemetry kept past its retention, as of `now`; `None` when the
/// cluster could not be asked (`readClickhouseRetentionBacklog`).
pub async fn read_retention_backlog(
    client: &ClickHouseClient,
    cluster: &str,
    now: DateTime<Utc>,
) -> Result<Option<RetentionBacklog>, String> {
    let (partitions, every_replica) = read_partition_footprint(client, cluster).await?;
    if !every_replica {
        tracing::debug!(
            "Not judging the telemetry past its retention from this node's parts alone."
        );
        return Ok(None);
    }
    Ok(Some(retention_backlog(
        &partitions,
        now,
        client.database(),
        cluster,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: f64 = 1_000_000_000.0;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn partition(table: &str, id: &str, bytes: f64, ttl_max: Option<&str>) -> PartitionFootprint {
        PartitionFootprint {
            host: "clickhouse-0".to_string(),
            disk: "default".to_string(),
            table: table.to_string(),
            partition_id: id.to_string(),
            parts: 1.0,
            bytes,
            bytes_without_ttl: 0.0,
            ttl_max: ttl_max.map(at),
        }
    }

    #[test]
    fn partitions_are_said_as_people_read_them() {
        assert_eq!(format_partition("20261112"), "2026-11-12");
        assert_eq!(format_partition("20261131"), "20261131");
        assert_eq!(format_partition("202611"), "2026-11");
        assert_eq!(format_partition("abc123"), "abc123");
        assert_eq!(
            day_start_ms("20261112"),
            Some(at("2026-11-12T00:00:00Z").timestamp_millis())
        );
        assert_eq!(table_title("LogItemV3Local"), "Log");
        assert_eq!(table_title("ExceptionItemV3"), "Exception Instance");
        assert_eq!(table_title("SomethingElse"), "SomethingElse");
    }

    #[test]
    fn a_partition_whose_rows_all_expired_two_days_ago_is_past_its_retention() {
        let now = at("2026-12-18T12:00:00Z");
        let backlog = retention_backlog(
            &[
                // Expired five days ago, on two replicas: past.
                partition(
                    "LogItemV3Local",
                    "20261110",
                    100.0 * GB,
                    Some("2026-12-13T00:00:00Z"),
                ),
                PartitionFootprint {
                    host: "clickhouse-1".to_string(),
                    ..partition(
                        "LogItemV3Local",
                        "20261110",
                        100.0 * GB,
                        Some("2026-12-13T00:00:00Z"),
                    )
                },
                partition(
                    "LogItemV3Local",
                    "20261111",
                    2.0 * GB,
                    Some("2026-12-14T00:00:00Z"),
                ),
                // Expired yesterday: within the grace.
                partition(
                    "LogItemV3Local",
                    "20261116",
                    5.0 * GB,
                    Some("2026-12-17T00:00:00Z"),
                ),
                // On one replica past, on another not: not all of it is past.
                partition(
                    "SpanItemV3Local",
                    "20261110",
                    1.0 * GB,
                    Some("2026-12-10T00:00:00Z"),
                ),
                PartitionFootprint {
                    host: "clickhouse-1".to_string(),
                    ..partition(
                        "SpanItemV3Local",
                        "20261110",
                        1.0 * GB,
                        Some("2026-12-20T00:00:00Z"),
                    )
                },
            ],
            now,
            "oneuptime",
            "oneuptime",
        );
        assert_eq!(backlog.table_count, 1);
        assert_eq!(backlog.bytes, 202.0 * GB);
        let table = &backlog.tables[0];
        assert_eq!(
            (
                table.oldest_partition_id.as_str(),
                table.newest_partition_id.as_str()
            ),
            ("20261110", "20261111")
        );
        assert_eq!(
            format_tables(&backlog, |bytes| format!("{} GB", bytes / GB)),
            "Log 202 GB, 2026-11-10 – 2026-11-11"
        );
        assert_eq!(
            retention_commands(&backlog),
            Some((
                "ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261110'".to_string(),
                "ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261110' SETTINGS max_partition_size_to_drop = 0".to_string(),
            ))
        );
    }

    #[test]
    fn a_part_written_before_its_table_had_a_ttl_is_judged_by_the_tables_longest_retention() {
        let now = at("2026-12-18T12:00:00Z");
        // The table keeps 15 days: a day's rows expire 15 days after its end.
        let kept = partition(
            "MetricItemV3Local",
            "20261201",
            GB,
            Some("2026-12-17T00:00:00Z"),
        );
        let untimed = PartitionFootprint {
            bytes_without_ttl: 3.0 * GB,
            ..partition("MetricItemV3Local", "20261101", 3.0 * GB, None)
        };
        let recent_untimed = PartitionFootprint {
            bytes_without_ttl: GB,
            ..partition("MetricItemV3Local", "20261210", GB, None)
        };
        let backlog = retention_backlog(
            &[kept, untimed, recent_untimed],
            now,
            "oneuptime",
            "oneuptime",
        );
        assert_eq!(backlog.table_count, 1);
        assert_eq!(backlog.tables[0].oldest_partition_id, "20261101");
        assert_eq!(backlog.tables[0].partitions, 1);
        // With no retention to judge an untimed part by, nothing is said.
        let alone = PartitionFootprint {
            bytes_without_ttl: 3.0 * GB,
            ..partition("SpanItemV3Local", "20261101", 3.0 * GB, None)
        };
        assert_eq!(
            retention_backlog(&[alone], now, "oneuptime", "oneuptime").table_count,
            0
        );
    }
}
