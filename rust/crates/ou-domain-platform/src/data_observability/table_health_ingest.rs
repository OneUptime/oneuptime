//! What a collection of a store's tables means, written down (Node's `TableHealthIngest.ts` and
//! `CollectedLineage.ts` at `9d77202ce4e`).
//!
//! A collection is a list of the store's tables as the engine's catalog describes them now. This
//! compares it with what the last one left behind and writes:
//!
//! - one `DataAsset` per table: found ones created, known ones updated only when something they
//!   show moved, missing ones marked dropped - but only from a complete collection, since a list
//!   cut at its limit proves nothing about the tables past it;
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
use crate::data_observability::personal_data_columns::{
    find_new_personal_data_columns, merge_new_personal_data_columns, NewPersonalDataColumn,
};
use crate::data_observability::spend_ingest::record_warehouse_spend;
use crate::data_observability::table_health::{
    CollectedLineageEdge, CollectedTable, TableHealthSnapshot, TableHealthTarget,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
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
    /// When it was last read.
    pub reads: ReadState,
    /// A change this small counts as none.
    pub row_count_change_tolerance_percent: Option<i64>,
    /// A Dataverse table's entity set name.
    pub entity_set_name: Option<String>,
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
    if let Some(since) = table.seconds_since_change {
        let change_at = collected_at - seconds(since);
        // A time that only inserts move misses an update: a counter that moved while the time
        // stood still says the table changed since the last collection.
        if counter_moved
            && previous
                .and_then(|p| p.last_changed_at)
                .is_some_and(|last| change_at <= last)
        {
            return Some(collected_at);
        }
        return Some(change_at);
    }
    let previous = previous?;
    if counter_moved {
        return Some(collected_at);
    }
    if let (Some(rows), Some(known)) = (table.estimated_rows, previous.row_count) {
        if rows != known {
            return Some(collected_at);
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
        collected_at,
    );
    let columns_known = table.columns.is_some()
        || (table.columns_not_read && previous.is_some_and(|p| p.columns.is_some()));
    let collection_state = json!({
        // A counter that went down was reset: the next collection compares with the new value.
        "writeCount": table.write_count,
        "readCount": reads.read_count,
        "columnsKnown": columns_known,
    });
    let is_restored = previous.is_some_and(|p| p.is_dropped);
    let entity_set_name = table
        .entity_set_name
        .clone()
        .filter(|name| !name.is_empty())
        .filter(|name| previous.and_then(|p| p.entity_set_name.as_deref()) != Some(name.as_str()));
    let needs_write = match previous {
        None => true,
        Some(previous) => {
            is_restored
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
                  "isDropped", "lastReadAt", "unreadSince", "entitySetName"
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
                    reads: ReadState {
                        read_count: stored_count(state.as_ref(), "readCount"),
                        last_read_at: row.try_get("lastReadAt")?,
                        unread_since: row.try_get("unreadSince")?,
                    },
                    row_count_change_tolerance_percent: row
                        .try_get::<Option<i32>, _>("rowCountChangeTolerancePercent")?
                        .map(i64::from),
                    entity_set_name: row.try_get("entitySetName")?,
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
    sqlx::query(
        r#"UPDATE "DataAsset"
           SET "lastCollectedAt" = $2,
               "collectionState" = $3,
               "rowCount" = $4,
               "sizeInBytes" = $5,
               "lastChangedAt" = $6,
               "updateIntervalInSeconds" = $7,
               "lateAt" = $8,
               "lastReadAt" = $9,
               "unreadSince" = $10,
               "assetKind" = $11,
               "columns" = CASE WHEN $12 THEN $13 ELSE "columns" END,
               "columnCount" = CASE WHEN $12 THEN $14 ELSE "columnCount" END,
               "entitySetName" = COALESCE($15, "entitySetName"),
               "isDropped" = CASE WHEN $16 THEN false ELSE "isDropped" END,
               "droppedAt" = CASE WHEN $16 THEN NULL ELSE "droppedAt" END,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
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
    let existing_by_key: HashMap<&str, &ExistingAsset> = existing
        .iter()
        .filter(|asset| !asset.key.is_empty())
        .map(|asset| (asset.key.as_str(), asset))
        .collect();
    let retention_days = MonitorMetricRetention::shared()
        .retention_days(ctx.pool, Utc::now())
        .await;
    let mut metric_rows: Vec<Value> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut asset_id_by_key: HashMap<String, Uuid> = HashMap::new();
    let mut new_personal_data_columns: Vec<NewPersonalDataColumn> = Vec::new();
    // What the project may add, asked only when there is a new table to add.
    let has_new_billed_table = snapshot.tables.iter().any(|table| {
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
    let mut tables_left_out = 0usize;

    for table in &snapshot.tables {
        let key = data_table_key(&table.schema, &table.name);
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        let known = existing_by_key.get(key.as_str()).copied();
        let previous = known.map(|asset| &asset.previous);
        let plan = plan_asset_update(
            previous,
            table,
            collected_at,
            snapshot.seconds_since_stats_reset,
        );
        let asset_id = match previous {
            None => {
                if is_billed_as_watched_table(&table.kind) {
                    if room_for_new_tables == Some(0) {
                        tables_left_out += 1;
                        seen_keys.remove(&key);
                        continue;
                    }
                    room_for_new_tables = room_for_new_tables.map(|room| room - 1);
                }
                match create_asset(ctx, store, table, &plan, collected_at).await {
                    Ok(id) => {
                        result.created += 1;
                        // A table new to a store already read: a store's first collection
                        // finds nothing new.
                        if !existing_by_key.is_empty() && !table.columns_are_inferred {
                            let names: Vec<String> = table
                                .columns
                                .iter()
                                .flatten()
                                .map(|column| column.name.clone())
                                .collect();
                            new_personal_data_columns.extend(find_new_personal_data_columns(
                                &key,
                                &names,
                                collected_at,
                            ));
                        }
                        id
                    }
                    Err(error) => {
                        tracing::error!(
                            "Data Observability: could not record table {key} of store {}: {error}",
                            store.id
                        );
                        continue;
                    }
                }
            }
            Some(previous) => {
                let asset_id = previous.id;
                if plan.needs_write {
                    match update_asset(ctx.pool, asset_id, table, &plan, collected_at).await {
                        Ok(()) => result.updated += 1,
                        Err(error) => {
                            tracing::error!(
                                "Data Observability: could not record table {key} of store {}: {error}",
                                store.id
                            );
                            continue;
                        }
                    }
                }
                if plan.is_restored {
                    result.restored += 1;
                    let markdown = FeedMarkdown::template(
                        &["**", "** is back in ", "."],
                        &[MarkdownArg::Text(&key), MarkdownArg::Text(&store.name)],
                    );
                    write_feed_item(
                        ctx.service,
                        store.project_id,
                        asset_id,
                        "AssetRestored",
                        GREEN_500,
                        markdown.as_str(),
                        collected_at,
                    )
                    .await;
                }
                if !plan.column_changes.is_empty() {
                    result.schema_changes += plan.column_changes.len();
                    write_column_changes(
                        ctx.service,
                        store,
                        asset_id,
                        &plan.column_changes,
                        collected_at,
                    )
                    .await;
                    // A column first seen in a sample of documents is not a change to the table.
                    if !table.columns_are_inferred {
                        let added: Vec<String> = plan
                            .column_changes
                            .iter()
                            .filter(|change| change.kind == ColumnChangeKind::Added)
                            .map(|change| change.column.clone())
                            .collect();
                        new_personal_data_columns.extend(find_new_personal_data_columns(
                            &key,
                            &added,
                            collected_at,
                        ));
                    }
                }
                asset_id
            }
        };
        asset_id_by_key.insert(key.clone(), asset_id);
        for (name, value) in table_metric_values(
            table,
            &plan,
            collected_at,
            previous.and_then(|p| p.row_count),
            previous.and_then(|p| p.row_count_change_tolerance_percent),
        ) {
            metric_rows.push(table_metric_row(
                store,
                asset_id,
                table,
                name,
                value,
                collected_at,
                retention_days,
            ));
        }
    }

    // Still in the database, and no longer watched: forgotten, never dropped (#12552).
    let (forgotten_keys, forgotten_count) = forget_unwatched_tables(
        ctx.pool,
        store,
        &existing,
        &seen_keys,
        snapshot.unwatched_tables.as_deref(),
    )
    .await;
    result.forgotten = forgotten_count;

    if snapshot.is_complete {
        result.dropped = mark_dropped_assets(
            ctx,
            store,
            &existing,
            &seen_keys,
            &forgotten_keys,
            collected_at,
        )
        .await;
    }

    if tables_left_out > 0 {
        snapshot.warnings.push(format!(
            "{tables_left_out} more tables were left out: this project has used its free tables. Add a payment method under Project Settings > Billing and Invoices > Billing to watch them."
        ));
    }

    write_metric_rows(
        ctx.writer,
        store.project_id,
        &metric_rows,
        &DATA_OBSERVABILITY_METRICS,
        METRIC_ROWS_PER_INSERT,
    )
    .await
    .map_err(|e| e.0)?;
    result.metric_rows = metric_rows.len();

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
    update_store_table_health_status(ctx.pool, store.id, snapshot, seen_keys.len(), collected_at)
        .await?;
    Ok(result)
}

async fn mark_dropped_assets(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    existing: &[ExistingAsset],
    seen_keys: &HashSet<String>,
    forgotten_keys: &HashSet<String>,
    collected_at: DateTime<Utc>,
) -> usize {
    let mut dropped = 0usize;
    for asset in existing {
        if asset.key.is_empty()
            || asset.previous.is_dropped
            || seen_keys.contains(&asset.key)
            || forgotten_keys.contains(&asset.key)
        {
            continue;
        }
        let marked = sqlx::query(
            r#"UPDATE "DataAsset"
               SET "isDropped" = true, "droppedAt" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(asset.previous.id)
        .bind(collected_at)
        .execute(ctx.pool)
        .await;
        if let Err(error) = marked {
            tracing::error!(
                "Data Observability: could not mark table {} of store {} dropped: {error}",
                asset.key,
                store.id
            );
            continue;
        }
        let markdown = FeedMarkdown::template(
            &["**", "** is gone from ", "."],
            &[
                MarkdownArg::Text(&asset.key),
                MarkdownArg::Text(&store.name),
            ],
        );
        write_feed_item(
            ctx.service,
            store.project_id,
            asset.previous.id,
            "AssetDropped",
            RED_500,
            markdown.as_str(),
            collected_at,
        )
        .await;
        dropped += 1;
    }
    dropped
}

async fn record_optional_lineage_and_spend(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    snapshot: &TableHealthSnapshot,
    existing: &[ExistingAsset],
    forgotten_keys: &HashSet<String>,
    asset_id_by_key: &mut HashMap<String, Uuid>,
    collected_at: DateTime<Utc>,
) {
    // A storage path has no lineage: only a database's own catalog does.
    if let (Some(lineage), true) = (&snapshot.lineage, snapshot.engine != "storage") {
        // A cut table list leaves tables out that are still there.
        if !snapshot.is_complete {
            for asset in existing {
                if !asset.key.is_empty()
                    && !asset.previous.is_dropped
                    && !forgotten_keys.contains(&asset.key)
                {
                    asset_id_by_key
                        .entry(asset.key.clone())
                        .or_insert(asset.previous.id);
                }
            }
        }
        // Lineage is extra: one that cannot be kept never fails the collection.
        if let Err(error) = record_collected_lineage(
            ctx.pool,
            ctx.service,
            store.project_id,
            &snapshot.engine,
            snapshot
                .target
                .as_ref()
                .and_then(|t| t.database_name.as_deref()),
            lineage,
            snapshot.is_view_lineage_complete,
            asset_id_by_key,
            collected_at,
        )
        .await
        {
            tracing::error!(
                "Data Observability: could not record the lineage of store {}: {error}",
                store.id
            );
        }
    }

    // Spend is extra too: what cannot be kept never fails the collection.
    if let Some(spend) = &snapshot.spend {
        if let Err(error) = record_warehouse_spend(
            ctx.pool,
            ctx.service,
            store.project_id,
            store.id,
            spend,
            asset_id_by_key,
            collected_at,
        )
        .await
        {
            tracing::error!(
                "Data Observability: could not record the spend of store {}: {error}",
                store.id
            );
        }
    }
}

async fn update_store_table_health_status(
    pool: &PgPool,
    store_id: Uuid,
    snapshot: &TableHealthSnapshot,
    asset_count: usize,
    collected_at: DateTime<Utc>,
) -> Result<(), String> {
    let now = Utc::now();
    let message = (!snapshot.warnings.is_empty())
        .then(|| utf16_prefix(&snapshot.warnings.join("\n"), MAX_MESSAGE_LENGTH).to_string());
    let update_skipped = snapshot.skipped_tables.is_some();
    let skipped_json = snapshot
        .skipped_tables
        .as_ref()
        .and_then(|opt| opt.as_ref())
        .map(|s| s.to_json());
    sqlx::query(
        r#"UPDATE "DataStore"
           SET "tableHealthCollectedAt" = $2,
               "tableHealthAttemptedAt" = $3,
               "tableHealthStatus" = $4,
               "tableHealthMessage" = $5,
               "tableHealthAssetCount" = $6,
               "tableHealthTarget" = COALESCE($7, "tableHealthTarget"),
               "tableHealthSkippedTables" = CASE WHEN $8 THEN $9 ELSE "tableHealthSkippedTables" END,
               "nextTableHealthCollectionAt" = $10,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .bind(collected_at)
    .bind(now)
    .bind(TABLE_HEALTH_COLLECTED)
    .bind(message)
    .bind(i32::try_from(asset_count).unwrap_or(i32::MAX))
    .bind(snapshot.target.as_ref().map(TableHealthTarget::to_json))
    .bind(update_skipped)
    .bind(skipped_json)
    .bind(next_collection_time(
        now,
        TABLE_HEALTH_COLLECTION_INTERVAL_IN_MINUTES,
    ))
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

const TABLES_FORGOTTEN_PER_DELETE: usize = 100;

/// Soft-deletes previously watched tables that the engine says still exist but are no longer
/// watched (`forgetUnwatchedTables`, `#12552`).
async fn forget_unwatched_tables(
    pool: &PgPool,
    store: &IngestStore,
    existing: &[ExistingAsset],
    seen_keys: &HashSet<String>,
    unwatched: Option<&[UnwatchedTable]>,
) -> (HashSet<String>, usize) {
    let mut forgotten = HashSet::new();
    let mut deleted = 0usize;
    let Some(unwatched) = unwatched else {
        return (forgotten, deleted);
    };
    if unwatched.is_empty() {
        return (forgotten, deleted);
    }
    let unwatched_keys: HashSet<String> = unwatched
        .iter()
        .map(|t| data_table_key(&t.schema, &t.name))
        .collect();
    let mut ids = Vec::new();
    for asset in existing {
        if !asset.key.is_empty()
            && unwatched_keys.contains(&asset.key)
            && !seen_keys.contains(&asset.key)
        {
            ids.push(asset.previous.id);
            forgotten.insert(asset.key.clone());
        }
    }
    for batch in ids.chunks(TABLES_FORGOTTEN_PER_DELETE) {
        let res = sqlx::query(
            r#"UPDATE "DataAsset"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "dataStoreId" = $2
                 AND "_id" = ANY($3) AND "deletedAt" IS NULL"#,
        )
        .bind(store.project_id)
        .bind(store.id)
        .bind(batch)
        .execute(pool)
        .await;
        match res {
            Ok(_) => deleted += batch.len(),
            Err(error) => {
                tracing::error!(
                    "Data Observability: could not forget {} tables of store {} that are no longer watched: {error}",
                    batch.len(),
                    store.id
                );
            }
        }
    }
    (forgotten, deleted)
}

/// `TableHealthIngest.recordFailure`: the store says why, and when, and is tried again in
/// fifteen minutes. The reason is logged too; it is never a credential.
pub async fn record_failure(pool: &PgPool, store_id: Uuid, error: &str) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    let message = utf16_prefix(error, MAX_MESSAGE_LENGTH).to_string();
    tracing::warn!("Data Observability: the collection of store {store_id} failed: {message}");
    sqlx::query(
        r#"UPDATE "DataStore"
           SET "tableHealthStatus" = $2,
               "tableHealthMessage" = $3,
               "tableHealthAttemptedAt" = $4,
               "nextTableHealthCollectionAt" = $5,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .bind(TABLE_HEALTH_FAILED)
    .bind(message)
    .bind(now)
    .bind(now + Duration::minutes(FAILED_COLLECTION_RETRY_IN_MINUTES))
    .execute(pool)
    .await?;
    Ok(())
}

/// Only when there is something to add: most collections find no new column.
async fn write_new_personal_data_columns(
    pool: &PgPool,
    store: &IngestStore,
    found: &[NewPersonalDataColumn],
    collected_at: DateTime<Utc>,
) {
    if found.is_empty() {
        return;
    }
    let written = async {
        let previous: Option<Value> = sqlx::query_scalar(
            r#"SELECT "newPersonalDataColumns" FROM "DataStore" WHERE "_id" = $1"#,
        )
        .bind(store.id)
        .fetch_optional(pool)
        .await?
        .flatten();
        let merged = merge_new_personal_data_columns(previous.as_ref(), found, collected_at);
        sqlx::query(
            r#"UPDATE "DataStore"
               SET "newPersonalDataColumns" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(store.id)
        .bind(json!(merged))
        .execute(pool)
        .await?;
        Ok::<(), sqlx::Error>(())
    }
    .await;
    if let Err(error) = written {
        tracing::error!(
            "Data Observability: could not keep the new personal data columns of store {}: {error}",
            store.id
        );
    }
}

/// `formatDatabaseEndpoint`: `host[:port]`, the host lower case, an IPv6 one in brackets.
pub fn format_database_endpoint(host: &str, port: Option<u16>) -> String {
    let host = ou_database_agent::js::js_trim(host).to_lowercase();
    let (host, instance) = match host.split_once('\\') {
        Some((host, instance)) => (host.to_string(), instance.to_string()),
        None => (host, String::new()),
    };
    let host_part = format!(
        "{}{}",
        if host.contains(':') {
            format!("[{host}]")
        } else {
            host
        },
        if instance.is_empty() {
            String::new()
        } else {
            format!("\\{instance}")
        }
    );
    match port.filter(|p| *p >= 1) {
        Some(port) => format!("{host_part}:{port}"),
        None => host_part,
    }
}

/// `linkDatabaseServer`: the Database product's server this store's database runs on, by the
/// address the collection read - asked only until it is known; one that fails leaves the
/// collection as it was.
async fn link_database_server(
    pool: &PgPool,
    store: &IngestStore,
    target: Option<&TableHealthTarget>,
) {
    let Some(host) = target
        .and_then(|t| t.host.as_deref())
        .filter(|h| !h.is_empty())
    else {
        return;
    };
    let endpoint = format_database_endpoint(host, target.and_then(|t| t.port));
    let linked = async {
        let current: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "databaseServerId" FROM "DataStore" WHERE "_id" = $1"#,
        )
        .bind(store.id)
        .fetch_optional(pool)
        .await?
        .flatten();
        if current.is_some() {
            return Ok(());
        }
        let server: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "databaseServerId" FROM "DatabaseServerEndpoint"
               WHERE "projectId" = $1 AND "endpoint" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(store.project_id)
        .bind(&endpoint)
        .fetch_optional(pool)
        .await?
        .flatten();
        if let Some(server) = server {
            sqlx::query(
                r#"UPDATE "DataStore" SET "databaseServerId" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
            )
            .bind(store.id)
            .bind(server)
            .execute(pool)
            .await?;
        }
        Ok::<(), sqlx::Error>(())
    }
    .await;
    if let Err(error) = linked {
        tracing::debug!(
            "Data Observability: could not link store {} to its database server: {error}",
            store.id
        );
    }
}

/// `getCollectedEdgeKey`: a pipeline's edge ends in its id, so these never meet one.
fn collected_edge_key(source: &str, upstream: Uuid, downstream: Uuid) -> String {
    format!(
        "{upstream}:{downstream}:{}",
        if source == "Query History" {
            "query"
        } else {
            "view"
        }
    )
}

struct ResolvedEdge {
    source: String,
    upstream: Uuid,
    downstream: Uuid,
    last_seen_at: DateTime<Utc>,
    seen_by: Option<String>,
    column_mappings: Vec<ColumnMapping>,
}

struct ProjectCatalogRow {
    store_kind: String,
    database_name: Option<String>,
    asset_id: Uuid,
    schema_name: String,
    table_name: String,
}

fn engine_kind_for_cross_database_lineage(engine: &str) -> Option<&'static str> {
    match engine {
        "bigquery" => Some("Google BigQuery Dataset"),
        "databricks" => Some("Databricks"),
        "snowflake" => Some("Snowflake"),
        "clickhouse" => Some("ClickHouse"),
        "athena" => Some("Amazon Athena"),
        _ => None,
    }
}

async fn load_project_catalog(
    pool: &PgPool,
    project_id: Uuid,
    store_kind: &str,
) -> Result<Vec<ProjectCatalogRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT da."_id" AS asset_id, da."schemaName", da."name",
                  ds."kind", ds."tableHealthTarget"
           FROM "DataAsset" da
           INNER JOIN "DataStore" ds ON ds."_id" = da."dataStoreId"
           WHERE da."projectId" = $1
             AND da."deletedAt" IS NULL
             AND da."isDropped" = false
             AND ds."deletedAt" IS NULL
             AND ds."isArchived" = false
             AND ds."kind" = $2"#,
    )
    .bind(project_id)
    .bind(store_kind)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let target: Option<Value> = row.try_get("tableHealthTarget")?;
        let database_name = target
            .as_ref()
            .and_then(|t| t.get("databaseName"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        out.push(ProjectCatalogRow {
            store_kind: row.try_get("kind")?,
            database_name,
            asset_id: row.try_get("asset_id")?,
            schema_name: row
                .try_get::<Option<String>, _>("schemaName")?
                .unwrap_or_default()
                .to_lowercase(),
            table_name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default()
                .to_lowercase(),
        });
    }
    Ok(out)
}

fn match_cross_database_upstream(
    catalog: &[ProjectCatalogRow],
    engine: &str,
    edge: &CollectedLineageEdge,
) -> Option<Uuid> {
    let target_kind = engine_kind_for_cross_database_lineage(engine)?;
    let want_schema = edge.upstream_schema.trim().to_lowercase();
    let want_table = edge.upstream_table.trim().to_lowercase();
    if want_schema.is_empty() || want_table.is_empty() {
        return None;
    }

    // Mirrors `CollectedLineage.getUpstreamDataset` + `DatasetMatching.matchDataset`:
    // - BigQuery / Databricks / Snowflake match against `upstream_database` (must equal the
    //   candidate store's `databaseName`; multiple stores sharing the same database/project name
    //   disambiguate by `(schema, table)`).
    // - Athena matches `upstream_schema` as both `databaseName` and `schema`.
    // - ClickHouse matches `upstream_schema` as `databaseName` (or a server-wide store with
    //   `databaseName = None`) and `schema`.
    let (want_db, allow_server_wide) = match engine {
        "bigquery" | "databricks" | "snowflake" => {
            let db = edge
                .upstream_database
                .as_deref()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())?;
            (db, false)
        }
        "athena" => (want_schema.clone(), false),
        "clickhouse" => (want_schema.clone(), true),
        _ => return None,
    };

    let mut matches = catalog.iter().filter(|row| {
        if row.store_kind != target_kind {
            return false;
        }
        if row.schema_name != want_schema || row.table_name != want_table {
            return false;
        }
        match row.database_name.as_deref() {
            Some(store_db) => store_db == want_db,
            None => allow_server_wide,
        }
    });
    let first = matches.next()?;
    // Ambiguous match across two stores: refuse to guess.
    matches.next().is_none().then_some(first.asset_id)
}

/// `CollectedLineage.record`: the lineage a database says, kept as edges - once per pair and
/// source, written only when it changes; when every view was read, a view edge no longer
/// reported is deleted.
#[allow(clippy::too_many_arguments)]
async fn record_collected_lineage(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    engine: &str,
    database_name: Option<&str>,
    lineage: &[CollectedLineageEdge],
    is_view_lineage_complete: bool,
    asset_id_by_key: &HashMap<String, Uuid>,
    collected_at: DateTime<Utc>,
) -> Result<(), String> {
    let own_database = database_name.unwrap_or_default().to_lowercase();
    let mut catalog: Option<Vec<ProjectCatalogRow>> = None;
    let mut edges: Vec<ResolvedEdge> = Vec::new();

    for edge in lineage {
        let Some(downstream) = asset_id_by_key
            .get(&data_table_key(
                &edge.downstream_schema,
                &edge.downstream_table,
            ))
            .copied()
        else {
            continue;
        };
        let is_own = edge
            .upstream_database
            .as_deref()
            .is_none_or(|db| db.is_empty() || db.to_lowercase() == own_database);
        let mut upstream = is_own
            .then(|| {
                asset_id_by_key
                    .get(&data_table_key(&edge.upstream_schema, &edge.upstream_table))
                    .copied()
            })
            .flatten();

        if upstream.is_none() {
            if let Some(kind) = engine_kind_for_cross_database_lineage(engine) {
                if catalog.is_none() {
                    catalog = Some(
                        load_project_catalog(pool, project_id, kind)
                            .await
                            .map_err(|e| e.to_string())?,
                    );
                }
                if let Some(rows) = &catalog {
                    upstream = match_cross_database_upstream(rows, engine, edge);
                }
            }
        }

        let Some(upstream) = upstream.filter(|id| *id != downstream) else {
            continue;
        };
        edges.push(ResolvedEdge {
            source: edge.source.clone(),
            upstream,
            downstream,
            last_seen_at: match edge.seconds_since_seen {
                Some(since) => collected_at - seconds(since),
                None => collected_at,
            },
            seen_by: edge.seen_by.clone(),
            column_mappings: edge.column_mappings.clone(),
        });
    }
    let downstream_ids: Vec<Uuid> = if is_view_lineage_complete {
        asset_id_by_key.values().copied().collect()
    } else {
        edges.iter().map(|edge| edge.downstream).collect()
    };
    if downstream_ids.is_empty() {
        return Ok(());
    }
    // Two rows of one pair keep the later sighting and merged column mappings.
    let mut by_key: BTreeMap<String, ResolvedEdge> = BTreeMap::new();
    for edge in edges {
        let key = collected_edge_key(&edge.source, edge.upstream, edge.downstream);
        match by_key.get_mut(&key) {
            Some(known) => {
                let merged = if edge.column_mappings.is_empty() {
                    known.column_mappings.clone()
                } else {
                    let edge_json = mappings_json(&edge.column_mappings);
                    merge_column_mappings(&known.column_mappings, Some(&edge_json))
                };
                if edge.last_seen_at > known.last_seen_at {
                    known.last_seen_at = edge.last_seen_at;
                    known.seen_by = edge.seen_by.or_else(|| known.seen_by.take());
                }
                known.column_mappings = merged;
            }
            None => {
                by_key.insert(key, edge);
            }
        }
    }
    let kept_rows = sqlx::query(
        r#"SELECT "_id", "edgeKey", "source", "lastSeenAt", "seenBy", "columnMappings"
           FROM "DataAssetLineage"
           WHERE "projectId" = $1 AND "downstreamDataAssetId" = ANY($2)
             AND "source" = ANY($3) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&downstream_ids)
    .bind(vec![
        "Query History".to_string(),
        "View Definition".to_string(),
    ])
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    struct KeptEdge {
        id: Uuid,
        source: String,
        last_seen_at: DateTime<Utc>,
        seen_by: Option<String>,
        column_mappings: Vec<ColumnMapping>,
    }
    let mut kept: HashMap<String, KeptEdge> = HashMap::new();
    for row in &kept_rows {
        let key: Option<String> = row.try_get("edgeKey").map_err(|e| e.to_string())?;
        let seen: Option<DateTime<Utc>> = row.try_get("lastSeenAt").map_err(|e| e.to_string())?;
        let (Some(key), Some(seen)) = (key, seen) else {
            continue;
        };
        let raw_mappings: Option<Value> =
            row.try_get("columnMappings").map_err(|e| e.to_string())?;
        let mappings = raw_mappings
            .as_ref()
            .map(read_column_mappings)
            .unwrap_or_default();
        kept.insert(
            key,
            KeptEdge {
                id: row.try_get("_id").map_err(|e| e.to_string())?,
                source: row
                    .try_get::<Option<String>, _>("source")
                    .map_err(|e| e.to_string())?
                    .unwrap_or_else(|| "Pipeline".to_string()),
                last_seen_at: seen,
                seen_by: row.try_get("seenBy").map_err(|e| e.to_string())?,
                column_mappings: mappings,
            },
        );
    }
    let table = find_table("DataAssetLineage").ok_or("The DataAssetLineage table is unknown.")?;
    for (key, edge) in &by_key {
        match kept.get(key) {
            None => {
                let mut data = Map::new();
                data.insert("projectId".to_string(), json!(project_id.to_string()));
                data.insert(
                    "upstreamDataAssetId".to_string(),
                    json!(edge.upstream.to_string()),
                );
                data.insert(
                    "downstreamDataAssetId".to_string(),
                    json!(edge.downstream.to_string()),
                );
                data.insert("edgeKey".to_string(), json!(key));
                data.insert("source".to_string(), json!(edge.source));
                data.insert("firstSeenAt".to_string(), json!(iso(edge.last_seen_at)));
                data.insert("lastSeenAt".to_string(), json!(iso(edge.last_seen_at)));
                if !edge.column_mappings.is_empty() {
                    data.insert(
                        "columnMappings".to_string(),
                        mappings_json(&edge.column_mappings),
                    );
                }
                if let Some(seen_by) = &edge.seen_by {
                    data.insert("seenBy".to_string(), json!(seen_by));
                }
                // Another collection of the project kept it first (the key is unique).
                if let Err(error) = service
                    .create(table, data, &InteractionProps::root(), Vec::new())
                    .await
                {
                    tracing::debug!(
                        "Data Observability: lineage edge {key} was not created: {error}"
                    );
                }
            }
            Some(existing) => {
                let precision = if edge.source == "Query History" {
                    QUERY_EDGE_SEEN_PRECISION_IN_SECONDS
                } else {
                    VIEW_EDGE_SEEN_PRECISION_IN_SECONDS
                };
                let edge_json = mappings_json(&edge.column_mappings);
                let merged_mappings =
                    merge_column_mappings(&existing.column_mappings, Some(&edge_json));
                let has_new_columns = merged_mappings != existing.column_mappings;
                if has_new_columns
                    || (edge.last_seen_at - existing.last_seen_at).num_milliseconds()
                        >= precision * 1000
                {
                    let updated_mappings = has_new_columns.then(|| mappings_json(&merged_mappings));
                    sqlx::query(
                        r#"UPDATE "DataAssetLineage"
                           SET "lastSeenAt" = $2,
                               "seenBy" = $3,
                               "columnMappings" = COALESCE($4, "columnMappings"),
                               "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(existing.id)
                    .bind(edge.last_seen_at.max(existing.last_seen_at))
                    .bind(edge.seen_by.clone().or_else(|| existing.seen_by.clone()))
                    .bind(updated_mappings)
                    .execute(pool)
                    .await
                    .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    if is_view_lineage_complete {
        let gone: Vec<Uuid> = kept
            .iter()
            .filter(|(key, existing)| {
                existing.source == "View Definition" && !by_key.contains_key(*key)
            })
            .map(|(_, existing)| existing.id)
            .collect();
        if !gone.is_empty() {
            sqlx::query(
                r#"UPDATE "DataAssetLineage" SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&gone)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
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
            reads: ReadState::default(),
            row_count_change_tolerance_percent: None,
            entity_set_name: None,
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
        let plan = plan_asset_update(Some(&known), &table(Some(10), Some(7)), now, None);
        assert_eq!(
            (plan.last_changed_at, plan.update_interval_in_seconds),
            (Some(now), Some(3600))
        );
        assert!(plan.needs_write);
        let still = plan_asset_update(Some(&known), &table(Some(10), Some(5)), now, None);
        assert!(!still.needs_write);
        Ok(())
    }

    #[test]
    fn the_metrics_of_a_table_leave_out_what_is_not_known() -> Result<(), chrono::ParseError> {
        let now = DateTime::parse_from_rfc3339("2026-01-01T01:00:00Z")?.to_utc();
        let plan = plan_asset_update(None, &table(Some(2000), Some(1)), now, None);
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
            reads: ReadState::default(),
            row_count_change_tolerance_percent: None,
            entity_set_name: None,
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
}
