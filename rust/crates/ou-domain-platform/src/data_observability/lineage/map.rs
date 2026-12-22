//! The project's lineage map, read (Node's `DataLineageMap.ts`, at `9d77202ce4e`).
//!
//! Two bounded reads say what flows there are: lineage rows (`DataAssetLineage`) and rows of
//! services reading and writing tables (`DataAssetUsage`), each at most a few thousand, newest
//! first; [`choose_flows`] keeps as many as one map draws, then only the tables, pipelines and
//! dashboards on it are read - with the table drawing's own reads, so a card says how its table
//! or pipeline is now the way it does there.
//!
//! A map that starts somewhere - one database, one BI tool, or a search of the whole project -
//! reads the rows of the tables it starts from; a reader limited to some of the project's tables
//! starts from the ones they may read. In the room left go the BI dashboards no flow draws: those
//! on watched tables nothing else touches, and those on no watched table, with the datasets and
//! data sources their tool says they are built on. Every read is the project's own, and of what
//! its reader may read: a row naming a table or pipeline they may not read is left out, so they
//! are never told of one - not by name, and not in how many tables the map left out.

use crate::data_observability::attention::find;
use crate::data_observability::bi_lineage::{
    is_bi_tool_off_tables, read_bi_lineage_summary, read_dashboard_upstream, DashboardUpstream,
};
use crate::data_observability::js::opt_to_ms;
use crate::data_observability::lineage::columns::ColumnMapping;
use crate::data_observability::lineage::map_choice::{
    assemble_map, choose_bi_dashboards, choose_flows, BiChoice, BiDashboardBudget, MapDashboardRow,
    MapParts, MapRequest, UsageRow, MAX_DATA_LINEAGE_MAP_BI_DASHBOARD_ROWS,
    MAX_DATA_LINEAGE_MAP_BI_TOOLS, MAX_DATA_LINEAGE_MAP_DASHBOARDS,
    MAX_DATA_LINEAGE_MAP_FOCUS_TABLES, MAX_DATA_LINEAGE_MAP_LINEAGE_ROWS,
    MAX_DATA_LINEAGE_MAP_NODES, MAX_DATA_LINEAGE_MAP_SEARCH_MATCHES,
    MAX_DATA_LINEAGE_MAP_USAGE_ROWS,
};
use crate::data_observability::lineage::readable::{Readable, ReadableCache, ScopedReader};
use crate::data_observability::lineage::reader::{
    DashboardRow, Direction, EdgeRow, LineageReader, PgLineageReader, PipelineRow, TablePair,
    TableRow, READ_CHUNK,
};
use crate::data_observability::lineage::types::LineageSource;
use crate::data_observability::lineage::LineageDesk;
use crate::data_observability::read_scope::{any_of, db, query, row};
use crate::data_observability::stores::{compare_names, text_or_none};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::query::escape_like_literal;
use ou_db_pg::DbError;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most dashboards whose built-on text holds a search, read to find those whose datasets or
/// data sources it names.
const MAX_DASHBOARDS_SEARCHED_BY_UPSTREAM: i64 = 500;

/// `ILIKE`'s pattern of a text holding `words`, as a search's `Search` matches it.
fn holding(words: &str) -> String {
    format!("%{}%", escape_like_literal(words))
}

fn limit_of(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

/// Where the map reads its flows from (`DataLineageMapFlowReader`).
#[async_trait]
pub trait FlowReader: Send + Sync {
    /// Lineage rows, the newest first.
    async fn read_lineage(&self, limit: usize) -> Result<Vec<EdgeRow>, DbError>;
    /// Services reading and writing tables, the newest first.
    async fn read_usages(&self, limit: usize) -> Result<Vec<UsageRow>, DbError>;
    /// The BI dashboards to draw in the room the flows leave; none from a reader that has none.
    async fn read_bi_dashboards(
        &self,
        limit: usize,
    ) -> Result<Option<Vec<MapDashboardRow>>, DbError>;
    /// The dashboards a search names, the closest first; none from a reader that has none.
    async fn read_named_dashboards(
        &self,
        limit: usize,
    ) -> Result<Option<Vec<MapDashboardRow>>, DbError>;
}

type LineageColumns = (
    Uuid,
    Option<Uuid>,
    Uuid,
    Option<Uuid>,
    Option<String>,
    Option<DateTime<Utc>>,
);

fn lineage_row((_, upstream, downstream, pipeline, source, seen): LineageColumns) -> EdgeRow {
    EdgeRow {
        upstream_data_asset_id: upstream,
        downstream_data_asset_id: downstream,
        data_pipeline_id: pipeline,
        source: LineageSource::read(source.as_deref()),
        last_seen_at: opt_to_ms(seen),
    }
}

type UsageColumns = (
    Uuid,
    Uuid,
    Option<Uuid>,
    Option<String>,
    Option<String>,
    Option<Value>,
    Option<DateTime<Utc>>,
);

/// A service's read or write of a table, as the map reads it (`toUsageRow`): none for an access
/// it does not know.
fn usage_row((_, table, service, name, kind, operations, seen): UsageColumns) -> Option<UsageRow> {
    let is_write = match kind.as_deref() {
        Some("Write") => true,
        Some("Read") => false,
        _ => return None,
    };
    Some(UsageRow {
        data_asset_id: table,
        service_id: service,
        service_name: name.unwrap_or_default(),
        is_write,
        operations: operations
            .as_ref()
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|operation| !operation.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        last_seen_at: opt_to_ms(seen),
    })
}

const LINEAGE_COLUMNS: &str = r#""_id", "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "source", "lastSeenAt""#;
const USAGE_COLUMNS: &str =
    r#""_id", "dataAssetId", "serviceId", "serviceName", "accessKind", "operations", "lastSeenAt""#;

/// A BI dashboard as the map draws it, with what orders it.
struct BiDashboard {
    row: MapDashboardRow,
    table_count: Option<i32>,
    view_count: Option<i32>,
}

type BiColumns = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Value>,
    Option<i32>,
    Option<i32>,
    Vec<Uuid>,
);

/// What a dashboard is drawn with: its watched tables, what its tool says it is built on, and
/// what orders it.
const BI_DASHBOARD_COLUMNS: &str = r#"d."_id", d."name", d."tool", d."url", d."upstream", d."tableCount", d."viewCount",
    ARRAY(SELECT r."dataAssetId" FROM "DataDashboardDataAsset" r
          INNER JOIN "DataAsset" a ON a."_id" = r."dataAssetId" AND a."deletedAt" IS NULL
          WHERE r."dataDashboardId" = d."_id" ORDER BY r."dataAssetId") AS "tables""#;

/// Those on the most watched tables first, then the most viewed, then by name.
const BI_DASHBOARD_ORDER: &str =
    r#"d."tableCount" DESC, d."viewCount" DESC, d."name" ASC, d."_id" ASC"#;

fn bi_dashboard((id, name, tool, url, upstream, tables, views, assets): BiColumns) -> BiDashboard {
    BiDashboard {
        row: MapDashboardRow {
            data_dashboard_id: id,
            name: name.unwrap_or_default(),
            tool: text_or_none(tool.as_deref()).map(str::to_string),
            url: text_or_none(url.as_deref()).map(str::to_string),
            data_asset_ids: assets,
            upstream: read_dashboard_upstream(upstream.as_ref()),
        },
        table_count: tables,
        view_count: views,
    }
}

/// `compareBiDashboards`: the most watched tables, then the most viewed, then by name.
fn compare_bi_dashboards(a: &BiDashboard, b: &BiDashboard) -> std::cmp::Ordering {
    b.table_count
        .unwrap_or(0)
        .cmp(&a.table_count.unwrap_or(0))
        .then(b.view_count.unwrap_or(0).cmp(&a.view_count.unwrap_or(0)))
        .then_with(|| compare_names(&a.row.name, &b.row.name))
}

/// The project's newest rows: a whole map (`getDatabaseFlowReader`).
struct DatabaseFlows<'a> {
    pool: &'a PgPool,
    project_id: Uuid,
}

#[async_trait]
impl FlowReader for DatabaseFlows<'_> {
    async fn read_lineage(&self, limit: usize) -> Result<Vec<EdgeRow>, DbError> {
        let sql = format!(
            r#"SELECT {LINEAGE_COLUMNS} FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $2"#
        );
        let found: Vec<LineageColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(limit_of(limit))
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
        Ok(found.into_iter().map(lineage_row).collect())
    }

    async fn read_usages(&self, limit: usize) -> Result<Vec<UsageRow>, DbError> {
        let sql = format!(
            r#"SELECT {USAGE_COLUMNS} FROM "DataAssetUsage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $2"#
        );
        let found: Vec<UsageColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(limit_of(limit))
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
        Ok(found.into_iter().filter_map(usage_row).collect())
    }

    async fn read_bi_dashboards(
        &self,
        limit: usize,
    ) -> Result<Option<Vec<MapDashboardRow>>, DbError> {
        let connections: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataBiConnection"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "name" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(self.project_id)
        .bind(MAX_DATA_LINEAGE_MAP_BI_TOOLS)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let read = |connection: Option<Uuid>, limit: usize| {
            let sql = format!(
                r#"SELECT {BI_DASHBOARD_COLUMNS} FROM "DataDashboard" d
                   WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
                     AND ($2::uuid IS NULL OR d."dataBiConnectionId" = $2)
                   ORDER BY {BI_DASHBOARD_ORDER} LIMIT $3"#
            );
            async move {
                let found: Vec<BiColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(self.project_id)
                    .bind(connection)
                    .bind(limit_of(limit))
                    .fetch_all(self.pool)
                    .await
                    .map_err(db)?;
                Ok::<Vec<BiDashboard>, DbError>(found.into_iter().map(bi_dashboard).collect())
            }
        };
        if connections.len() <= 1 {
            let found = read(None, limit).await?;
            return Ok(Some(
                found.into_iter().map(|dashboard| dashboard.row).collect(),
            ));
        }
        // Several BI tools: a fair slice of each, so one high-volume tool cannot fill the whole
        // read and starve the others.
        let fair = limit.div_ceil(connections.len()) + 1;
        let per_connection = limit.min(fair.max(MAX_DATA_LINEAGE_MAP_DASHBOARDS + 1));
        let mut groups: Vec<Vec<BiDashboard>> = Vec::new();
        for connection in &connections {
            groups.push(read(Some(*connection), per_connection).await?);
        }
        let longest = groups.iter().map(Vec::len).max().unwrap_or(0);
        let mut seen = HashSet::new();
        let mut interleaved = Vec::new();
        'rounds: for index in 0..longest {
            for group in &groups {
                let Some(dashboard) = group.get(index) else {
                    continue;
                };
                if !seen.insert(dashboard.row.data_dashboard_id) {
                    continue;
                }
                interleaved.push(dashboard.row.clone());
                if interleaved.len() >= limit {
                    break 'rounds;
                }
            }
        }
        Ok(Some(interleaved))
    }

    async fn read_named_dashboards(
        &self,
        _limit: usize,
    ) -> Result<Option<Vec<MapDashboardRow>>, DbError> {
        Ok(None)
    }
}

/// What a map that starts somewhere reads the flows of (`DataLineageMapFocus`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapFocus {
    /// The tables: their rows each way, and the services reading and writing them.
    pub data_asset_ids: Vec<Uuid>,
    /// The pipelines a search names: their own rows.
    pub data_pipeline_ids: Vec<Uuid>,
    /// The BI dashboards a search names, the closest first.
    pub data_dashboard_ids: Vec<Uuid>,
    /// One BI tool's connection when the map starts from that BI tool.
    pub data_bi_connection_id: Option<Uuid>,
    /// A BI tool focus further narrowed by a database or search.
    pub is_bi_connection_narrowed: bool,
    /// More tables than one map reads the flows of.
    pub is_truncated: bool,
}

/// Rows read in several reads, each once, the newest first, at most `limit` (`newestOf`).
fn newest_of<T: Clone>(rows: Vec<(Uuid, T, i64)>, limit: usize) -> Vec<T> {
    let mut seen = HashSet::new();
    let mut kept: Vec<(T, i64)> = rows
        .into_iter()
        .filter(|(id, ..)| seen.insert(*id))
        .map(|(_, row, at)| (row, at))
        .collect();
    kept.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
    kept.into_iter().take(limit).map(|(row, _)| row).collect()
}

fn time_of(at: Option<DateTime<Utc>>) -> i64 {
    at.map_or(0, |at| at.timestamp_millis())
}

/// The rows of the tables and pipelines a map starts from (`getFocusedFlowReader`).
struct FocusedFlows<'a> {
    pool: &'a PgPool,
    project_id: Uuid,
    focus: &'a MapFocus,
}

#[async_trait]
impl FlowReader for FocusedFlows<'_> {
    async fn read_lineage(&self, limit: usize) -> Result<Vec<EdgeRow>, DbError> {
        let mut rows: Vec<(Uuid, EdgeRow, i64)> = Vec::new();
        let mut keep = |found: Vec<LineageColumns>| {
            for columns in found {
                let id = columns.0;
                let row = lineage_row(columns);
                let at = time_of(row.last_seen_at);
                rows.push((id, row, at));
            }
        };
        for ids in self.focus.data_asset_ids.chunks(READ_CHUNK) {
            // What builds each table, then what each table builds.
            for column in ["downstreamDataAssetId", "upstreamDataAssetId"] {
                let sql = format!(
                    r#"SELECT {LINEAGE_COLUMNS} FROM "DataAssetLineage"
                       WHERE "projectId" = $1 AND "{column}" = ANY($2) AND "deletedAt" IS NULL
                       ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $3"#
                );
                keep(
                    sqlx::query_as(sqlx::AssertSqlSafe(sql))
                        .bind(self.project_id)
                        .bind(ids)
                        .bind(limit_of(limit))
                        .fetch_all(self.pool)
                        .await
                        .map_err(db)?,
                );
            }
        }
        for ids in self.focus.data_pipeline_ids.chunks(READ_CHUNK) {
            let sql = format!(
                r#"SELECT {LINEAGE_COLUMNS} FROM "DataAssetLineage"
                   WHERE "projectId" = $1 AND "dataPipelineId" = ANY($2) AND "deletedAt" IS NULL
                   ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $3"#
            );
            keep(
                sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(self.project_id)
                    .bind(ids)
                    .bind(limit_of(limit))
                    .fetch_all(self.pool)
                    .await
                    .map_err(db)?,
            );
        }
        Ok(newest_of(rows, limit))
    }

    async fn read_usages(&self, limit: usize) -> Result<Vec<UsageRow>, DbError> {
        let mut rows: Vec<(Uuid, UsageRow, i64)> = Vec::new();
        for ids in self.focus.data_asset_ids.chunks(READ_CHUNK) {
            let sql = format!(
                r#"SELECT {USAGE_COLUMNS} FROM "DataAssetUsage"
                   WHERE "projectId" = $1 AND "dataAssetId" = ANY($2) AND "deletedAt" IS NULL
                   ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $3"#
            );
            let found: Vec<UsageColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(self.project_id)
                .bind(ids)
                .bind(limit_of(limit))
                .fetch_all(self.pool)
                .await
                .map_err(db)?;
            for columns in found {
                let id = columns.0;
                if let Some(row) = usage_row(columns) {
                    let at = time_of(row.last_seen_at);
                    rows.push((id, row, at));
                }
            }
        }
        Ok(newest_of(rows, limit))
    }

    async fn read_bi_dashboards(
        &self,
        limit: usize,
    ) -> Result<Option<Vec<MapDashboardRow>>, DbError> {
        // Focused on one BI tool alone: all its dashboards, those on no watched table too.
        if let Some(connection) = self
            .focus
            .data_bi_connection_id
            .filter(|_| !self.focus.is_bi_connection_narrowed)
        {
            let sql = format!(
                r#"SELECT {BI_DASHBOARD_COLUMNS} FROM "DataDashboard" d
                   WHERE d."projectId" = $1 AND d."dataBiConnectionId" = $2 AND d."deletedAt" IS NULL
                   ORDER BY {BI_DASHBOARD_ORDER} LIMIT $3"#
            );
            let found: Vec<BiColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(self.project_id)
                .bind(connection)
                .bind(limit_of(limit))
                .fetch_all(self.pool)
                .await
                .map_err(db)?;
            return Ok(Some(
                found
                    .into_iter()
                    .map(|columns| bi_dashboard(columns).row)
                    .collect(),
            ));
        }
        let mut found: Vec<BiDashboard> = Vec::new();
        let mut seen: HashSet<Uuid> = HashSet::new();
        for ids in self.focus.data_asset_ids.chunks(READ_CHUNK) {
            let sql = format!(
                r#"SELECT {BI_DASHBOARD_COLUMNS} FROM "DataDashboard" d
                   WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
                     AND ($2::uuid IS NULL OR d."dataBiConnectionId" = $2)
                     AND EXISTS (SELECT 1 FROM "DataDashboardDataAsset" r
                                 WHERE r."dataDashboardId" = d."_id" AND r."dataAssetId" = ANY($3))
                   ORDER BY {BI_DASHBOARD_ORDER} LIMIT $4"#
            );
            let rows: Vec<BiColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(self.project_id)
                .bind(self.focus.data_bi_connection_id)
                .bind(ids)
                .bind(limit_of(limit))
                .fetch_all(self.pool)
                .await
                .map_err(db)?;
            for dashboard in rows.into_iter().map(bi_dashboard) {
                if seen.insert(dashboard.row.data_dashboard_id) {
                    found.push(dashboard);
                }
            }
        }
        found.sort_by(compare_bi_dashboards);
        Ok(Some(
            found
                .into_iter()
                .take(limit)
                .map(|dashboard| dashboard.row)
                .collect(),
        ))
    }

    async fn read_named_dashboards(
        &self,
        limit: usize,
    ) -> Result<Option<Vec<MapDashboardRow>>, DbError> {
        let wanted: Vec<Uuid> = self
            .focus
            .data_dashboard_ids
            .iter()
            .copied()
            .take(limit)
            .collect();
        if wanted.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let sql = format!(
            r#"SELECT {BI_DASHBOARD_COLUMNS} FROM "DataDashboard" d
               WHERE d."projectId" = $1 AND d."_id" = ANY($2) AND d."deletedAt" IS NULL"#
        );
        let found: Vec<BiColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(&wanted)
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
        let mut by_id: HashMap<Uuid, MapDashboardRow> = found
            .into_iter()
            .map(|columns| {
                let dashboard = bi_dashboard(columns);
                (dashboard.row.data_dashboard_id, dashboard.row)
            })
            .collect();
        Ok(Some(
            wanted.iter().filter_map(|id| by_id.remove(id)).collect(),
        ))
    }
}

/// A reader of a drawing's details that draws no dashboard on the flows' tables: a map that starts
/// from one BI tool draws that tool's own dashboards alone.
struct WithoutDashboards<'a>(&'a dyn LineageReader);

#[async_trait]
impl LineageReader for WithoutDashboards<'_> {
    async fn read_edges(
        &self,
        direction: Direction,
        data_asset_ids: &[Uuid],
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError> {
        self.0.read_edges(direction, data_asset_ids, limit).await
    }

    async fn read_pipeline_edges(
        &self,
        data_pipeline_id: Uuid,
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError> {
        self.0.read_pipeline_edges(data_pipeline_id, limit).await
    }

    async fn read_tables(&self, data_asset_ids: &[Uuid]) -> Result<Vec<TableRow>, DbError> {
        self.0.read_tables(data_asset_ids).await
    }

    async fn read_pipelines(
        &self,
        data_pipeline_ids: &[Uuid],
    ) -> Result<Vec<PipelineRow>, DbError> {
        self.0.read_pipelines(data_pipeline_ids).await
    }

    async fn read_open_alert_counts(
        &self,
        data_asset_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, i64>, DbError> {
        self.0.read_open_alert_counts(data_asset_ids).await
    }

    async fn read_dashboards(
        &self,
        _data_asset_ids: &[Uuid],
        _limit: usize,
        _drawn: Option<&[Uuid]>,
    ) -> Result<(Vec<DashboardRow>, i64), DbError> {
        Ok((Vec::new(), 0))
    }

    async fn read_column_mappings(
        &self,
        pairs: &[TablePair],
        data_pipeline_id: Option<Uuid>,
    ) -> Result<HashMap<TablePair, Vec<ColumnMapping>>, DbError> {
        self.0.read_column_mappings(pairs, data_pipeline_id).await
    }

    fn reads_column_order(&self) -> bool {
        self.0.reads_column_order()
    }

    async fn read_column_order(&self, data_asset_id: Uuid) -> Result<Vec<String>, DbError> {
        self.0.read_column_order(data_asset_id).await
    }
}

/// A BI dashboard as its reader may see it: a reader limited to some tables is drawn a dashboard
/// their tables lead to, with only those tables, and none on no table they may read.
async fn readable_rows(
    cache: Option<&ReadableCache<'_>>,
    rows: Vec<MapDashboardRow>,
) -> Result<Vec<MapDashboardRow>, DbError> {
    let Some(cache) = cache else {
        return Ok(rows);
    };
    let ids: Vec<Uuid> = rows
        .iter()
        .flat_map(|row| row.data_asset_ids.iter().copied())
        .collect();
    cache.know_tables(&ids).await?;
    Ok(rows
        .into_iter()
        .map(|row| MapDashboardRow {
            data_asset_ids: row
                .data_asset_ids
                .iter()
                .copied()
                .filter(|id| cache.is_table(Some(*id)))
                .collect(),
            ..row
        })
        .filter(|row| !row.data_asset_ids.is_empty())
        .collect())
}

/// The map from its flows and the reads of its cards (`DataLineageMapReader.build`).
pub async fn build_map(
    flows: &dyn FlowReader,
    details: &dyn LineageReader,
    readable: Option<&dyn Readable>,
    is_focus_truncated: bool,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    // One more than kept, to know there were more.
    let lineage_read = flows
        .read_lineage(MAX_DATA_LINEAGE_MAP_LINEAGE_ROWS + 1)
        .await?;
    let usages_read = flows
        .read_usages(MAX_DATA_LINEAGE_MAP_USAGE_ROWS + 1)
        .await?;
    let had_more_rows = lineage_read.len() > MAX_DATA_LINEAGE_MAP_LINEAGE_ROWS
        || usages_read.len() > MAX_DATA_LINEAGE_MAP_USAGE_ROWS
        || is_focus_truncated;
    let mut lineage: Vec<EdgeRow> = lineage_read
        .into_iter()
        .take(MAX_DATA_LINEAGE_MAP_LINEAGE_ROWS)
        .collect();
    let mut usages: Vec<UsageRow> = usages_read
        .into_iter()
        .take(MAX_DATA_LINEAGE_MAP_USAGE_ROWS)
        .collect();
    let cache = readable.map(ReadableCache::new);
    if let Some(cache) = &cache {
        lineage = cache.keep_rows(lineage).await?;
        let tables: Vec<Uuid> = usages.iter().map(|usage| usage.data_asset_id).collect();
        let readable_tables: HashSet<Uuid> = cache.tables_of(&tables).await?.into_iter().collect();
        usages.retain(|usage| readable_tables.contains(&usage.data_asset_id));
    }
    let choice = choose_flows(lineage, usages, MAX_DATA_LINEAGE_MAP_NODES, had_more_rows);
    let max_nodes = i64::try_from(MAX_DATA_LINEAGE_MAP_NODES).unwrap_or(i64::MAX);
    let node_count = i64::try_from(choice.node_count).unwrap_or(i64::MAX);
    let dashboard_room = i64::try_from(choice.dashboard_room).unwrap_or(i64::MAX);
    let drawn_tables: HashSet<Uuid> = choice.data_asset_ids.iter().copied().collect();

    // First the dashboards a search names, so the one searched for is never left off.
    let named_rows = if choice.dashboard_room > 0 {
        flows
            .read_named_dashboards(MAX_DATA_LINEAGE_MAP_SEARCH_MATCHES)
            .await?
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let named = choose_bi_dashboards(
        readable_rows(cache.as_ref(), named_rows).await?,
        &BiDashboardBudget {
            drawn_data_asset_ids: &drawn_tables,
            drawn_dashboard_ids: &HashSet::new(),
            node_room: max_nodes - node_count,
            dashboard_room,
            had_more_rows: false,
            // Kept in the search's own order: name matches first, then what they are built on, then
            // the tool.
            balance_by_tool: false,
        },
    );
    let named_ids: HashSet<Uuid> = named.dashboard_ids().into_iter().collect();
    let named_count = i64::try_from(named_ids.len()).unwrap_or(i64::MAX);
    let flow_dashboard_room = dashboard_room - named_count;

    // Then the dashboards on the flows' tables, in the room the named ones leave - read even when
    // they leave none, to know one was left off.
    let (found, _) = if !choice.data_asset_ids.is_empty() && choice.dashboard_room > 0 {
        let limit = usize::try_from(flow_dashboard_room + named_count + 1).unwrap_or(1);
        details
            .read_dashboards(&choice.data_asset_ids, limit, None)
            .await?
    } else {
        (Vec::new(), 0)
    };
    let flow_dashboards: Vec<MapDashboardRow> = found
        .into_iter()
        .filter(|dashboard| !named_ids.contains(&dashboard.data_dashboard_id))
        .map(|dashboard| MapDashboardRow {
            data_dashboard_id: dashboard.data_dashboard_id,
            name: dashboard.name,
            tool: dashboard.tool,
            url: dashboard.url,
            data_asset_ids: dashboard.data_asset_ids,
            upstream: None,
        })
        .collect();

    // Then the BI dashboards no flow draws, in the room left.
    let on_flows = flow_dashboard_room.min(i64::try_from(flow_dashboards.len()).unwrap_or(0));
    let node_room =
        max_nodes - node_count - i64::try_from(named.node_count).unwrap_or(i64::MAX) - on_flows;
    let bi_room = flow_dashboard_room - on_flows;
    let bi_rows = if node_room > 0 && bi_room > 0 {
        flows
            .read_bi_dashboards(MAX_DATA_LINEAGE_MAP_BI_DASHBOARD_ROWS + 1)
            .await?
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let had_more_bi = bi_rows.len() > MAX_DATA_LINEAGE_MAP_BI_DASHBOARD_ROWS;
    let bi_rows: Vec<MapDashboardRow> = bi_rows
        .into_iter()
        .take(MAX_DATA_LINEAGE_MAP_BI_DASHBOARD_ROWS)
        .collect();
    let drawn_assets: HashSet<Uuid> = choice
        .data_asset_ids
        .iter()
        .chain(&named.data_asset_ids)
        .copied()
        .collect();
    let drawn_dashboards: HashSet<Uuid> = named_ids
        .iter()
        .copied()
        .chain(flow_dashboards.iter().map(|row| row.data_dashboard_id))
        .collect();
    let more = choose_bi_dashboards(
        readable_rows(cache.as_ref(), bi_rows).await?,
        &BiDashboardBudget {
            drawn_data_asset_ids: &drawn_assets,
            drawn_dashboard_ids: &drawn_dashboards,
            node_room,
            dashboard_room: bi_room,
            had_more_rows: had_more_bi,
            balance_by_tool: true,
        },
    );
    let bi: BiChoice = named.combined(more);
    let mut data_asset_ids: Vec<Uuid> = choice
        .data_asset_ids
        .iter()
        .chain(&bi.data_asset_ids)
        .copied()
        .collect::<std::collections::BTreeSet<Uuid>>()
        .into_iter()
        .collect();
    data_asset_ids.dedup();
    if data_asset_ids.is_empty() && bi.upstream_dashboards.is_empty() {
        return Ok(json!({
            "nodes": [],
            "edges": [],
            "isTruncated": choice.is_truncated || bi.is_truncated,
            "hiddenTableCount": choice.hidden_table_count,
            "isHiddenTableCountAtLeast": choice.is_hidden_table_count_at_least,
        }));
    }
    let tables = if data_asset_ids.is_empty() {
        Vec::new()
    } else {
        details.read_tables(&data_asset_ids).await?
    };
    let pipelines = if choice.data_pipeline_ids.is_empty() {
        Vec::new()
    } else {
        details.read_pipelines(&choice.data_pipeline_ids).await?
    };
    let open_alert_counts = if data_asset_ids.is_empty() {
        HashMap::new()
    } else {
        details.read_open_alert_counts(&data_asset_ids).await?
    };
    // The flows' dashboards are drawn in the room the named ones leave.
    let drawn_choice = crate::data_observability::lineage::map_choice::FlowChoice {
        dashboard_room: usize::try_from(flow_dashboard_room).unwrap_or(0),
        ..choice
    };
    Ok(assemble_map(MapParts {
        choice: &drawn_choice,
        tables,
        pipelines,
        dashboards: flow_dashboards,
        bi: Some(bi),
        open_alert_counts,
        now,
    }))
}

/// Whether a dashboard's datasets, workspaces, or data sources are named by the words, in any
/// case (`isUpstreamNamedBy`).
fn is_upstream_named_by(upstream: Option<&DashboardUpstream>, words: &str) -> bool {
    let Some(upstream) = upstream.filter(|_| !words.is_empty()) else {
        return false;
    };
    let holds = |text: Option<&str>| text.is_some_and(|text| text.to_lowercase().contains(words));
    let is_source_named = |source: &crate::data_observability::bi_lineage::BiSource| {
        holds(Some(&source.name())) || holds(Some(&source.kind))
    };
    upstream.datasets.iter().any(|dataset| {
        holds(Some(&dataset.name))
            || holds(dataset.workspace.as_deref())
            || dataset.sources.iter().any(is_source_named)
    }) || upstream.sources.iter().any(is_source_named)
}

impl LineageDesk<'_> {
    /// Of these tables, the ones the reader may read, in this database when one is named, in
    /// their order (`DataObservabilityReadScope.getReadableIds` with the map's query).
    async fn readable_in(
        &self,
        ids: &[Uuid],
        data_store_id: Option<Uuid>,
    ) -> Result<Vec<Uuid>, DbError> {
        let mut found: HashSet<Uuid> = HashSet::new();
        let mut seen = HashSet::new();
        let unique: Vec<Uuid> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
        for chunk in unique.chunks(READ_CHUNK) {
            let mut conditions = query([
                ("projectId", json!(self.scope.project_id.to_string())),
                ("_id", any_of(chunk.iter().copied())),
            ]);
            if let Some(store) = data_store_id {
                conditions.insert("dataStoreId".to_string(), json!(store.to_string()));
            }
            let rows = find(
                self.service,
                "DataAsset",
                conditions,
                &query([("_id", json!(true))]),
                None,
                u32::try_from(chunk.len()).unwrap_or(u32::MAX),
                self.scope.table_props(),
            )
            .await?;
            found.extend(rows.iter().filter_map(|row| row::id(row, "_id")));
        }
        Ok(unique.into_iter().filter(|id| found.contains(id)).collect())
    }

    /// The tables of the reader's scope that `conditions` names, the most recently updated first,
    /// one more than a map reads, to know there were more.
    async fn focus_tables(&self, conditions: Map<String, Value>) -> Result<Vec<Uuid>, DbError> {
        let mut conditions = conditions;
        conditions.insert(
            "projectId".to_string(),
            json!(self.scope.project_id.to_string()),
        );
        let rows = find(
            self.service,
            "DataAsset",
            conditions,
            &query([("_id", json!(true))]),
            Some(("updatedAt", "DESC")),
            u32::try_from(MAX_DATA_LINEAGE_MAP_FOCUS_TABLES + 1).unwrap_or(u32::MAX),
            self.scope.table_props(),
        )
        .await?;
        Ok(rows.iter().filter_map(|row| row::id(row, "_id")).collect())
    }

    /// The BI dashboards a search names, the closest first (`readDashboardsNamedBy`): those whose
    /// own name holds it, then those whose datasets', workspaces', or data sources' names or types
    /// do, then those of a matching BI tool. Each with its watched tables.
    async fn dashboards_named_by(
        &self,
        search: &str,
        data_bi_connection_id: Option<Uuid>,
    ) -> Result<Vec<MapDashboardRow>, DbError> {
        let words = crate::data_observability::js::js_trim(search).to_lowercase();
        let read = |column: &str, limit: i64| {
            let sql = format!(
                r#"SELECT {BI_DASHBOARD_COLUMNS} FROM "DataDashboard" d
                   WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
                     AND ($2::uuid IS NULL OR d."dataBiConnectionId" = $2)
                     AND CAST(d."{column}" AS TEXT) ILIKE $3 ESCAPE '\'
                   ORDER BY d."viewCount" DESC, d."name" ASC, d."_id" ASC LIMIT $4"#
            );
            let pattern = holding(&words);
            async move {
                let found: Vec<BiColumns> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(self.scope.project_id)
                    .bind(data_bi_connection_id)
                    .bind(pattern)
                    .bind(limit)
                    .fetch_all(self.pool)
                    .await
                    .map_err(db)?;
                Ok::<Vec<BiDashboard>, DbError>(found.into_iter().map(bi_dashboard).collect())
            }
        };
        let matches = limit_of(MAX_DATA_LINEAGE_MAP_SEARCH_MATCHES);
        let by_name = read("name", matches).await?;
        let by_upstream = read("upstream", MAX_DASHBOARDS_SEARCHED_BY_UPSTREAM).await?;
        let by_tool = read("tool", matches).await?;
        let mut seen: HashSet<Uuid> = HashSet::new();
        let mut found: Vec<MapDashboardRow> = Vec::new();
        for dashboard in by_name {
            if seen.insert(dashboard.row.data_dashboard_id) {
                found.push(dashboard.row);
            }
        }
        for dashboard in by_upstream {
            if !seen.contains(&dashboard.row.data_dashboard_id)
                && is_upstream_named_by(dashboard.row.upstream.as_ref(), &words)
            {
                seen.insert(dashboard.row.data_dashboard_id);
                found.push(dashboard.row);
            }
        }
        for dashboard in by_tool {
            let is_named = dashboard
                .row
                .tool
                .as_deref()
                .is_some_and(|tool| tool.to_lowercase().contains(&words));
            if !seen.contains(&dashboard.row.data_dashboard_id) && is_named {
                seen.insert(dashboard.row.data_dashboard_id);
                found.push(dashboard.row);
            }
        }
        found.truncate(MAX_DATA_LINEAGE_MAP_SEARCH_MATCHES);
        Ok(found)
    }

    /// What else a search of the map names, of what its reader may read (`readNamedBySearch`): the
    /// pipelines whose job name or namespace holds it, the tables read and written by the
    /// services whose names hold it, and the BI dashboards it names, with their tables. In one
    /// database, only its tables, and only the dashboards on them.
    async fn named_by_search(
        &self,
        search: &str,
        data_store_id: Option<Uuid>,
        data_bi_connection_id: Option<Uuid>,
    ) -> Result<(Vec<Uuid>, Vec<Uuid>, Vec<Uuid>), DbError> {
        let search_of = |column: &str| {
            query([
                ("projectId", json!(self.scope.project_id.to_string())),
                (column, json!({ "_type": "Search", "value": search })),
            ])
        };
        let matches = u32::try_from(MAX_DATA_LINEAGE_MAP_SEARCH_MATCHES).unwrap_or(u32::MAX);
        let mut pipelines: Vec<Uuid> = Vec::new();
        for column in ["jobName", "jobNamespace"] {
            let rows = find(
                self.service,
                "DataPipeline",
                search_of(column),
                &query([("_id", json!(true))]),
                Some(("lastRunStartedAt", "DESC")),
                matches,
                self.scope.pipeline_props(),
            )
            .await?;
            for id in rows.iter().filter_map(|row| row::id(row, "_id")) {
                if !pipelines.contains(&id) && pipelines.len() < MAX_DATA_LINEAGE_MAP_SEARCH_MATCHES
                {
                    pipelines.push(id);
                }
            }
        }
        let usages: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "dataAssetId" FROM "DataAssetUsage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND CAST("serviceName" AS TEXT) ILIKE $2 ESCAPE '\'
               ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $3"#,
        )
        .bind(self.scope.project_id)
        .bind(holding(search))
        .bind(limit_of(MAX_DATA_LINEAGE_MAP_SEARCH_MATCHES))
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let dashboards = self
            .dashboards_named_by(search, data_bi_connection_id)
            .await?;
        let mut tables: Vec<Uuid> = Vec::new();
        for id in usages.into_iter().chain(
            dashboards
                .iter()
                .flat_map(|row| row.data_asset_ids.iter().copied()),
        ) {
            if !tables.contains(&id) {
                tables.push(id);
            }
        }
        // Of the tables they name, those its reader may read - in the database, when it starts
        // from one.
        let readable: HashSet<Uuid> = self
            .readable_in(&tables, data_store_id)
            .await?
            .into_iter()
            .collect();
        let dashboards: Vec<Uuid> = dashboards
            .iter()
            .filter(|row| {
                data_store_id.is_none() || row.data_asset_ids.iter().any(|id| readable.contains(id))
            })
            .map(|row| row.data_dashboard_id)
            .collect();
        Ok((
            tables
                .into_iter()
                .filter(|id| readable.contains(id))
                .collect(),
            pipelines,
            dashboards,
        ))
    }

    /// The tables a map starts from, of those its reader may read (`readFocus`): one database's,
    /// one BI tool's, those whose `schema.table` key holds the search - with the tables the
    /// services and dashboards it names read and write - or, with none of those, every table they
    /// may read. The most recently updated first, at most [`MAX_DATA_LINEAGE_MAP_FOCUS_TABLES`].
    async fn read_focus(&self, request: &MapRequest) -> Result<MapFocus, DbError> {
        if let Some(connection) = request.data_bi_connection_id {
            return self.read_bi_connection_focus(connection, request).await;
        }
        let mut conditions = Map::new();
        if let Some(store) = request.data_store_id {
            conditions.insert("dataStoreId".to_string(), json!(store.to_string()));
        }
        if let Some(search) = &request.search {
            conditions.insert(
                "assetKey".to_string(),
                json!({ "_type": "Search", "value": search }),
            );
        }
        let found = self.focus_tables(conditions).await?;
        let mut focus = MapFocus {
            is_truncated: found.len() > MAX_DATA_LINEAGE_MAP_FOCUS_TABLES,
            ..MapFocus::default()
        };
        let mut tables: HashSet<Uuid> = HashSet::new();
        for id in found {
            if tables.len() < MAX_DATA_LINEAGE_MAP_FOCUS_TABLES && tables.insert(id) {
                focus.data_asset_ids.push(id);
            }
        }
        if let Some(search) = &request.search {
            let (named_tables, named_pipelines, named_dashboards) = self
                .named_by_search(search, request.data_store_id, None)
                .await?;
            for id in named_tables {
                if tables.len() >= MAX_DATA_LINEAGE_MAP_FOCUS_TABLES {
                    focus.is_truncated = true;
                    break;
                }
                if tables.insert(id) {
                    focus.data_asset_ids.push(id);
                }
            }
            focus.data_pipeline_ids = named_pipelines;
            focus.data_dashboard_ids = named_dashboards;
        }
        Ok(focus)
    }

    /// The map starting from one BI tool (`readBiConnectionFocus`): its dashboards' watched tables
    /// the reader may read (in the database, when one is named), narrowed by a search when given.
    async fn read_bi_connection_focus(
        &self,
        connection: Uuid,
        request: &MapRequest,
    ) -> Result<MapFocus, DbError> {
        let sql = format!(
            r#"SELECT d."_id", ARRAY(SELECT r."dataAssetId" FROM "DataDashboardDataAsset" r
                                    INNER JOIN "DataAsset" a ON a."_id" = r."dataAssetId" AND a."deletedAt" IS NULL
                                    WHERE r."dataDashboardId" = d."_id" ORDER BY r."dataAssetId")
               FROM "DataDashboard" d
               WHERE d."projectId" = $1 AND d."dataBiConnectionId" = $2 AND d."deletedAt" IS NULL
               ORDER BY {BI_DASHBOARD_ORDER} LIMIT $3"#
        );
        let dashboards: Vec<(Uuid, Vec<Uuid>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(self.scope.project_id)
            .bind(connection)
            .bind(limit_of(MAX_DATA_LINEAGE_MAP_BI_DASHBOARD_ROWS + 1))
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
        let mut focus = MapFocus {
            data_bi_connection_id: Some(connection),
            is_bi_connection_narrowed: request.data_store_id.is_some() || request.search.is_some(),
            is_truncated: dashboards.len() > MAX_DATA_LINEAGE_MAP_BI_DASHBOARD_ROWS,
            ..MapFocus::default()
        };
        let mut raw: Vec<Uuid> = Vec::new();
        for (_, tables) in dashboards
            .iter()
            .take(MAX_DATA_LINEAGE_MAP_BI_DASHBOARD_ROWS)
        {
            for id in tables {
                if !raw.contains(id) {
                    raw.push(*id);
                }
            }
        }
        let readable: Vec<Uuid> = self.readable_in(&raw, request.data_store_id).await?;
        let readable_set: HashSet<Uuid> = readable.iter().copied().collect();
        let mut tables: HashSet<Uuid> = HashSet::new();
        let mut add = |id: Uuid, focus: &mut MapFocus| -> bool {
            if !readable_set.contains(&id) || tables.contains(&id) {
                return true;
            }
            if tables.len() >= MAX_DATA_LINEAGE_MAP_FOCUS_TABLES {
                focus.is_truncated = true;
                return false;
            }
            tables.insert(id);
            focus.data_asset_ids.push(id);
            true
        };
        if let Some(search) = &request.search {
            let matched = if readable.is_empty() {
                Vec::new()
            } else {
                let mut conditions = Map::new();
                if let Some(store) = request.data_store_id {
                    conditions.insert("dataStoreId".to_string(), json!(store.to_string()));
                }
                conditions.insert(
                    "assetKey".to_string(),
                    json!({ "_type": "Search", "value": search }),
                );
                self.focus_tables(conditions).await?
            };
            let (named_tables, _, named_dashboards) = self
                .named_by_search(search, request.data_store_id, Some(connection))
                .await?;
            for id in matched {
                if !add(id, &mut focus) {
                    break;
                }
            }
            for id in named_tables {
                if !add(id, &mut focus) {
                    break;
                }
            }
            focus.data_dashboard_ids = named_dashboards;
        } else {
            for id in readable {
                if !add(id, &mut focus) {
                    break;
                }
            }
        }
        Ok(focus)
    }

    /// The project's BI tools whose dashboards were read but are on no watched table, each with why
    /// (`readBiToolsOffTables`).
    async fn bi_tools_off_tables(&self) -> Result<Vec<Value>, DbError> {
        type Columns = (
            Uuid,
            Option<String>,
            Option<String>,
            Option<i32>,
            Option<i32>,
            Option<Value>,
        );
        let found: Vec<Columns> = sqlx::query_as(
            r#"SELECT "_id", "name", "tool", "dashboardCount", "matchedTableCount", "lineageSummary"
               FROM "DataBiConnection"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "name" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(self.scope.project_id)
        .bind(MAX_DATA_LINEAGE_MAP_BI_TOOLS)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        Ok(found
            .into_iter()
            .filter_map(|(id, name, tool, dashboards, matched, summary)| {
                let summary = read_bi_lineage_summary(summary.as_ref())?;
                is_bi_tool_off_tables(
                    dashboards.map(i64::from),
                    matched.map(i64::from),
                    Some(&summary),
                )
                .then(|| {
                    json!({
                        "dataBiConnectionId": id.to_string(),
                        "name": name.unwrap_or_default(),
                        "tool": text_or_none(tool.as_deref()),
                        "dashboardCount": dashboards.unwrap_or(0),
                        "summary": summary,
                    })
                })
            })
            .collect())
    }

    /// The project's lineage map, for its reader (`DataLineageMapReader.read`): every flow it has
    /// seen, newest first, as many as one map draws - or, asked for, the flows of one database's
    /// tables, of one BI tool's, or of what a search of the whole project names.
    pub async fn map(&self, request: &MapRequest, now: DateTime<Utc>) -> Result<Value, DbError> {
        let base = PgLineageReader {
            service: self.service,
            pool: self.pool,
            project_id: self.scope.project_id,
            reader: Some(self.scope.reader()),
        };
        let mut map = if self.scope.is_whole_project() && !request.is_focused() {
            // The whole project, for someone who may read all of it: its newest flows, as ever.
            let flows = DatabaseFlows {
                pool: self.pool,
                project_id: self.scope.project_id,
            };
            build_map(&flows, &base, None, false, now).await?
        } else {
            let readable = (!self.scope.is_whole_project()).then(|| self.readable());
            let focus = self.read_focus(request).await?;
            let flows = FocusedFlows {
                pool: self.pool,
                project_id: self.scope.project_id,
                focus: &focus,
            };
            let readable_ref = readable.as_ref().map(|readable| readable as &dyn Readable);
            let scoped = readable_ref.map(|readable| ScopedReader::new(&base, readable));
            let scoped_details: &dyn LineageReader = match &scoped {
                Some(scoped) => scoped,
                None => &base,
            };
            // When focused on one BI tool, its own dashboards come from the flows' reads: those of
            // other tools on the same tables are not drawn.
            let without = WithoutDashboards(scoped_details);
            let details: &dyn LineageReader = if request.data_bi_connection_id.is_some() {
                &without
            } else {
                scoped_details
            };
            build_map(&flows, details, readable_ref, focus.is_truncated, now).await?
        };
        let tools: Vec<Value> = self
            .bi_tools_off_tables()
            .await?
            .into_iter()
            .filter(|tool| {
                request.data_bi_connection_id.is_none_or(|connection| {
                    tool["dataBiConnectionId"] == json!(connection.to_string())
                })
            })
            .collect();
        if let (false, Some(fields)) = (tools.is_empty(), map.as_object_mut()) {
            fields.insert("biToolsOffTables".to_string(), Value::Array(tools));
        }
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::bi_lineage::{BiSource, DashboardDataset, DashboardUpstream};
    use crate::data_observability::lineage::memory::{d, p, t, MemoryGraph};

    struct StaticReadable {
        tables: HashSet<Uuid>,
        pipelines: HashSet<Uuid>,
    }

    #[async_trait]
    impl Readable for StaticReadable {
        async fn readable_table_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
            Ok(ids
                .iter()
                .copied()
                .filter(|id| self.tables.contains(id))
                .collect())
        }

        async fn readable_pipeline_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
            Ok(ids
                .iter()
                .copied()
                .filter(|id| self.pipelines.contains(id))
                .collect())
        }
    }

    struct StaticFlows {
        lineage: Vec<EdgeRow>,
        usages: Vec<UsageRow>,
        named: Vec<MapDashboardRow>,
        bi: Vec<MapDashboardRow>,
    }

    #[async_trait]
    impl FlowReader for StaticFlows {
        async fn read_lineage(&self, _limit: usize) -> Result<Vec<EdgeRow>, DbError> {
            Ok(self.lineage.clone())
        }
        async fn read_usages(&self, _limit: usize) -> Result<Vec<UsageRow>, DbError> {
            Ok(self.usages.clone())
        }
        async fn read_bi_dashboards(
            &self,
            _limit: usize,
        ) -> Result<Option<Vec<MapDashboardRow>>, DbError> {
            Ok(Some(self.bi.clone()))
        }
        async fn read_named_dashboards(
            &self,
            _limit: usize,
        ) -> Result<Option<Vec<MapDashboardRow>>, DbError> {
            Ok(Some(self.named.clone()))
        }
    }

    #[tokio::test]
    async fn covers_without_dashboards_readable_rows_upstream_search_and_build_map() {
        let mut graph = MemoryGraph::default();
        graph.table(t(1)).asset_key = "raw.orders".into();
        graph.table(t(2)).asset_key = "public.orders".into();
        graph.pipeline(p(1)).job_name = "nightly_load".into();
        graph.feeds(t(1), t(2));
        graph.writes(p(1), t(2), Utc::now());
        graph.dashboard(d(1), "Exec Revenue", &[t(2)]);

        // WithoutDashboards forwards every LineageReader method except read_dashboards -> empty.
        let without = WithoutDashboards(&graph);
        assert_eq!(
            without
                .read_edges(Direction::Upstream, &[t(2)], 10)
                .await
                .ok()
                .map(|v| v.len()),
            Some(2)
        );
        assert_eq!(
            without
                .read_pipeline_edges(p(1), 10)
                .await
                .ok()
                .map(|v| v.len()),
            Some(1)
        );
        assert_eq!(
            without
                .read_tables(&[t(1), t(2)])
                .await
                .ok()
                .map(|v| v.len()),
            Some(2)
        );
        assert_eq!(
            without.read_pipelines(&[p(1)]).await.ok().map(|v| v.len()),
            Some(1)
        );
        assert!(without.read_open_alert_counts(&[t(1)]).await.is_ok());
        assert_eq!(
            without.read_dashboards(&[t(2)], 10, None).await.ok(),
            Some((Vec::new(), 0))
        );
        assert!(without
            .read_column_mappings(
                &[TablePair {
                    upstream: t(1),
                    downstream: t(2),
                }],
                None,
            )
            .await
            .is_ok());
        let _ = without.reads_column_order();
        assert!(without.read_column_order(t(1)).await.is_ok());

        // is_upstream_named_by across dataset name, workspace, dataset source, top-level source, empty.
        let src = BiSource {
            kind: "Snowflake".into(),
            engine: Some("snowflake".into()),
            server: Some("acme.snowflakecomputing.com".into()),
            database: Some("DW".into()),
            location: None,
        };
        let upstream = DashboardUpstream {
            datasets: vec![DashboardDataset {
                id: Some("ds1".into()),
                name: "Orders Model".into(),
                workspace: Some("Finance WS".into()),
                sources: vec![src.clone()],
            }],
            sources: vec![BiSource {
                kind: "SharePoint".into(),
                engine: None,
                server: None,
                database: None,
                location: Some("https://contoso.sharepoint.com/bi".into()),
            }],
        };
        assert!(!is_upstream_named_by(None, "orders"));
        assert!(!is_upstream_named_by(Some(&upstream), ""));
        assert!(is_upstream_named_by(Some(&upstream), "orders model"));
        assert!(is_upstream_named_by(Some(&upstream), "finance ws"));
        assert!(is_upstream_named_by(Some(&upstream), "snowflake"));
        assert!(is_upstream_named_by(Some(&upstream), "sharepoint"));
        assert!(!is_upstream_named_by(Some(&upstream), "unrelated"));

        // readable_rows filters unreadable tables and drops dashboards with no readable tables.
        let readable = StaticReadable {
            tables: HashSet::from([t(1)]),
            pipelines: HashSet::from([p(1)]),
        };
        let cache = ReadableCache::new(&readable);
        let dash_rows = vec![
            MapDashboardRow {
                data_dashboard_id: d(1),
                name: "Visible".into(),
                tool: Some("Power BI".into()),
                url: None,
                data_asset_ids: vec![t(1), t(2)],
                upstream: None,
            },
            MapDashboardRow {
                data_dashboard_id: d(2),
                name: "Hidden".into(),
                tool: Some("Power BI".into()),
                url: None,
                data_asset_ids: vec![t(2)],
                upstream: None,
            },
        ];
        let filtered = readable_rows(Some(&cache), dash_rows).await;
        assert_eq!(filtered.as_ref().ok().map(Vec::len), Some(1));
        assert_eq!(
            filtered
                .ok()
                .and_then(|r| r.into_iter().next())
                .map(|r| r.data_asset_ids),
            Some(vec![t(1)])
        );

        // build_map with named & BI dashboards + readable filtering + empty map shortcut.
        let flows = StaticFlows {
            lineage: vec![EdgeRow {
                upstream_data_asset_id: Some(t(1)),
                downstream_data_asset_id: t(2),
                data_pipeline_id: Some(p(1)),
                source: Some(LineageSource::Pipeline),
                last_seen_at: Some(Utc::now()),
            }],
            usages: Vec::new(),
            named: vec![MapDashboardRow {
                data_dashboard_id: d(1),
                name: "Named Dash".into(),
                tool: Some("Power BI".into()),
                url: None,
                data_asset_ids: vec![t(1)],
                upstream: None,
            }],
            bi: vec![MapDashboardRow {
                data_dashboard_id: d(2),
                name: "Upstream Only".into(),
                tool: Some("Power BI".into()),
                url: None,
                data_asset_ids: Vec::new(),
                upstream: Some(upstream),
            }],
        };
        let built = build_map(&flows, &graph, None, false, Utc::now()).await;
        assert!(built.is_ok(), "{built:?}");
        if let Ok(m) = built {
            assert!(m["nodes"].as_array().is_some_and(|n| n.len() >= 4));
        }

        // Empty map path.
        let empty_flows = StaticFlows {
            lineage: Vec::new(),
            usages: Vec::new(),
            named: Vec::new(),
            bi: Vec::new(),
        };
        let empty_map = build_map(&empty_flows, &graph, Some(&readable), false, Utc::now()).await;
        assert_eq!(
            empty_map
                .ok()
                .and_then(|v| v["nodes"].as_array().map(Vec::len)),
            Some(0)
        );
    }
}
