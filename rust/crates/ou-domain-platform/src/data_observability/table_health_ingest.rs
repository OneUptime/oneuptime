//! What a collection of a store's tables means, written down (Node's `TableHealthIngest.ts` and
//! `CollectedLineage.ts` at `9d77202ce4e`).
//!
//! A collection is a list of the store's tables as the engine's catalog describes them now. This
//! compares it with what the last one left behind and writes:
//!
//! - one `DataAsset` per table: found ones created, known ones updated only when something they
//!   show moved, missing ones marked dropped - but only from a complete collection, since a list
//!   cut at its limit proves nothing about the tables past it: those are noted as left out. That
//!   the others were read too is the store's `tableHealthCollectedAt` ([`last_collected`]);
//! - the table's timeline (`DataAssetFeed`): found, dropped, restored, and every column added,
//!   removed, renamed, retyped or made nullable;
//! - one metric row per table and measure (row count, size, seconds since the last change,
//!   schema changes, how overdue it is, how its rows moved) in ClickHouse, under the store;
//! - the lineage its database shows: views over their tables;
//! - the new columns whose names say they hold personal data, for Data Security.
//!
//! When a table last changed: MySQL says it, by the database's own clock. PostgreSQL keeps only
//! counters of the rows inserted, updated and deleted: when they move between two collections,
//! the table changed in between, and the collection's time is written - late by at most one
//! interval, never early. Each change also teaches the table's usual update interval, a running
//! average, which a freshness check compares to.
//!
//! The metrics are written before the known tables are: the next collection compares with what is
//! written of a table, so a change that was noted first would never be told. What ClickHouse does
//! not take of it is kept with the table ([`owed_changes`]).
//!
//! [`last_collected`]: ou_db_pg::last_collected

mod lineage;
mod owed_changes;

use lineage::*;
pub use lineage::{format_database_endpoint, record_failure};
use owed_changes::OwedChanges;

use crate::data_observability::asset_facts::{
    apply_row_count_tolerance, data_asset_freshness, data_asset_late_at, data_table_key,
    diff_data_asset_columns, does_kind_hold_rows, is_billed_as_watched_table,
    is_breaking_column_change, metric, read_data_asset_columns, track_data_asset_reads,
    ColumnChange, ColumnChangeKind, DataAssetColumn, Freshness, ReadState,
    DATA_OBSERVABILITY_METRICS, ROW_COUNT_CHANGE_MIN_ROWS,
};
use crate::data_observability::check_ingest::{next_collection_time, IngestStore};
use crate::data_observability::engines::UnwatchedTable;
use crate::data_observability::lineage::columns::{
    mappings_json, merge_column_mappings, read_column_mappings, ColumnMapping,
};
use crate::data_observability::metric_rows::{
    build_metric_row, write_metric_rows, MetricRowsWriter, MetricValue, METRIC_ROWS_PER_INSERT,
};
use crate::data_observability::own_reads::OwnReads;
use crate::data_observability::personal_data_columns::{
    find_new_personal_data_columns, merge_new_personal_data_columns, NewPersonalDataColumn,
};
use crate::data_observability::skipped_tables::{SkippedTableRead, SkippedTables};
use crate::data_observability::spend_ingest::record_warehouse_spend;
use crate::data_observability::table_health::{
    CollectedLineageEdge, CollectedTable, TableHealthSnapshot, TableHealthTarget,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::last_collected::{last_collected_of_row_sql, LEFT_OUT};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Most timeline entries one table gets from one collection; the rest are summed up.
pub const MAX_COLUMN_FEED_ITEMS_PER_TABLE: usize = 20;
/// How much a new interval moves the learned one.
const INTERVAL_LEARNING_RATE: f64 = 0.3;
/// What the store's message column holds.
const MAX_MESSAGE_LENGTH: usize = 500;
/// What the asset's store name column holds.
const MAX_STORE_NAME_LENGTH: usize = 100;
/// How often a store's tables are collected.
pub const TABLE_HEALTH_COLLECTION_INTERVAL_IN_MINUTES: i64 = 5;
/// How soon a collection that failed is tried again.
pub const FAILED_COLLECTION_RETRY_IN_MINUTES: i64 = 15;

/// What a store says after a collection whose metrics ClickHouse did not take.
const METRICS_NOT_TAKEN: &str = "OneUptime could not store the metrics of this collection, so no alert has seen it yet. What changed in the tables is told to their alerts with the next collection.";

/// `TableHealthStatus.Collected`.
pub const TABLE_HEALTH_COLLECTED: &str = "Collected";
/// `TableHealthStatus.Failed`.
pub const TABLE_HEALTH_FAILED: &str = "Failed";

/// How precisely a query edge's last sighting is kept.
pub const QUERY_EDGE_SEEN_PRECISION_IN_SECONDS: i64 = 60 * 60;
/// How precisely a view edge's last sighting is kept.
pub const VIEW_EDGE_SEEN_PRECISION_IN_SECONDS: i64 = 24 * 60 * 60;

const GREEN_500: &str = "#22c55e";
const RED_500: &str = "#ef4444";
const YELLOW_500: &str = "#ffbf53";
const BLUE_500: &str = "#3b82f6";

/// What one collection wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TableHealthIngestResult {
    /// Tables found.
    pub created: usize,
    /// Tables whose row moved.
    pub updated: usize,
    /// Tables gone.
    pub dropped: usize,
    /// Tables back.
    pub restored: usize,
    /// Tables still in the database that are no longer watched and were forgotten (`#12552`).
    pub forgotten: usize,
    /// Column changes.
    pub schema_changes: usize,
    /// Metric rows written.
    pub metric_rows: usize,
}

/// A table as the collection before left it.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviousAssetState {
    /// The asset.
    pub id: Uuid,
    /// Its columns; none when they were not known.
    pub columns: Option<Vec<DataAssetColumn>>,
    /// Its rows.
    pub row_count: Option<u64>,
    /// Its size.
    pub size_in_bytes: Option<u64>,
    /// When it last changed.
    pub last_changed_at: Option<DateTime<Utc>>,
    /// Its learned update interval.
    pub update_interval_in_seconds: Option<i64>,
    /// Its write counter, as kept.
    pub write_count: Option<u64>,
    /// Whether it was dropped.
    pub is_dropped: bool,
    /// Whether its database has read it since it is watched.
    pub is_judged: bool,
    /// Whether the collection before left it out.
    pub is_left_out: bool,
    /// When it was last read.
    pub reads: ReadState,
    /// A change this small counts as none.
    pub row_count_change_tolerance_percent: Option<i64>,
    /// A Dataverse table's entity set name.
    pub entity_set_name: Option<String>,
    /// What changed in it and was not told yet.
    owed: OwedChanges,
}

/// What a collection does to one known table.
#[derive(Debug, Clone, PartialEq)]
pub struct AssetPlan {
    /// When it last changed.
    pub last_changed_at: Option<DateTime<Utc>>,
    /// Its update interval.
    pub update_interval_in_seconds: Option<i64>,
    /// Its reads.
    pub reads: ReadState,
    /// Its columns, when read.
    pub columns: Option<Vec<DataAssetColumn>>,
    /// How its columns changed.
    pub column_changes: Vec<ColumnChange>,
    /// What the next collection compares with.
    pub collection_state: Value,
    /// Whether it was dropped and is back.
    pub is_restored: bool,
    /// The entity set name to write.
    pub entity_set_name: Option<String>,
    /// Whether this collection left it out: it names the table and read nothing of it.
    pub is_left_out: bool,
    /// Whether its row must be written.
    pub needs_write: bool,
}

fn stored_count(state: Option<&Value>, key: &str) -> Option<u64> {
    let value = state?.get(key)?.as_f64()?;
    (value.is_finite() && value >= 0.0).then_some(value as u64)
}

fn seconds(value: u64) -> Duration {
    Duration::seconds(i64::try_from(value).unwrap_or(i64::MAX / 1000))
}

/// `detectChangeTime`: when the table last changed, as this collection can tell.
pub fn detect_change_time(
    previous: Option<&PreviousAssetState>,
    table: &CollectedTable,
    collected_at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    // The table's own column says when its data changed: not read this time, the last stands.
    if table.is_change_time_from_data {
        return match table.seconds_since_change {
            Some(since) => Some(collected_at - seconds(since)),
            None => previous.and_then(|p| p.last_changed_at),
        };
    }
    let counter_moved = match (previous, table.write_count) {
        (Some(previous), Some(count)) => previous.write_count.is_some_and(|known| count > known),
        _ => false,
    };
    let counter_went_down = match (previous, table.write_count) {
        (Some(previous), Some(count)) => previous.write_count.is_some_and(|known| count < known),
        _ => false,
    };
    if let Some(since) = table.seconds_since_change {
        let change_at = collected_at - seconds(since);
        // A time that only inserts move misses an update: a counter that moved while the time
        // stood still (within one second, allowing for integer-second rounding of `since`) says
        // the table changed since the last collection.
        if counter_moved
            && previous
                .and_then(|p| p.last_changed_at)
                .is_some_and(|last| (change_at - last).num_milliseconds() < 1000)
        {
            return Some(collected_at);
        }
        return Some(change_at);
    }
    let previous = previous?;
    if counter_moved {
        return Some(collected_at);
    }
    if !counter_went_down {
        if let (Some(rows), Some(known)) = (table.estimated_rows, previous.row_count) {
            if rows != known {
                return Some(collected_at);
            }
        }
    }
    // An engine with no write counter: its bytes moved.
    if table.write_count.is_none() {
        if let (Some(size), Some(known)) = (table.size_in_bytes, previous.size_in_bytes) {
            if size != known {
                return Some(collected_at);
            }
        }
    }
    None
}

/// `learnUpdateInterval`: a running average of the time between changes.
pub fn learn_update_interval(
    previous_interval_in_seconds: Option<i64>,
    previous_change_at: Option<DateTime<Utc>>,
    change_at: DateTime<Utc>,
) -> Option<i64> {
    let Some(previous_change_at) = previous_change_at else {
        return previous_interval_in_seconds;
    };
    let seconds = (change_at - previous_change_at).num_milliseconds() as f64 / 1000.0;
    // A clock's jitter, not a change.
    if seconds < 1.0 {
        return previous_interval_in_seconds;
    }
    let Some(previous) = previous_interval_in_seconds else {
        return Some(seconds.round() as i64);
    };
    Some(
        ((previous as f64) * (1.0 - INTERVAL_LEARNING_RATE) + seconds * INTERVAL_LEARNING_RATE)
            .round()
            .max(1.0) as i64,
    )
}

/// `planAssetUpdate`.
pub fn plan_asset_update(
    previous: Option<&PreviousAssetState>,
    table: &CollectedTable,
    collected_at: DateTime<Utc>,
    seconds_since_stats_reset: Option<u64>,
    own_reads: &OwnReads,
    is_left_out: bool,
) -> AssetPlan {
    let change_at = detect_change_time(previous, table, collected_at);
    let previous_change_at = previous.and_then(|p| p.last_changed_at);
    let mut last_changed_at = previous_change_at;
    let mut update_interval = previous.and_then(|p| p.update_interval_in_seconds);
    if let Some(change_at) = change_at {
        if previous_change_at.is_none_or(|known| change_at > known) {
            // A second's difference is the engine rounding the same change, not a new one.
            let is_new_change = previous_change_at
                .is_none_or(|known| (change_at - known).num_milliseconds() >= 1000);
            if is_new_change {
                update_interval =
                    learn_update_interval(update_interval, previous_change_at, change_at);
                last_changed_at = Some(change_at);
            }
        }
    }
    let column_changes = match (previous.and_then(|p| p.columns.as_ref()), &table.columns) {
        (Some(before), Some(after)) => diff_data_asset_columns(before, after),
        _ => Vec::new(),
    };
    let (reads, reads_changed) = track_data_asset_reads(
        previous.map(|p| p.reads),
        table.read_count,
        table.seconds_since_read,
        seconds_since_stats_reset,
        own_reads,
        collected_at,
    );
    let columns_known = table.columns.is_some()
        || (table.columns_not_read && previous.is_some_and(|p| p.columns.is_some()));
    let mut collection_state = json!({
        // A counter that went down was reset: the next collection compares with the new value.
        "writeCount": table.write_count,
        "readCount": reads.read_count,
        "columnsKnown": columns_known,
    });
    if let (true, Some(state)) = (is_left_out, collection_state.as_object_mut()) {
        state.insert(LEFT_OUT.to_string(), json!(true));
    }
    let is_restored = previous.is_some_and(|p| p.is_dropped);
    let entity_set_name = table
        .entity_set_name
        .clone()
        .filter(|name| !name.is_empty())
        .filter(|name| previous.and_then(|p| p.entity_set_name.as_deref()) != Some(name.as_str()));
    let needs_write = match previous {
        None => true,
        Some(previous) => {
            // Of a database watched again, a table in which nothing moved is judged again too.
            !previous.is_judged
                || is_left_out != previous.is_left_out
                || is_restored
                || entity_set_name.is_some()
                || !column_changes.is_empty()
                || (table.columns.is_some() && previous.columns.is_none())
                || table.estimated_rows != previous.row_count
                || table.size_in_bytes != previous.size_in_bytes
                || last_changed_at != previous_change_at
                || update_interval != previous.update_interval_in_seconds
                || table.write_count != previous.write_count
                || reads_changed
        }
    };
    AssetPlan {
        last_changed_at,
        update_interval_in_seconds: update_interval,
        reads,
        columns: table.columns.clone(),
        column_changes,
        collection_state,
        is_restored,
        entity_set_name,
        is_left_out,
        needs_write,
    }
}

/// `getTableMetricValues`: the metric values one table's collection gives, absent ones left
/// out - absent is never zero.
pub fn table_metric_values(
    table: &CollectedTable,
    plan: &AssetPlan,
    collected_at: DateTime<Utc>,
    previous_row_count: Option<u64>,
    row_count_change_tolerance_percent: Option<i64>,
) -> Vec<(&'static str, f64)> {
    let mut values = Vec::new();
    let holds_rows = does_kind_hold_rows(&table.kind);
    if holds_rows {
        if let Some(rows) = table.estimated_rows {
            values.push((metric::ROW_COUNT, rows as f64));
        }
        if let Some(size) = table.size_in_bytes {
            values.push((metric::SIZE, size as f64));
        }
        if let Some(changed) = plan.last_changed_at {
            values.push((
                metric::SECONDS_SINCE_CHANGE,
                (((collected_at - changed).num_milliseconds() as f64) / 1000.0)
                    .round()
                    .max(0.0),
            ));
        }
    }
    values.push((metric::SCHEMA_CHANGES, plan.column_changes.len() as f64));
    values.push((
        metric::BREAKING_SCHEMA_CHANGES,
        if table.columns_are_inferred {
            0.0
        } else {
            plan.column_changes
                .iter()
                .filter(|change| is_breaking_column_change(change))
                .count() as f64
        },
    ));
    if holds_rows {
        let (freshness, overdue) = data_asset_freshness(
            &table.kind,
            Some(collected_at),
            plan.last_changed_at,
            plan.update_interval_in_seconds,
            collected_at,
        );
        // Only once the table's rhythm is learned: before that, late is unknown, not 0.
        if matches!(freshness, Freshness::Fresh | Freshness::Late) {
            values.push((metric::OVERDUE_SECONDS, overdue as f64));
        }
    }
    if let (true, Some(rows), Some(previous)) =
        (holds_rows, table.estimated_rows, previous_row_count)
    {
        if previous >= ROW_COUNT_CHANGE_MIN_ROWS {
            let change =
                (((rows as f64 - previous as f64) / previous as f64) * 10000.0).round() / 100.0;
            values.push((
                metric::ROW_COUNT_CHANGE_PERCENT,
                apply_row_count_tolerance(change, row_count_change_tolerance_percent),
            ));
        }
    }
    values
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// How many more tables a project may watch (`WatchedTableLimit.getRoomForNewTables`).
#[async_trait::async_trait]
pub trait WatchedTableRoom: Send + Sync + std::fmt::Debug {
    /// The tables `project_id` may add; none for no limit.
    async fn room_for_new_tables(&self, project_id: Uuid) -> Option<u64>;
}

/// No limit: watched tables are not charged for (`WatchedTableLimit.isCharging` false).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoWatchedTableLimit;

#[async_trait::async_trait]
impl WatchedTableRoom for NoWatchedTableLimit {
    async fn room_for_new_tables(&self, _project_id: Uuid) -> Option<u64> {
        None
    }
}

/// Where a collection's writes go.
#[derive(Debug, Clone, Copy)]
pub struct IngestContext<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Where metric rows go.
    pub writer: &'a dyn MetricRowsWriter,
    /// How many more tables a project may watch.
    pub watched_tables: &'a dyn WatchedTableRoom,
}

struct ExistingAsset {
    key: String,
    previous: PreviousAssetState,
}

async fn read_existing_assets(
    pool: &PgPool,
    store: &IngestStore,
) -> Result<Vec<ExistingAsset>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "assetKey", "columns", "rowCount", "rowCountChangeTolerancePercent",
                  "sizeInBytes", "lastChangedAt", "updateIntervalInSeconds", "collectionState",
                  "isDropped", "lastReadAt", "unreadSince", "entitySetName",
                  "lastCollectedAt" IS NOT NULL AS "isJudged"
           FROM "DataAsset"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store.project_id)
    .bind(store.id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let state: Option<Value> = row.try_get("collectionState")?;
            let columns_known =
                state.as_ref().and_then(|s| s.get("columnsKnown")) != Some(&Value::Bool(false));
            let columns: Option<Value> = row.try_get("columns")?;
            Ok(ExistingAsset {
                key: row
                    .try_get::<Option<String>, _>("assetKey")?
                    .unwrap_or_default(),
                previous: PreviousAssetState {
                    id: row.try_get("_id")?,
                    columns: columns_known.then(|| read_data_asset_columns(columns.as_ref())),
                    row_count: row
                        .try_get::<Option<i64>, _>("rowCount")?
                        .and_then(|v| u64::try_from(v).ok()),
                    size_in_bytes: row
                        .try_get::<Option<i64>, _>("sizeInBytes")?
                        .and_then(|v| u64::try_from(v).ok()),
                    last_changed_at: row.try_get("lastChangedAt")?,
                    update_interval_in_seconds: row
                        .try_get::<Option<i32>, _>("updateIntervalInSeconds")?
                        .map(i64::from),
                    write_count: stored_count(state.as_ref(), "writeCount"),
                    is_dropped: row
                        .try_get::<Option<bool>, _>("isDropped")?
                        .unwrap_or(false),
                    is_judged: row.try_get("isJudged")?,
                    is_left_out: state.as_ref().and_then(|s| s.get(LEFT_OUT))
                        == Some(&Value::Bool(true)),
                    reads: ReadState {
                        read_count: stored_count(state.as_ref(), "readCount"),
                        last_read_at: row.try_get("lastReadAt")?,
                        unread_since: row.try_get("unreadSince")?,
                    },
                    row_count_change_tolerance_percent: row
                        .try_get::<Option<i32>, _>("rowCountChangeTolerancePercent")?
                        .map(i64::from),
                    entity_set_name: row.try_get("entitySetName")?,
                    owed: OwedChanges::read(state.as_ref()),
                },
            })
        })
        .collect()
}

fn to_i64(value: Option<u64>) -> Option<i64> {
    value.map(|v| i64::try_from(v).unwrap_or(i64::MAX))
}

/// Writes one item on a table's timeline (`DataAssetFeedService.createDataAssetFeedItem`):
/// never failing the collection that found the change.
async fn write_feed_item(
    service: &PgService,
    project_id: Uuid,
    data_asset_id: Uuid,
    event_type: &str,
    color: &str,
    markdown: &str,
    posted_at: DateTime<Utc>,
) {
    let Some(table) = find_table("DataAssetFeed") else {
        tracing::error!("Error in creating data asset feed: the table is unknown");
        return;
    };
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id.to_string()));
    data.insert("dataAssetId".to_string(), json!(data_asset_id.to_string()));
    data.insert("dataAssetFeedEventType".to_string(), json!(event_type));
    data.insert("displayColor".to_string(), json!(color));
    data.insert("feedInfoInMarkdown".to_string(), json!(markdown));
    data.insert("postedAt".to_string(), json!(iso(posted_at)));
    if let Err(error) = service
        .create(table, data, &InteractionProps::root(), Vec::new())
        .await
    {
        tracing::error!(project_id = %project_id, "Error in creating data asset feed: {error}");
    }
}

fn bold_text(literals: [&str; 2], value: &str) -> String {
    FeedMarkdown::template(&literals, &[MarkdownArg::Text(value)])
        .as_str()
        .to_string()
}

/// How a column's change reads on the table's timeline, and its event and color.
fn describe_column_change(change: &ColumnChange) -> (String, &'static str, &'static str) {
    let code = |text: &Option<String>| FeedMarkdown::code(text.as_deref().unwrap_or_default());
    match change.kind {
        ColumnChangeKind::Added => {
            let code = code(&change.data_type);
            (
                FeedMarkdown::template(
                    &["Column **", "** (", ") was added."],
                    &[
                        MarkdownArg::Text(&change.column),
                        MarkdownArg::Markdown(&code),
                    ],
                )
                .as_str()
                .to_string(),
                "ColumnAdded",
                GREEN_500,
            )
        }
        ColumnChangeKind::Removed => {
            let code = code(&change.previous_data_type);
            (
                FeedMarkdown::template(
                    &["Column **", "** (", ") was removed."],
                    &[
                        MarkdownArg::Text(&change.column),
                        MarkdownArg::Markdown(&code),
                    ],
                )
                .as_str()
                .to_string(),
                "ColumnRemoved",
                RED_500,
            )
        }
        ColumnChangeKind::Renamed => (
            FeedMarkdown::template(
                &["Column **", "** was renamed to **", "**."],
                &[
                    MarkdownArg::Text(change.previous_name.as_deref().unwrap_or_default()),
                    MarkdownArg::Text(&change.column),
                ],
            )
            .as_str()
            .to_string(),
            "ColumnRenamed",
            YELLOW_500,
        ),
        ColumnChangeKind::TypeChanged => {
            let before = code(&change.previous_data_type);
            let after = code(&change.data_type);
            (
                FeedMarkdown::template(
                    &["Column **", "** changed type from ", " to ", "."],
                    &[
                        MarkdownArg::Text(&change.column),
                        MarkdownArg::Markdown(&before),
                        MarkdownArg::Markdown(&after),
                    ],
                )
                .as_str()
                .to_string(),
                "ColumnTypeChanged",
                YELLOW_500,
            )
        }
        ColumnChangeKind::NullabilityChanged => {
            let allows = change.is_nullable == Some(true);
            (
                if allows {
                    bold_text(["Column **", "** now allows empty values."], &change.column)
                } else {
                    bold_text(
                        ["Column **", "** no longer allows empty values."],
                        &change.column,
                    )
                },
                "ColumnNullabilityChanged",
                if allows { YELLOW_500 } else { BLUE_500 },
            )
        }
    }
}

async fn write_column_changes(
    service: &PgService,
    store: &IngestStore,
    asset_id: Uuid,
    changes: &[ColumnChange],
    collected_at: DateTime<Utc>,
) {
    for change in changes.iter().take(MAX_COLUMN_FEED_ITEMS_PER_TABLE) {
        let (markdown, event_type, color) = describe_column_change(change);
        let color = if is_breaking_column_change(change) {
            RED_500
        } else {
            color
        };
        write_feed_item(
            service,
            store.project_id,
            asset_id,
            event_type,
            color,
            &markdown,
            collected_at,
        )
        .await;
    }
    let rest = changes
        .len()
        .saturating_sub(MAX_COLUMN_FEED_ITEMS_PER_TABLE);
    if rest > 0 {
        let markdown = FeedMarkdown::template(
            &["And ", " more column changes in the same collection."],
            &[MarkdownArg::Text(&rest.to_string())],
        );
        write_feed_item(
            service,
            store.project_id,
            asset_id,
            "ColumnTypeChanged",
            YELLOW_500,
            markdown.as_str(),
            collected_at,
        )
        .await;
    }
}

fn kind_in_words(kind: &str) -> String {
    kind.to_lowercase()
}

async fn create_asset(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    table: &CollectedTable,
    plan: &AssetPlan,
    collected_at: DateTime<Utc>,
) -> Result<Uuid, String> {
    let table_descriptor = find_table("DataAsset").ok_or("The DataAsset table is unknown.")?;
    let key = data_table_key(&table.schema, &table.name);
    let columns = plan.columns.clone().unwrap_or_default();
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(store.project_id.to_string()));
    data.insert("dataStoreId".to_string(), json!(store.id.to_string()));
    data.insert(
        "dataStoreName".to_string(),
        json!(utf16_prefix(&store.name, MAX_STORE_NAME_LENGTH)),
    );
    data.insert("dataStoreKind".to_string(), json!(store.kind));
    data.insert("assetKey".to_string(), json!(key));
    data.insert("schemaName".to_string(), json!(table.schema));
    data.insert("name".to_string(), json!(table.name));
    data.insert("assetKind".to_string(), json!(table.kind));
    data.insert("columns".to_string(), json!(columns));
    data.insert("columnCount".to_string(), json!(columns.len()));
    data.insert("isDropped".to_string(), json!(false));
    data.insert("firstSeenAt".to_string(), json!(iso(collected_at)));
    data.insert("lastCollectedAt".to_string(), json!(iso(collected_at)));
    data.insert("collectionState".to_string(), plan.collection_state.clone());
    if let Some(name) = &plan.entity_set_name {
        data.insert("entitySetName".to_string(), json!(name));
    }
    if let Some(rows) = table.estimated_rows {
        data.insert("rowCount".to_string(), json!(rows));
    }
    if let Some(size) = table.size_in_bytes {
        data.insert("sizeInBytes".to_string(), json!(size));
    }
    if let Some(changed) = plan.last_changed_at {
        data.insert("lastChangedAt".to_string(), json!(iso(changed)));
    }
    if let Some(interval) = plan.update_interval_in_seconds {
        data.insert("updateIntervalInSeconds".to_string(), json!(interval));
    }
    if let Some(late_at) = data_asset_late_at(
        &table.kind,
        plan.last_changed_at,
        plan.update_interval_in_seconds,
    ) {
        data.insert("lateAt".to_string(), json!(iso(late_at)));
    }
    if let Some(read) = plan.reads.last_read_at {
        data.insert("lastReadAt".to_string(), json!(iso(read)));
    }
    if let Some(unread) = plan.reads.unread_since {
        data.insert("unreadSince".to_string(), json!(iso(unread)));
    }
    let created = ctx
        .service
        .create(
            table_descriptor,
            data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .map_err(|e| e.to_string())?;
    let id = created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or("The table was created without an id.")?;
    let found = FeedMarkdown::template(
        &["Found ", " **", "** in ", ", with ", " columns."],
        &[
            MarkdownArg::Text(&kind_in_words(&table.kind)),
            MarkdownArg::Text(&key),
            MarkdownArg::Text(&store.name),
            MarkdownArg::Text(&columns.len().to_string()),
        ],
    );
    write_feed_item(
        ctx.service,
        store.project_id,
        id,
        "AssetDiscovered",
        BLUE_500,
        found.as_str(),
        collected_at,
    )
    .await;
    Ok(id)
}

/// Whether the table's database is still watched: one that was stopped or archived while it was
/// read leaves its tables unjudged ([`stop_judging_tables`]).
///
/// [`stop_judging_tables`]: crate::data_observability::watched_tables::stop_judging_tables
const IS_STILL_WATCHED: &str = r#"EXISTS (SELECT FROM "DataStore" store
    WHERE store."_id" = "DataAsset"."dataStoreId"
      AND store."deletedAt" IS NULL
      AND store."isTableHealthEnabled" = true AND store."isArchived" = false)"#;

/// The row that an update of a table writes, as its statement names it.
const ASSET: &str = r#""DataAsset""#;

async fn update_asset(
    pool: &PgPool,
    asset_id: Uuid,
    table: &CollectedTable,
    plan: &AssetPlan,
    collected_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let late_at = data_asset_late_at(
        &table.kind,
        plan.last_changed_at,
        plan.update_interval_in_seconds,
    );
    let columns = plan.columns.as_ref().map(|columns| json!(columns));
    let column_count = plan
        .columns
        .as_ref()
        .map(|columns| i32::try_from(columns.len()).unwrap_or(i32::MAX));
    // One that is left out was collected the time before.
    let last_collected = last_collected_of_row_sql(ASSET);
    sqlx::query(AssertSqlSafe(format!(
        r#"UPDATE "DataAsset"
           SET "lastCollectedAt" = CASE WHEN {IS_STILL_WATCHED}
                                        THEN CASE WHEN $17 THEN COALESCE({last_collected}, $2) ELSE $2 END END,
               "collectionState" = $3,
               "rowCount" = $4,
               "sizeInBytes" = $5,
               "lastChangedAt" = $6,
               "updateIntervalInSeconds" = $7,
               "lateAt" = CASE WHEN {IS_STILL_WATCHED} THEN $8 END,
               "lastReadAt" = $9,
               "unreadSince" = $10,
               "assetKind" = $11,
               "columns" = CASE WHEN $12 THEN $13 ELSE "columns" END,
               "columnCount" = CASE WHEN $12 THEN $14 ELSE "columnCount" END,
               "entitySetName" = COALESCE($15, "entitySetName"),
               "isDropped" = CASE WHEN $16 THEN false ELSE "isDropped" END,
               "droppedAt" = CASE WHEN $16 THEN NULL ELSE "droppedAt" END,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#
    )))
    .bind(asset_id)
    .bind(collected_at)
    .bind(&plan.collection_state)
    .bind(to_i64(table.estimated_rows))
    .bind(to_i64(table.size_in_bytes))
    .bind(plan.last_changed_at)
    .bind(
        plan.update_interval_in_seconds
            .map(|v| i32::try_from(v).unwrap_or(i32::MAX)),
    )
    .bind(late_at)
    .bind(plan.reads.last_read_at)
    .bind(plan.reads.unread_since)
    .bind(&table.kind)
    .bind(columns.is_some())
    .bind(columns)
    .bind(column_count)
    .bind(plan.entity_set_name.as_deref())
    .bind(plan.is_restored)
    .bind(plan.is_left_out)
    .execute(pool)
    .await?;
    Ok(())
}

fn table_metric_row(
    store: &IngestStore,
    asset_id: Uuid,
    table: &CollectedTable,
    name: &'static str,
    value: f64,
    collected_at: DateTime<Utc>,
    retention_days: i64,
) -> Value {
    let mut attributes = BTreeMap::new();
    attributes.insert(
        crate::data_observability::asset_facts::attribute::DATA_STORE_ID.to_string(),
        store.id.to_string(),
    );
    attributes.insert(
        crate::data_observability::asset_facts::attribute::DATA_STORE_NAME.to_string(),
        store.name.clone(),
    );
    attributes.insert(
        crate::data_observability::asset_facts::attribute::DATA_STORE_KIND.to_string(),
        store.kind.clone(),
    );
    attributes.insert(
        crate::data_observability::asset_facts::attribute::TABLE_ID.to_string(),
        asset_id.to_string(),
    );
    attributes.insert(
        crate::data_observability::asset_facts::attribute::TABLE_SCHEMA.to_string(),
        table.schema.clone(),
    );
    attributes.insert(
        crate::data_observability::asset_facts::attribute::TABLE_NAME.to_string(),
        table.name.clone(),
    );
    attributes.insert(
        crate::data_observability::asset_facts::attribute::TABLE_KEY.to_string(),
        data_table_key(&table.schema, &table.name),
    );
    build_metric_row(&MetricValue {
        project_id: store.project_id,
        entity_id: store.id,
        entity_type: "DataStore",
        metric_name: name,
        attributes,
        value,
        at: collected_at,
        retention_days,
    })
}

/// A table of a collection that is one of the project's.
struct FoundTable<'a> {
    key: String,
    asset_id: Uuid,
    table: &'a CollectedTable,
    plan: AssetPlan,
    /// What the collection before left of it; none for one that is new.
    previous: Option<&'a PreviousAssetState>,
    /// The metric values this collection gives.
    values: Vec<(&'static str, f64)>,
}

/// The tables of a collection.
#[derive(Default)]
struct FoundTables<'a> {
    tables: Vec<FoundTable<'a>>,
    /// The keys of all the store has, also of one that could not be created.
    seen_keys: HashSet<String>,
    /// How many new ones the project has no room for.
    left_out: usize,
    new_personal_data_columns: Vec<NewPersonalDataColumn>,
}

/// The tables of which their database does not say when they last changed, as it refuses it.
fn refused_tables(skipped: Option<&SkippedTables>) -> HashSet<&str> {
    skipped
        .into_iter()
        .flat_map(|skipped| &skipped.tables)
        .filter(|table| table.read == SkippedTableRead::LastChange)
        .map(|table| table.table.as_str())
        .collect()
}

/// Whether a collection names `table` and read nothing of it.
fn is_only_named(table: &CollectedTable) -> bool {
    table.estimated_rows.is_none()
        && table.seconds_since_change.is_none()
        && table.columns.is_none()
}

/// What each table's collection means, with an asset made for each that is new. Nothing is
/// written of the known ones yet.
async fn find_tables<'a>(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    tables: &'a [CollectedTable],
    seconds_since_stats_reset: Option<u64>,
    refused: &HashSet<&str>,
    existing: &'a [ExistingAsset],
    collected_at: DateTime<Utc>,
) -> FoundTables<'a> {
    let existing_by_key: HashMap<&str, &ExistingAsset> = existing
        .iter()
        .filter(|asset| !asset.key.is_empty())
        .map(|asset| (asset.key.as_str(), asset))
        .collect();
    // What the project may add, asked only when there is a new table to add.
    let has_new_billed_table = tables.iter().any(|table| {
        is_billed_as_watched_table(&table.kind)
            && !existing_by_key.contains_key(data_table_key(&table.schema, &table.name).as_str())
    });
    let mut room_for_new_tables = if has_new_billed_table {
        ctx.watched_tables
            .room_for_new_tables(store.project_id)
            .await
    } else {
        None
    };
    let own_reads = OwnReads::of_store(ctx.pool, store.id)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(
                "Data Observability: could not read when Data Security read store {}: {error}",
                store.id
            );
            OwnReads::default()
        });
    let mut found = FoundTables::default();
    for table in tables {
        let key = data_table_key(&table.schema, &table.name);
        if !found.seen_keys.insert(key.clone()) {
            continue;
        }
        let previous = existing_by_key
            .get(key.as_str())
            .map(|asset| &asset.previous);
        let plan = plan_asset_update(
            previous,
            table,
            collected_at,
            seconds_since_stats_reset,
            &own_reads,
            is_only_named(table) && refused.contains(table.name.as_str()),
        );
        let asset_id = match previous {
            Some(previous) => previous.id,
            None => {
                if is_billed_as_watched_table(&table.kind) {
                    if room_for_new_tables == Some(0) {
                        found.left_out += 1;
                        found.seen_keys.remove(&key);
                        continue;
                    }
                    room_for_new_tables = room_for_new_tables.map(|room| room - 1);
                }
                match create_asset(ctx, store, table, &plan, collected_at).await {
                    Ok(id) => id,
                    Err(error) => {
                        tracing::error!(
                            "Data Observability: could not record table {key} of store {}: {error}",
                            store.id
                        );
                        continue;
                    }
                }
            }
        };
        // A table new to a store already read: a store's first collection finds nothing new.
        if previous.is_none() && !existing_by_key.is_empty() && !table.columns_are_inferred {
            let names: Vec<String> = table
                .columns
                .iter()
                .flatten()
                .map(|column| column.name.clone())
                .collect();
            found
                .new_personal_data_columns
                .extend(find_new_personal_data_columns(&key, &names, collected_at));
        }
        let values = table_metric_values(
            table,
            &plan,
            collected_at,
            previous.and_then(|p| p.row_count),
            previous.and_then(|p| p.row_count_change_tolerance_percent),
        );
        found.tables.push(FoundTable {
            key,
            asset_id,
            table,
            plan,
            previous,
            values,
        });
    }
    found
}

/// Writes the metrics of a collection's tables, with what the collections before still owe: how
/// many rows ClickHouse took, none when it refused them.
async fn tell_metrics(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    tables: &[FoundTable<'_>],
    collected_at: DateTime<Utc>,
) -> Option<usize> {
    let retention_days = MonitorMetricRetention::shared()
        .retention_days(ctx.pool, Utc::now())
        .await;
    let mut rows: Vec<Value> = Vec::new();
    for found in tables {
        let owed = found.previous.map(|p| p.owed).unwrap_or_default();
        for (name, value) in found.values.iter().copied().chain(owed.values()) {
            rows.push(table_metric_row(
                store,
                found.asset_id,
                found.table,
                name,
                value,
                collected_at,
                retention_days,
            ));
        }
    }
    let written = write_metric_rows(
        ctx.writer,
        store.project_id,
        &rows,
        &DATA_OBSERVABILITY_METRICS,
        METRIC_ROWS_PER_INSERT,
    )
    .await;
    match written {
        Ok(()) => Some(rows.len()),
        Err(error) => {
            tracing::error!(
                "Data Observability: the metrics of store {} were not taken, and what changed in its tables is told with the next collection: {error}",
                store.id
            );
            None
        }
    }
}

/// Writes what a collection found of a table that is known already, and its timeline. `is_told`
/// says whether ClickHouse has its metrics: what it does not have stays with the table.
async fn write_known_table(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    found: &mut FoundTable<'_>,
    previous: &PreviousAssetState,
    is_told: bool,
    collected_at: DateTime<Utc>,
    result: &mut TableHealthIngestResult,
) {
    let owed = if is_told {
        OwedChanges::default()
    } else {
        previous.owed.with(&found.values)
    };
    if found.plan.needs_write || owed != previous.owed {
        owed.keep_in(&mut found.plan.collection_state);
        let written = update_asset(
            ctx.pool,
            found.asset_id,
            found.table,
            &found.plan,
            collected_at,
        )
        .await;
        if let Err(error) = written {
            tracing::error!(
                "Data Observability: could not record table {} of store {}: {error}",
                found.key,
                store.id
            );
            return;
        }
        result.updated += 1;
    }
    if found.plan.is_restored {
        result.restored += 1;
        let markdown = FeedMarkdown::template(
            &["**", "** is back in ", "."],
            &[
                MarkdownArg::Text(&found.key),
                MarkdownArg::Text(&store.name),
            ],
        );
        write_feed_item(
            ctx.service,
            store.project_id,
            found.asset_id,
            "AssetRestored",
            GREEN_500,
            markdown.as_str(),
            collected_at,
        )
        .await;
    }
    if !found.plan.column_changes.is_empty() {
        result.schema_changes += found.plan.column_changes.len();
        write_column_changes(
            ctx.service,
            store,
            found.asset_id,
            &found.plan.column_changes,
            collected_at,
        )
        .await;
    }
}

/// The columns a collection found added to a known table whose names say that they hold personal
/// data. A column first seen in a sample of documents is not a change to the table.
fn personal_data_columns_added(
    found: &FoundTable<'_>,
    collected_at: DateTime<Utc>,
) -> Vec<NewPersonalDataColumn> {
    if found.table.columns_are_inferred {
        return Vec::new();
    }
    let added: Vec<String> = found
        .plan
        .column_changes
        .iter()
        .filter(|change| change.kind == ColumnChangeKind::Added)
        .map(|change| change.column.clone())
        .collect();
    find_new_personal_data_columns(&found.key, &added, collected_at)
}

/// `TableHealthIngest.recordSnapshot`: one collection, written down.
pub async fn record_snapshot(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    snapshot: &mut TableHealthSnapshot,
) -> Result<TableHealthIngestResult, String> {
    let collected_at = snapshot.collected_at;
    let mut result = TableHealthIngestResult::default();
    let existing = read_existing_assets(ctx.pool, store)
        .await
        .map_err(|e| e.to_string())?;
    let FoundTables {
        mut tables,
        seen_keys,
        left_out,
        mut new_personal_data_columns,
    } = find_tables(
        ctx,
        store,
        &snapshot.tables,
        snapshot.seconds_since_stats_reset,
        &refused_tables(snapshot.skipped_tables.as_ref().and_then(Option::as_ref)),
        &existing,
        collected_at,
    )
    .await;

    let written = tell_metrics(ctx, store, &tables, collected_at).await;
    result.metric_rows = written.unwrap_or_default();
    if written.is_none() {
        snapshot.warnings.push(METRICS_NOT_TAKEN.to_string());
    }
    let mut asset_id_by_key: HashMap<String, Uuid> = HashMap::new();
    for found in &mut tables {
        match found.previous {
            None => result.created += 1,
            Some(previous) => {
                write_known_table(
                    ctx,
                    store,
                    found,
                    previous,
                    written.is_some(),
                    collected_at,
                    &mut result,
                )
                .await;
                new_personal_data_columns.extend(personal_data_columns_added(found, collected_at));
            }
        }
        asset_id_by_key.insert(found.key.clone(), found.asset_id);
    }

    // Still in the database, and no longer watched: forgotten, never dropped (#12552).
    let (forgotten_keys, forgotten_count) = forget_unwatched_tables(
        ctx,
        store,
        &existing,
        &seen_keys,
        snapshot.unwatched_tables.as_deref(),
    )
    .await;
    result.forgotten = forgotten_count;

    let not_found = known_tables_not_found(&existing, &seen_keys, &forgotten_keys);
    if snapshot.is_complete {
        result.dropped = mark_dropped_assets(ctx, store, &not_found, collected_at).await;
    } else {
        leave_out_assets(ctx.pool, store, &not_found).await;
    }

    if left_out > 0 {
        snapshot.warnings.push(format!(
            "{left_out} more tables were left out: this project has used its free tables. Add a payment method under Project Settings > Billing and Invoices > Billing to watch them."
        ));
    }

    record_optional_lineage_and_spend(
        ctx,
        store,
        snapshot,
        &existing,
        &forgotten_keys,
        &mut asset_id_by_key,
        collected_at,
    )
    .await;

    write_new_personal_data_columns(ctx.pool, store, &new_personal_data_columns, collected_at)
        .await;
    link_database_server(ctx.pool, store, snapshot.target.as_ref()).await;
    update_store_table_health_status(ctx.pool, store, snapshot, seen_keys.len(), collected_at)
        .await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: Option<u64>, writes: Option<u64>) -> CollectedTable {
        CollectedTable {
            schema: "public".to_string(),
            name: "orders".to_string(),
            kind: "Table".to_string(),
            estimated_rows: rows,
            size_in_bytes: Some(8192),
            write_count: writes,
            seconds_since_change: None,
            read_count: None,
            seconds_since_read: None,
            columns: Some(Vec::new()),
            columns_are_inferred: false,
            is_change_time_from_data: false,
            columns_not_read: false,
            entity_set_name: None,
        }
    }

    fn previous(
        rows: Option<u64>,
        writes: Option<u64>,
        changed: Option<DateTime<Utc>>,
    ) -> PreviousAssetState {
        PreviousAssetState {
            id: Uuid::nil(),
            columns: Some(Vec::new()),
            row_count: rows,
            size_in_bytes: Some(8192),
            last_changed_at: changed,
            update_interval_in_seconds: None,
            write_count: writes,
            is_dropped: false,
            is_judged: true,
            is_left_out: false,
            reads: ReadState::default(),
            row_count_change_tolerance_percent: None,
            entity_set_name: None,
            owed: OwedChanges::default(),
        }
    }

    #[test]
    fn a_counter_that_moved_says_the_table_changed() -> Result<(), chrono::ParseError> {
        let now = DateTime::parse_from_rfc3339("2026-01-01T01:00:00Z")?.to_utc();
        let before = now - Duration::hours(1);
        let known = previous(Some(10), Some(5), Some(before));
        assert_eq!(
            detect_change_time(Some(&known), &table(Some(10), Some(7)), now),
            Some(now)
        );
        assert_eq!(
            detect_change_time(Some(&known), &table(Some(10), Some(5)), now),
            None
        );
        // The rows moved where no counter is read.
        assert_eq!(
            detect_change_time(Some(&known), &table(Some(11), None), now),
            Some(now)
        );
        // A table seen for the first time: when it last changed is not known.
        assert_eq!(
            detect_change_time(None, &table(Some(10), Some(5)), now),
            None
        );
        // The interval learned is the time between the two changes.
        let own = OwnReads::default();
        let moved = table(Some(10), Some(7));
        let plan = plan_asset_update(Some(&known), &moved, now, None, &own, false);
        assert_eq!(
            (plan.last_changed_at, plan.update_interval_in_seconds),
            (Some(now), Some(3600))
        );
        assert!(plan.needs_write);
        let same = table(Some(10), Some(5));
        let still = plan_asset_update(Some(&known), &same, now, None, &own, false);
        assert!(!still.needs_write);
        // Nothing moved, but its database had not read it since it is watched again.
        let watched_again = PreviousAssetState {
            is_judged: false,
            ..known
        };
        let again = plan_asset_update(Some(&watched_again), &same, now, None, &own, false);
        assert!(again.needs_write);
        Ok(())
    }

    /// The time a table holds is when it was last collected only while it is left out, so each
    /// turn is written, and nothing in between.
    #[test]
    fn a_table_is_written_when_it_is_left_out_and_when_it_is_collected_again(
    ) -> Result<(), chrono::ParseError> {
        let now = DateTime::parse_from_rfc3339("2026-01-01T01:00:00Z")?.to_utc();
        let same = table(Some(10), Some(5));
        let own = OwnReads::default();
        for (was_left_out, is_left_out) in
            [(false, false), (false, true), (true, true), (true, false)]
        {
            let known = PreviousAssetState {
                is_left_out: was_left_out,
                ..previous(Some(10), Some(5), Some(now))
            };
            let plan = plan_asset_update(Some(&known), &same, now, None, &own, is_left_out);
            assert_eq!(plan.needs_write, was_left_out != is_left_out);
            assert_eq!(
                plan.collection_state.get(LEFT_OUT),
                is_left_out.then_some(&json!(true))
            );
        }
        Ok(())
    }

    #[test]
    fn the_metrics_of_a_table_leave_out_what_is_not_known() -> Result<(), chrono::ParseError> {
        let now = DateTime::parse_from_rfc3339("2026-01-01T01:00:00Z")?.to_utc();
        let own = OwnReads::default();
        let plan = plan_asset_update(None, &table(Some(2000), Some(1)), now, None, &own, false);
        let names: Vec<&str> =
            table_metric_values(&table(Some(2000), Some(1)), &plan, now, None, None)
                .iter()
                .map(|(name, _)| *name)
                .collect();
        assert_eq!(
            names,
            vec![
                metric::ROW_COUNT,
                metric::SIZE,
                metric::SCHEMA_CHANGES,
                metric::BREAKING_SCHEMA_CHANGES
            ]
        );
        let grown = table_metric_values(&table(Some(2000), Some(1)), &plan, now, Some(1000), None);
        assert_eq!(
            grown.last(),
            Some(&(metric::ROW_COUNT_CHANGE_PERCENT, 100.0))
        );
        Ok(())
    }

    #[test]
    fn an_endpoint_is_written_as_the_database_product_writes_it() {
        assert_eq!(
            format_database_endpoint(" DB.Example.com ", Some(5432)),
            "db.example.com:5432"
        );
        assert_eq!(format_database_endpoint("::1", None), "[::1]");
        assert_eq!(
            format_database_endpoint("sql\\Inst", Some(1433)),
            "sql\\inst:1433"
        );
    }

    #[test]
    fn column_changes_read_on_the_timeline_as_node_wrote_them() {
        let mut change = ColumnChange {
            kind: ColumnChangeKind::Added,
            column: "email".to_string(),
            position: 2,
            previous_name: None,
            previous_data_type: None,
            data_type: Some("text".to_string()),
            previous_is_nullable: None,
            is_nullable: Some(true),
        };
        assert_eq!(
            describe_column_change(&change),
            (
                "Column **email** (`text`) was added.".to_string(),
                "ColumnAdded",
                GREEN_500
            )
        );
        change.kind = ColumnChangeKind::Renamed;
        change.previous_name = Some("mail".to_string());
        assert_eq!(
            describe_column_change(&change).0,
            "Column **mail** was renamed to **email**."
        );
        change.kind = ColumnChangeKind::Removed;
        change.previous_data_type = Some("text".to_string());
        assert_eq!(
            describe_column_change(&change),
            (
                "Column **email** (`text`) was removed.".to_string(),
                "ColumnRemoved",
                RED_500
            )
        );
        change.kind = ColumnChangeKind::TypeChanged;
        change.previous_data_type = Some("varchar".to_string());
        change.data_type = Some("text".to_string());
        assert_eq!(
            describe_column_change(&change),
            (
                "Column **email** changed type from `varchar` to `text`.".to_string(),
                "ColumnTypeChanged",
                YELLOW_500
            )
        );
        change.kind = ColumnChangeKind::NullabilityChanged;
        change.is_nullable = Some(true);
        assert_eq!(
            describe_column_change(&change),
            (
                "Column **email** now allows empty values.".to_string(),
                "ColumnNullabilityChanged",
                YELLOW_500
            )
        );
        change.is_nullable = Some(false);
        assert_eq!(
            describe_column_change(&change),
            (
                "Column **email** no longer allows empty values.".to_string(),
                "ColumnNullabilityChanged",
                BLUE_500
            )
        );

        // detect_change_time (write counter moved while timestamp stood still + size moved with no write counter)
        // and learn_update_interval (<1s jitter + EMA update).
        let base = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let prev = PreviousAssetState {
            id: Uuid::new_v4(),
            columns: None,
            row_count: Some(100),
            size_in_bytes: Some(1024),
            last_changed_at: Some(base - chrono::Duration::seconds(10)),
            update_interval_in_seconds: Some(3600),
            write_count: Some(5),
            is_dropped: false,
            is_judged: true,
            is_left_out: false,
            reads: ReadState::default(),
            row_count_change_tolerance_percent: None,
            entity_set_name: None,
            owed: OwedChanges::default(),
        };
        let mut tbl = table(Some(100), Some(10));
        tbl.seconds_since_change = Some(60);
        // write_count moved (10 > 5) while change_at (now-60s) <= prev.last_changed_at (now-10s) -> returns now!
        assert_eq!(detect_change_time(Some(&prev), &tbl, base), Some(base));

        // No write_count, size moved -> returns now!
        let mut tbl_size = table(Some(100), None);
        tbl_size.size_in_bytes = Some(2048);
        assert_eq!(detect_change_time(Some(&prev), &tbl_size, base), Some(base));

        // learn_update_interval jitter (<1s) returns previous; EMA blends previous & observed.
        assert_eq!(
            learn_update_interval(
                Some(3600),
                Some(base),
                base + chrono::Duration::milliseconds(500)
            ),
            Some(3600)
        );
        let blended = learn_update_interval(
            Some(3600),
            Some(base),
            base + chrono::Duration::seconds(7200),
        );
        assert!(blended.is_some_and(|v| v > 3600 && v < 7200));
    }

    #[test]
    fn detect_change_time_handles_stats_reset_and_subsecond_mongo_updates(
    ) -> Result<(), chrono::ParseError> {
        // #21790: when the write counter went down (failover / crash recovery / stats reset),
        // a difference in estimated_rows must not mark the table as changed.
        let t0 = DateTime::parse_from_rfc3339("2026-06-01T12:00:00.000Z")?.to_utc();
        let t1 = DateTime::parse_from_rfc3339("2026-06-01T12:05:00.000Z")?.to_utc();
        let prev_pg = previous(Some(5000), Some(120), Some(t0 - Duration::days(3)));
        let after_failover = table(Some(4950), Some(0));
        assert_eq!(
            detect_change_time(Some(&prev_pg), &after_failover, t1),
            None
        );

        // #21794: MongoDB in-place update moves write_count while newest ObjectId stands still;
        // must be noticed regardless of whether the second collection lands later or earlier
        // within its second than the first did.
        let doc_time = DateTime::parse_from_rfc3339("2026-05-20T11:49:22.000Z")?.to_utc();

        // Case A: first collection at .131, second at .909 (change_at = last + 778 ms < 1000 ms).
        let first_a = DateTime::parse_from_rfc3339("2026-06-01T11:49:22.131Z")?.to_utc();
        let second_a = DateTime::parse_from_rfc3339("2026-06-01T11:54:22.909Z")?.to_utc();
        let since_a1 = (first_a - doc_time).num_seconds() as u64;
        let since_a2 = (second_a - doc_time).num_seconds() as u64;
        let prev_a = previous(
            Some(20),
            Some(1),
            Some(first_a - Duration::seconds(since_a1 as i64)),
        );
        let mut tbl_a = table(Some(20), Some(2));
        tbl_a.seconds_since_change = Some(since_a2);
        assert_eq!(
            detect_change_time(Some(&prev_a), &tbl_a, second_a),
            Some(second_a)
        );

        // Case B: first collection at .909, second at .131 (change_at = last - 778 ms < 1000 ms).
        let first_b = DateTime::parse_from_rfc3339("2026-06-01T11:49:22.909Z")?.to_utc();
        let second_b = DateTime::parse_from_rfc3339("2026-06-01T11:54:22.131Z")?.to_utc();
        let since_b1 = (first_b - doc_time).num_seconds() as u64;
        let since_b2 = (second_b - doc_time).num_seconds() as u64;
        let prev_b = previous(
            Some(20),
            Some(1),
            Some(first_b - Duration::seconds(since_b1 as i64)),
        );
        let mut tbl_b = table(Some(20), Some(2));
        tbl_b.seconds_since_change = Some(since_b2);
        assert_eq!(
            detect_change_time(Some(&prev_b), &tbl_b, second_b),
            Some(second_b)
        );

        // Case C: a genuine newer document (+10s) reports the newer document's timestamp, not now.
        let newer_doc = doc_time + Duration::seconds(10);
        let since_c = (second_a - newer_doc).num_seconds() as u64;
        let mut tbl_c = table(Some(21), Some(2));
        tbl_c.seconds_since_change = Some(since_c);
        assert_eq!(
            detect_change_time(Some(&prev_a), &tbl_c, second_a),
            Some(second_a - Duration::seconds(since_c as i64))
        );
        Ok(())
    }
}
