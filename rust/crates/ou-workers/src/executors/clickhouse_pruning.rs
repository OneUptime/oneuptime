//! ClickHouse's automatic pruning (`InstanceHealth:EvaluateClickhouseCapacity`, #14401),
//! which is off until a master admin turns it on. Once a disk of ClickHouse's is as full as
//! the trigger says, it deletes the oldest days of telemetry until every disk is down to the
//! target: at most [`MAX_PARTITIONS_PER_BATCH`] partitions at a time, the newest day of a
//! table never, and nothing more before ClickHouse has freed what was deleted.
//!
//! Each batch is a row of OneUptime Health > Health log: how it goes on ([`Step`]), what it
//! deleted, and how much of the fullest disk was telemetry. On Docker Compose PostgreSQL,
//! images and backups fill the same disk, and then keeping less telemetry is no way out
//! (#13128).

use ou_runtime::job_failures::one_failed;
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_admin::health_catalogue::catalogue;
use ou_admin::instance_health_log::english;
use ou_db_ch::{quote_clickhouse_string, ChParamType, ClickHouseClient, QuerySettings, Statement};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";
const MAX_PARTITIONS_PER_BATCH: usize = 25;
/// How long ClickHouse is given to free what was deleted before it is asked.
const FREED_WITHIN: ChronoDuration = ChronoDuration::minutes(10);
/// How long a run that could not go on waits.
const TRIED_AGAIN_AFTER: ChronoDuration = ChronoDuration::minutes(60);

/// The tables that hold telemetry, a partition a day: the ones pruning deletes from. Audit
/// logs, tables whose rows change and monthly summaries are not among them.
const PRUNABLE_LOCAL_TABLES: [&str; 7] = [
    "LogItemV3Local",
    "MetricItemV3Local",
    "SpanItemV3Local",
    "ExceptionItemV3Local",
    "MonitorLogV4Local",
    "ProfileItemV3Local",
    "ProfileSampleItemV3Local",
];

/// A disk that ClickHouse writes to, on one of its nodes (`system.disks`).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Disk {
    shard_num: u64,
    host: String,
    disk_name: String,
    path: String,
    free_in_bytes: u64,
    unreserved_in_bytes: u64,
    total_in_bytes: u64,
    used_in_bytes: u64,
    utilization_percent: f64,
}

/// What a day of a table takes on one disk (`system.parts`).
#[derive(Debug, Clone, Deserialize)]
struct DayOnDisk {
    #[serde(default)]
    host: String,
    #[serde(default)]
    disk_name: String,
    table: String,
    partition_id: String,
    #[serde(default, deserialize_with = "u64_from_text_or_number")]
    bytes: u64,
}

/// A day of a table that may be deleted, with what that frees on each disk.
#[derive(Debug, Clone)]
struct Candidate {
    table_name: String,
    partition_id: String,
    on_disks: Vec<(String, u64)>,
    bytes: u64,
}

/// A day of a table that a batch deletes, as the batch's row keeps it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct PlannedPartition {
    table_name: String,
    partition_id: String,
    estimated_freed_bytes: u64,
}

/// What a batch deletes, and how full the fullest disk is after it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct PruningPlan {
    partitions: Vec<PlannedPartition>,
    estimated_freed_bytes: u64,
    projected_max_utilization_percent: f64,
    target_reachable: bool,
}

fn is_prunable_local_table(table_name: &str) -> bool {
    PRUNABLE_LOCAL_TABLES.contains(&table_name)
}

/// Whether a partition holds one day: `YYYYMMDD`.
fn is_daily_partition_id(partition_id: &str) -> bool {
    partition_id.len() == 8 && partition_id.bytes().all(|byte| byte.is_ascii_digit())
}

fn disk_key(host: &str, disk_name: &str) -> String {
    format!("{host}\0{disk_name}")
}

fn percent_used(total_bytes: u64, used_bytes: u64) -> f64 {
    if total_bytes == 0 {
        return 0.0;
    }
    (used_bytes as f64 / total_bytes as f64) * 100.0
}

/// What telemetry takes on a disk, the newest day too.
fn telemetry_on(disk: &Disk, days: &[DayOnDisk]) -> u64 {
    days.iter()
        .filter(|day| day.host == disk.host && day.disk_name == disk.disk_name)
        .fold(0, |bytes, day| bytes.saturating_add(day.bytes))
}

/// The days that may be deleted, the oldest first: whole days of the tables of telemetry,
/// and of each table all but its newest, also when it no longer takes any.
fn prunable_days(days: &[DayOnDisk]) -> Vec<Candidate> {
    let days: Vec<&DayOnDisk> = days
        .iter()
        .filter(|day| {
            is_prunable_local_table(&day.table) && is_daily_partition_id(&day.partition_id)
        })
        .collect();
    let mut newest: HashMap<&str, &str> = HashMap::new();
    for day in &days {
        let partition_id = day.partition_id.as_str();
        let newest = newest.entry(day.table.as_str()).or_insert(partition_id);
        *newest = (*newest).max(partition_id);
    }
    let mut candidates: BTreeMap<(&str, &str), Candidate> = BTreeMap::new();
    for day in &days {
        if newest.get(day.table.as_str()) == Some(&day.partition_id.as_str()) {
            continue;
        }
        let candidate = candidates
            .entry((day.partition_id.as_str(), day.table.as_str()))
            .or_insert_with(|| Candidate {
                table_name: day.table.clone(),
                partition_id: day.partition_id.clone(),
                on_disks: Vec::new(),
                bytes: 0,
            });
        candidate
            .on_disks
            .push((disk_key(&day.host, &day.disk_name), day.bytes));
        candidate.bytes = candidate.bytes.saturating_add(day.bytes);
    }
    candidates.into_values().collect()
}

/// The next batch: the oldest days that relieve a disk above `target_percent`, until none is,
/// `max_partitions` at most.
fn plan_pruning(
    disks: &[Disk],
    candidates: &[Candidate],
    target_percent: f64,
    max_partitions: usize,
) -> PruningPlan {
    // Each disk's size, and what is used of it once what is planned is gone.
    let mut projected: HashMap<String, (u64, u64)> = disks
        .iter()
        .map(|disk| {
            (
                disk_key(&disk.host, &disk.disk_name),
                (disk.total_in_bytes, disk.used_in_bytes),
            )
        })
        .collect();
    let is_over = |(total, used): (u64, u64)| percent_used(total, used) > target_percent;

    let mut partitions = Vec::new();
    let mut estimated_freed_bytes = 0u64;
    for candidate in candidates {
        if partitions.len() >= max_partitions || !projected.values().copied().any(is_over) {
            break;
        }
        let relieves_one = candidate
            .on_disks
            .iter()
            .any(|(disk, _)| projected.get(disk).copied().is_some_and(is_over));
        if !relieves_one {
            continue;
        }
        for (disk, bytes) in &candidate.on_disks {
            if let Some((_, used)) = projected.get_mut(disk) {
                *used = used.saturating_sub(*bytes);
            }
        }
        estimated_freed_bytes = estimated_freed_bytes.saturating_add(candidate.bytes);
        partitions.push(PlannedPartition {
            table_name: candidate.table_name.clone(),
            partition_id: candidate.partition_id.clone(),
            estimated_freed_bytes: candidate.bytes,
        });
    }

    let projected_max_utilization_percent = projected
        .values()
        .map(|(total, used)| percent_used(*total, *used))
        .fold(0.0_f64, f64::max);
    PruningPlan {
        partitions,
        estimated_freed_bytes,
        projected_max_utilization_percent,
        target_reachable: projected_max_utilization_percent <= target_percent,
    }
}

/// The statement that deletes a day of a table, on every node of a cluster.
fn build_drop_partition_sql(
    database: &str,
    table_name: &str,
    partition_id: &str,
    cluster: Option<&str>,
) -> Result<String, String> {
    if !is_prunable_local_table(table_name) {
        return Err(format!(
            "ClickHouse table is not eligible for pruning: {table_name}"
        ));
    }
    if !is_daily_partition_id(partition_id) {
        return Err(format!(
            "Invalid ClickHouse daily partition id: {partition_id}"
        ));
    }
    let quoted = |name: &str| format!("`{}`", name.replace('`', "``"));
    let on_cluster = match cluster.map(str::trim).filter(|cluster| !cluster.is_empty()) {
        Some(cluster) => format!(" ON CLUSTER {}", quote_clickhouse_string(cluster)),
        None => String::new(),
    };
    Ok(format!(
        "ALTER TABLE {}.{}{on_cluster} DROP PARTITION ID {} SETTINGS max_partition_size_to_drop = 0",
        quoted(database),
        quoted(table_name),
        quote_clickhouse_string(partition_id)
    ))
}

fn u64_from_text_or_number<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum TextOrNumber {
        Number(u64),
        Signed(i64),
        Text(String),
    }
    Ok(match TextOrNumber::deserialize(deserializer)? {
        TextOrNumber::Number(number) => number,
        TextOrNumber::Signed(number) => u64::try_from(number).unwrap_or(0),
        TextOrNumber::Text(text) => text.trim().parse().unwrap_or(0),
    })
}

#[derive(Debug, Deserialize)]
struct DiskRow {
    #[serde(default, deserialize_with = "u64_from_text_or_number")]
    shard_num: u64,
    #[serde(default)]
    host: String,
    #[serde(default)]
    disk_name: String,
    #[serde(default)]
    path: String,
    #[serde(default, deserialize_with = "u64_from_text_or_number")]
    free_space: u64,
    #[serde(default, deserialize_with = "u64_from_text_or_number")]
    unreserved_space: u64,
    #[serde(default, deserialize_with = "u64_from_text_or_number")]
    total_space: u64,
}

impl From<DiskRow> for Disk {
    fn from(row: DiskRow) -> Self {
        let used_in_bytes = row.total_space.saturating_sub(row.free_space);
        Self {
            shard_num: row.shard_num,
            host: row.host,
            disk_name: row.disk_name,
            path: row.path,
            free_in_bytes: row.free_space,
            unreserved_in_bytes: row.unreserved_space,
            total_in_bytes: row.total_space,
            used_in_bytes,
            utilization_percent: percent_used(row.total_space, used_in_bytes),
        }
    }
}

/// The parts of what was deleted that ClickHouse still holds.
#[derive(Debug, Default, PartialEq, Deserialize)]
struct NotFreed {
    #[serde(default, deserialize_with = "u64_from_text_or_number")]
    part_count: u64,
    #[serde(default, deserialize_with = "u64_from_text_or_number")]
    bytes: u64,
}

fn read_only(max_execution_time_secs: u32) -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(max_execution_time_secs),
        ..QuerySettings::default()
    }
}

/// A system table on every node of a cluster, or on the only one.
fn on_every_node(table: &str, cluster: Option<&str>) -> String {
    match cluster {
        Some(cluster) => format!(
            "clusterAllReplicas({}, {table})",
            quote_clickhouse_string(cluster)
        ),
        None => table.to_string(),
    }
}

fn is_unknown_cluster_error(err: &str) -> bool {
    err.contains("UNKNOWN_CLUSTER")
        || err.contains("Requested cluster")
        || err.contains("There is no cluster")
}

/// ClickHouse's disks, and whether it runs the cluster of that name.
async fn read_disks(ch: &ClickHouseClient, cluster: &str) -> Result<(Vec<Disk>, bool), String> {
    let statement = |cluster: Option<&str>| {
        let shard = if cluster.is_some() { "_shard_num" } else { "1" };
        Statement::from_sql(format!(
            "SELECT {shard} AS shard_num, hostName() AS host, name AS disk_name, path, \
             free_space, unreserved_space, total_space \
             FROM {} \
             WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
             ORDER BY shard_num ASC, host ASC, disk_name ASC",
            on_every_node("system.disks", cluster)
        ))
    };
    let settings = read_only(10);
    let read = ch
        .query_statement_rows::<DiskRow>(&statement(Some(cluster)), &settings)
        .await;
    let (rows, is_clustered) = match read {
        Ok(rows) => (rows, true),
        Err(err) if is_unknown_cluster_error(&err.to_string()) => {
            let rows = ch
                .query_statement_rows::<DiskRow>(&statement(None), &settings)
                .await
                .map_err(|err| err.to_string())?;
            (rows, false)
        }
        Err(err) => return Err(err.to_string()),
    };
    Ok((rows.into_iter().map(Disk::from).collect(), is_clustered))
}

/// What each day of each table of telemetry takes on each disk.
async fn read_telemetry(
    ch: &ClickHouseClient,
    cluster: Option<&str>,
) -> Result<Vec<DayOnDisk>, String> {
    let mut statement = Statement::from_sql(format!(
        "SELECT hostName() AS host, disk_name, table, partition_id, sum(bytes_on_disk) AS bytes \
         FROM {} \
         WHERE active AND database = ",
        on_every_node("system.parts", cluster)
    ));
    statement.push_param(ChParamType::String, ch.database());
    statement.push_sql(" AND table IN ");
    statement.push_text_in_list(&PRUNABLE_LOCAL_TABLES.map(str::to_string), false);
    statement.push_sql(
        " GROUP BY host, disk_name, table, partition_id ORDER BY partition_id ASC, table ASC",
    );
    ch.query_statement_rows::<DayOnDisk>(&statement, &read_only(15))
        .await
        .map_err(|err| err.to_string())
}

/// What ClickHouse still holds of `days`, each a table and its partition, which were deleted.
async fn read_not_freed(
    ch: &ClickHouseClient,
    cluster: Option<&str>,
    days: &[(String, String)],
) -> Result<NotFreed, String> {
    let mut statement = Statement::from_sql(format!(
        "SELECT count() AS part_count, coalesce(sum(bytes_on_disk), 0) AS bytes \
         FROM {} \
         WHERE active = 0 AND database = ",
        on_every_node("system.parts", cluster)
    ));
    statement.push_param(ChParamType::String, ch.database());
    statement.push_sql(" AND (table, partition_id) IN (");
    let mut asked = HashSet::new();
    for (table, day) in days {
        // They come from the row in PostgreSQL.
        if !is_prunable_local_table(table) || !is_daily_partition_id(day) {
            return Err(format!("Not a day of telemetry: {table} {day}"));
        }
        if !asked.insert((table, day)) {
            continue;
        }
        statement.push_sql(if asked.len() == 1 { "(" } else { ", (" });
        statement.push_param(ChParamType::String, table);
        statement.push_sql(", ");
        statement.push_param(ChParamType::String, day);
        statement.push_sql(")");
    }
    statement.push_sql(")");
    let rows = ch
        .query_statement_rows::<NotFreed>(&statement, &read_only(10))
        .await
        .map_err(|err| err.to_string())?;
    Ok(rows.into_iter().next().unwrap_or_default())
}

/// How a batch goes on, as its row of the Health log says it: `CLICKHOUSE_PRUNING_LOG_WORDS`,
/// with ClickHouse's own words where it answered with an error.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step<'a> {
    Deleting,
    Deleted,
    /// ClickHouse answered a deletion with an error: whether that day is gone is not known.
    Refused(&'a str),
    /// The process stopped before it wrote down what it deleted.
    Interrupted,
    NotFreedYet,
    NotChecked,
    /// Pruning was turned off while ClickHouse frees what is deleted.
    TurnedOffMidway,
    AtTarget,
    AboveTarget,
    NothingLeft,
    NotRead(&'a str),
    TurnedOff,
}

impl Step<'_> {
    /// The row's status (`InstanceHealthLogStatus`), and its sentence's name in the catalogue.
    fn status_and_word(self) -> (&'static str, &'static str) {
        match self {
            Self::Deleting => ("Running", "clickhousePruningLog.deleting"),
            Self::Deleted => ("WaitingForReclaim", "clickhousePruningLog.deleted"),
            Self::Refused(_) => ("WaitingForReclaim", "clickhousePruningLog.refused"),
            Self::Interrupted => ("WaitingForReclaim", "clickhousePruningLog.interrupted"),
            Self::NotFreedYet => ("WaitingForReclaim", "clickhousePruningLog.notFreedYet"),
            Self::NotChecked => ("WaitingForReclaim", "clickhousePruningLog.notChecked"),
            Self::TurnedOffMidway => ("WaitingForReclaim", "clickhousePruningLog.turnedOff"),
            Self::AtTarget => ("Succeeded", "clickhousePruningLog.atTarget"),
            Self::AboveTarget => ("Partial", "clickhousePruningLog.aboveTarget"),
            Self::NothingLeft => ("TargetUnreachable", "clickhousePruningLog.nothingLeft"),
            Self::NotRead(_) => ("Failed", "clickhousePruningLog.notRead"),
            Self::TurnedOff => ("Resolved", "clickhousePruningLog.turnedOff"),
        }
    }

    /// Whether the batch is over with it.
    fn is_over(self) -> bool {
        !matches!(self.status_and_word().0, "Running" | "WaitingForReclaim")
    }

    /// Its sentence and the values that fill it, as the row keeps them.
    fn words(self) -> (&'static str, Map<String, Value>) {
        let mut values = Map::new();
        if let Self::Refused(error) | Self::NotRead(error) = self {
            values.insert("error".to_string(), json!(error));
        }
        (catalogue().word(self.status_and_word().1), values)
    }
}

/// What a row holds beside its step.
#[derive(Debug, Default)]
struct Details {
    next_check_at: Option<DateTime<Utc>>,
    capacity_before: Option<f64>,
    capacity_after: Option<f64>,
    estimated_freed_bytes: Option<i64>,
    metadata: Option<Value>,
}

/// The newest row about pruning, which this run goes on from.
struct LatestRow {
    id: Uuid,
    status: String,
    next_check_at: Option<DateTime<Utc>>,
    metadata: Value,
}

/// The Health log's rows about pruning, each with the trigger and the target of its time.
struct PruningLog<'a> {
    pool: &'a PgPool,
    now: DateTime<Utc>,
    threshold: i32,
    target: i32,
}

impl PruningLog<'_> {
    async fn latest(&self) -> Result<Option<LatestRow>, HandlerError> {
        let row = sqlx::query(
            r#"SELECT "_id", "status", "nextCheckAt", "metadata"
               FROM "InstanceHealthLog"
               WHERE "deletedAt" IS NULL AND "eventType" = 'ClickHouseDataPruning'
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .fetch_optional(self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let metadata: Option<Value> = row.try_get("metadata").map_err(failed)?;
        Ok(Some(LatestRow {
            id: row.try_get("_id").map_err(failed)?,
            status: row.try_get("status").map_err(failed)?,
            next_check_at: row.try_get("nextCheckAt").map_err(failed)?,
            metadata: metadata.unwrap_or_else(|| json!({})),
        }))
    }

    async fn add(&self, step: Step<'_>, details: Details) -> Result<Uuid, HandlerError> {
        let id = Uuid::now_v7();
        let (template, values) = step.words();
        sqlx::query(
            r#"INSERT INTO "InstanceHealthLog"
               ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message",
                "messageTemplate", "messageValues", "completedAt", "nextCheckAt",
                "capacityBeforePercent", "capacityAfterPercent", "thresholdPercent",
                "targetPercent", "estimatedFreedBytes", "metadata", "createdByActorType")
               VALUES ($1, $2, $2, 1, 'ClickHouseDataPruning', $3, $4, $5, $6, $7, $8,
                       $9::float8::numeric, $10::float8::numeric, $11, $12, $13, $14, 'System')"#,
        )
        .bind(id)
        .bind(self.now)
        .bind(step.status_and_word().0)
        .bind(english(template, &values))
        .bind(template)
        .bind(Value::Object(values))
        .bind(step.is_over().then_some(self.now))
        .bind(details.next_check_at)
        .bind(details.capacity_before)
        .bind(details.capacity_after)
        .bind(self.threshold)
        .bind(self.target)
        .bind(details.estimated_freed_bytes)
        .bind(details.metadata.unwrap_or_else(|| json!({})))
        .execute(self.pool)
        .await
        .map_err(failed)?;
        Ok(id)
    }

    /// The row's next step: what `details` leaves out of the capacity and the metadata stays.
    async fn update(
        &self,
        id: Uuid,
        at: DateTime<Utc>,
        step: Step<'_>,
        details: Details,
    ) -> Result<(), HandlerError> {
        let (template, values) = step.words();
        sqlx::query(
            r#"UPDATE "InstanceHealthLog"
               SET "status" = $2, "message" = $3, "messageTemplate" = $4, "messageValues" = $5,
                   "completedAt" = $6, "nextCheckAt" = $7,
                   "capacityAfterPercent" = COALESCE($8::float8::numeric, "capacityAfterPercent"),
                   "metadata" = COALESCE($9, "metadata"),
                   "updatedAt" = $10
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(step.status_and_word().0)
        .bind(english(template, &values))
        .bind(template)
        .bind(Value::Object(values))
        .bind(step.is_over().then_some(at))
        .bind(details.next_check_at)
        .bind(details.capacity_after)
        .bind(details.metadata)
        .bind(at)
        .execute(self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }
}

/// `metadata` with `additions` put into it.
fn with(metadata: &Value, additions: Value) -> Value {
    let mut metadata = metadata.as_object().cloned().unwrap_or_default();
    if let Value::Object(additions) = additions {
        metadata.extend(additions);
    }
    Value::Object(metadata)
}

/// The days a row says were deleted, or were about to be when the process stopped: each a
/// table and its partition.
fn deleted_days(metadata: &Value) -> Vec<(String, String)> {
    let listed = |key: &str| {
        let partitions = metadata.get(key).and_then(Value::as_array);
        partitions
            .into_iter()
            .flatten()
            .filter_map(|partition| {
                let text = |key: &str| partition.get(key).and_then(Value::as_str);
                Some((
                    text("tableName")?.to_string(),
                    text("partitionId")?.to_string(),
                ))
            })
            .collect::<Vec<_>>()
    };
    let mut days = listed("droppedPartitions");
    days.extend(listed("unconfirmedPartitions"));
    if days.is_empty() {
        days = listed("partitions");
    }
    days
}

/// A run of the job: ClickHouse, its cluster if it is one, and how full its fullest disk is.
struct PruningRun<'a> {
    ch: &'a ClickHouseClient,
    cluster: Option<&'a str>,
    log: PruningLog<'a>,
    used_percent: f64,
}

/// Goes on with the last batch, or begins one when a disk is as full as the trigger says.
/// Counts the partitions deleted.
///
/// # Errors
///
/// When PostgreSQL does not answer. What ClickHouse refuses is written to the Health log.
pub(super) async fn evaluate_clickhouse_pruning(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    // The primary's disks and partitions are the ones it frees (#14692).
    let ch = &ch.reading_from_primary();
    let settings: Option<(Option<bool>, Option<i32>, Option<i32>)> = sqlx::query_as(
        r#"SELECT "clickhouseDataPruningEnabled", "clickhouseDataPruningThresholdPercent",
                  "clickhouseDataPruningTargetPercent"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;
    let (enabled, threshold, target) = settings.unwrap_or_default();
    let enabled = enabled.unwrap_or(false);
    let log = PruningLog {
        pool: &deps.pool,
        now: Utc::now(),
        threshold: threshold.unwrap_or(90),
        target: target.unwrap_or(80),
    };
    let latest = log.latest().await?;
    if !enabled {
        match latest.as_ref().map(|latest| latest.status.as_str()) {
            // What is deleted already is still followed until ClickHouse has freed it.
            Some("Running" | "WaitingForReclaim") => {}
            Some("Partial") => {
                log.add(Step::TurnedOff, turned_off()).await?;
                return Ok(0);
            }
            _ => return Ok(0),
        }
    }

    let cluster = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());
    let (disks, is_clustered) = match read_disks(ch, &cluster).await {
        Ok(read) => read,
        Err(err) => {
            tracing::error!(error = %err, "ClickHouse's pruning could not read ClickHouse's disks");
            one_failed("steps", &err);
            return Ok(0);
        }
    };
    let Some(fullest) = disks
        .iter()
        .max_by(|a, b| a.utilization_percent.total_cmp(&b.utilization_percent))
    else {
        return Ok(0);
    };
    let run = PruningRun {
        ch,
        cluster: is_clustered.then_some(cluster.as_str()),
        log,
        used_percent: fullest.utilization_percent,
    };
    let Some(goes_on) = run.follow_up(latest.as_ref(), enabled).await? else {
        return Ok(0);
    };
    if !enabled || (!goes_on && run.used_percent < f64::from(run.log.threshold)) {
        return Ok(0);
    }
    if run.log.target >= run.log.threshold {
        tracing::error!(
            threshold = run.log.threshold,
            target = run.log.target,
            "ClickHouse's pruning deletes nothing: its target must be below its trigger"
        );
        return Ok(0);
    }
    run.begin(&disks, fullest, deadline).await
}

/// What the row of a pruning that was turned off keeps.
fn turned_off() -> Details {
    Details {
        metadata: Some(json!({ "resolutionReason": "PruningDisabled" })),
        ..Details::default()
    }
}

impl PruningRun<'_> {
    fn is_at_target(&self) -> bool {
        self.used_percent <= f64::from(self.log.target)
    }

    /// Goes on with the last batch. `None` while nothing more may be deleted; else whether
    /// deleting goes on down to the target, below the trigger too.
    async fn follow_up(
        &self,
        latest: Option<&LatestRow>,
        enabled: bool,
    ) -> Result<Option<bool>, HandlerError> {
        let now = self.log.now;
        let Some(latest) = latest else {
            return Ok(Some(false));
        };
        let waits = latest.next_check_at.is_some_and(|at| at > now);
        match latest.status.as_str() {
            "Partial" if self.is_at_target() => {
                self.settle(latest.id, Step::AtTarget).await?;
                Ok(None)
            }
            "Partial" => Ok(Some(true)),
            "TargetUnreachable" | "Failed" if waits => Ok(None),
            "Running" => {
                let mut noted = json!({ "recoveredInterruptedBatchAt": now.to_rfc3339() });
                if !enabled {
                    noted = with(&noted, json!({ "cancelAfterReclaim": true }));
                }
                self.wait(
                    latest,
                    Step::Interrupted,
                    now + FREED_WITHIN,
                    with(&latest.metadata, noted),
                )
                .await
            }
            "WaitingForReclaim" => self.check_freed(latest, enabled, waits).await,
            _ => Ok(Some(false)),
        }
    }

    /// Whether ClickHouse has freed what the last batch deleted.
    async fn check_freed(
        &self,
        latest: &LatestRow,
        enabled: bool,
        waits: bool,
    ) -> Result<Option<bool>, HandlerError> {
        let now = self.log.now;
        let is_cancelled = latest
            .metadata
            .get("cancelAfterReclaim")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut metadata = latest.metadata.clone();
        if !enabled && !is_cancelled {
            metadata = with(&metadata, json!({ "cancelAfterReclaim": true }));
            let details = Details {
                next_check_at: latest.next_check_at,
                metadata: Some(metadata.clone()),
                ..Details::default()
            };
            self.log
                .update(latest.id, now, Step::TurnedOffMidway, details)
                .await?;
        }
        if waits {
            return Ok(None);
        }

        let deleted = deleted_days(&metadata);
        let not_freed = if deleted.is_empty() {
            Err("The row does not say what was deleted".to_string())
        } else {
            read_not_freed(self.ch, self.cluster, &deleted).await
        };
        match not_freed {
            Err(err) => {
                tracing::error!(error = %err, "ClickHouse's pruning could not check what ClickHouse has freed");
                one_failed("steps", &err);
                let noted = json!({
                    "reclaimReconciliationError": err,
                    "reclaimCheckedAt": now.to_rfc3339(),
                });
                let next = now + TRIED_AGAIN_AFTER;
                return self
                    .wait(latest, Step::NotChecked, next, with(&metadata, noted))
                    .await;
            }
            Ok(left) if left != NotFreed::default() => {
                let noted = json!({
                    "remainingInactivePartCount": left.part_count,
                    "remainingInactiveBytes": left.bytes,
                    "reclaimCheckedAt": now.to_rfc3339(),
                });
                let next = now + FREED_WITHIN;
                return self
                    .wait(latest, Step::NotFreedYet, next, with(&metadata, noted))
                    .await;
            }
            Ok(_) => {}
        }

        if self.is_at_target() {
            self.settle(latest.id, Step::AtTarget).await?;
            return Ok(None);
        }
        self.settle(latest.id, Step::AboveTarget).await?;
        if is_cancelled || !enabled {
            let details = Details {
                capacity_after: Some(self.used_percent),
                ..turned_off()
            };
            self.log.add(Step::TurnedOff, details).await?;
            return Ok(None);
        }
        Ok(Some(true))
    }

    /// The batch waits: nothing more is deleted before `next_check_at`.
    async fn wait(
        &self,
        latest: &LatestRow,
        step: Step<'_>,
        next_check_at: DateTime<Utc>,
        metadata: Value,
    ) -> Result<Option<bool>, HandlerError> {
        let details = Details {
            next_check_at: Some(next_check_at),
            metadata: Some(metadata),
            ..Details::default()
        };
        self.log
            .update(latest.id, self.log.now, step, details)
            .await?;
        Ok(None)
    }

    /// The batch is over, with the fullest disk as full as it is now.
    async fn settle(&self, id: Uuid, step: Step<'_>) -> Result<(), HandlerError> {
        let details = Details {
            capacity_after: Some(self.used_percent),
            ..Details::default()
        };
        self.log.update(id, self.log.now, step, details).await
    }

    /// Plans a batch and deletes it.
    async fn begin(
        &self,
        disks: &[Disk],
        fullest: &Disk,
        deadline: &JobDeadline,
    ) -> Result<u64, HandlerError> {
        let ended = |metadata: Value| Details {
            next_check_at: Some(self.log.now + TRIED_AGAIN_AFTER),
            capacity_before: Some(self.used_percent),
            metadata: Some(metadata),
            ..Details::default()
        };
        let days = match read_telemetry(self.ch, self.cluster).await {
            Ok(days) => days,
            Err(err) => {
                tracing::error!(error = %err, "ClickHouse's pruning could not read what telemetry takes");
                one_failed("steps", &err);
                let metadata = json!({ "error": err, "worstDisk": fullest });
                self.log.add(Step::NotRead(&err), ended(metadata)).await?;
                return Ok(0);
            }
        };
        let telemetry = telemetry_on(fullest, &days);
        let candidates = prunable_days(&days);
        let plan = plan_pruning(
            disks,
            &candidates,
            f64::from(self.log.target),
            MAX_PARTITIONS_PER_BATCH,
        );
        if plan.partitions.is_empty() {
            let metadata = json!({
                "candidateCount": candidates.len(),
                "worstDisk": fullest,
                "telemetryInBytes": telemetry,
                "plan": plan,
            });
            self.log.add(Step::NothingLeft, ended(metadata)).await?;
            return Ok(0);
        }

        let metadata = json!({
            "maxPartitionsPerBatch": MAX_PARTITIONS_PER_BATCH,
            "targetReachableInBatch": plan.target_reachable,
            "projectedMaxUtilizationPercent": plan.projected_max_utilization_percent,
            "worstDisk": fullest,
            "telemetryInBytes": telemetry,
            "partitions": plan.partitions,
        });
        let details = Details {
            capacity_before: Some(self.used_percent),
            estimated_freed_bytes: Some(
                i64::try_from(plan.estimated_freed_bytes).unwrap_or(i64::MAX),
            ),
            metadata: Some(metadata.clone()),
            ..Details::default()
        };
        let row = self.log.add(Step::Deleting, details).await?;
        self.delete(row, plan.partitions, &metadata, deadline).await
    }

    /// Deletes a batch, day by day, until ClickHouse refuses one or the job's time is over.
    async fn delete(
        &self,
        row: Uuid,
        partitions: Vec<PlannedPartition>,
        metadata: &Value,
        deadline: &JobDeadline,
    ) -> Result<u64, HandlerError> {
        let mut dropped: Vec<PlannedPartition> = Vec::new();
        let mut refused: Option<(PlannedPartition, String)> = None;
        for partition in partitions {
            if deadline.has_passed() {
                break;
            }
            let answer = match build_drop_partition_sql(
                self.ch.database(),
                &partition.table_name,
                &partition.partition_id,
                self.cluster,
            ) {
                Ok(sql) => self.ch.execute(&sql).await.map_err(|err| err.to_string()),
                Err(err) => Err(err),
            };
            if let Err(err) = answer {
                refused = Some((partition, err));
                break;
            }
            dropped.push(partition);
        }

        let finished_at = Utc::now();
        let count = u64::try_from(dropped.len()).unwrap_or(0);
        let mut noted = json!({
            "droppedPartitionCount": count,
            "droppedPartitions": dropped,
        });
        let (step, waits) = match &refused {
            None => (Step::Deleted, FREED_WITHIN),
            Some((partition, err)) => {
                tracing::error!(error = %err, dropped = count, "ClickHouse refused to delete a day of telemetry");
                one_failed("steps", &err);
                noted = with(
                    &noted,
                    json!({
                        "error": err,
                        "unconfirmedPartitionCount": 1,
                        "unconfirmedPartitions": [partition],
                    }),
                );
                let waits = if count == 0 {
                    TRIED_AGAIN_AFTER
                } else {
                    FREED_WITHIN
                };
                (Step::Refused(err), waits)
            }
        };
        let details = Details {
            next_check_at: Some(finished_at + waits),
            metadata: Some(with(metadata, noted)),
            ..Details::default()
        };
        self.log.update(row, finished_at, step, details).await?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests;
