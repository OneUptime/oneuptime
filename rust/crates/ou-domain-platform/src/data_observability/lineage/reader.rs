//! Where a lineage drawing reads from (Node's `DataLineageReader` and its database reader,
//! `DataTableLineageReader.getDatabaseReader`, at `9d77202ce4e`): the project's own rows of
//! lineage, tables, pipelines, open alerts, dashboards and the columns each arrow carries - or a
//! test's, in memory.

use crate::data_observability::asset_facts::read_data_asset_columns;
use crate::data_observability::attention::open_alerts;
use crate::data_observability::js::{opt_to_ms, to_ms};
use crate::data_observability::lineage::columns::{merge_column_mappings, ColumnMapping};
use crate::data_observability::lineage::types::{data_asset_kind, LineageSource};
use crate::data_observability::read_scope::{any_of, db, query, row};
use crate::data_observability::stores::text_or_none;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most lineage edges read at one step on one side.
pub const MAX_DATA_LINEAGE_EDGE_ROWS: usize = 5_000;
/// The most ids one read names.
pub(crate) const READ_CHUNK: usize = 500;
/// The most data alerts read to count a drawing's open alerts.
const MAX_DATA_ALERT_ROWS: i64 = 5_000;

/// Which way a step of the walk reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// The edges into the tables, writes rows too.
    Upstream,
    /// The edges out of them.
    Downstream,
}

/// One row of `DataAssetLineage`, as the walk reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeRow {
    /// None: a pipeline writes the downstream table, whatever it reads.
    pub upstream_data_asset_id: Option<Uuid>,
    /// The table built.
    pub downstream_data_asset_id: Uuid,
    /// The pipeline whose run it was.
    pub data_pipeline_id: Option<Uuid>,
    /// None is a pipeline's run, as the column says.
    pub source: Option<LineageSource>,
    /// When it was last seen.
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// A table, as the walk reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRow {
    /// Its id.
    pub data_asset_id: Uuid,
    /// Its `schema.table` key; empty when it has none.
    pub asset_key: String,
    /// Its name.
    pub name: Option<String>,
    /// Its database's name.
    pub database: Option<String>,
    /// What kind of table it is.
    pub asset_kind: Option<String>,
    /// When its database last read it; none while its database is not watched.
    pub last_collected_at: Option<DateTime<Utc>>,
    /// When it last changed.
    pub last_changed_at: Option<DateTime<Utc>>,
    /// How often it usually changes.
    pub update_interval_in_seconds: Option<i64>,
    /// Dropped from its database.
    pub is_dropped: bool,
}

/// A pipeline, as the walk reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineRow {
    /// Its id.
    pub data_pipeline_id: Uuid,
    /// Its job's name; empty when it has none.
    pub job_name: String,
    /// Its job's namespace.
    pub job_namespace: Option<String>,
    /// How its latest run went.
    pub last_run_state: Option<String>,
    /// When its latest run started.
    pub last_run_started_at: Option<DateTime<Utc>>,
    /// Its latest error.
    pub last_error_message: Option<String>,
}

/// A dashboard reading some of the tables asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardRow {
    /// Its id.
    pub data_dashboard_id: Uuid,
    /// Its name.
    pub name: String,
    /// The BI tool it is in.
    pub tool: Option<String>,
    /// Where it is.
    pub url: Option<String>,
    /// The tables it reads, of those it was asked about and those drawn already.
    pub data_asset_ids: Vec<Uuid>,
}

/// An arrow between two tables, as its columns are asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TablePair {
    /// The table it leaves.
    pub upstream: Uuid,
    /// The table it reaches.
    pub downstream: Uuid,
}

/// Where the walk reads from: the database, or a test's tables in memory.
#[async_trait]
pub trait LineageReader: Send + Sync {
    /// Upstream: the edges into these tables (writes rows too). Downstream: the edges out of
    /// them. The newest first, at most `limit`.
    async fn read_edges(
        &self,
        direction: Direction,
        data_asset_ids: &[Uuid],
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError>;

    /// The rows that name a pipeline, the newest first: each table it wrote, and what it read
    /// to write it.
    async fn read_pipeline_edges(
        &self,
        data_pipeline_id: Uuid,
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError>;

    /// The project's tables of these ids.
    async fn read_tables(&self, data_asset_ids: &[Uuid]) -> Result<Vec<TableRow>, DbError>;

    /// The project's pipelines of these ids.
    async fn read_pipelines(&self, data_pipeline_ids: &[Uuid])
        -> Result<Vec<PipelineRow>, DbError>;

    /// By table, how many of its alerts are open, of those the drawing's reader may see.
    async fn read_open_alert_counts(
        &self,
        data_asset_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, i64>, DbError>;

    /// The dashboards reading any of these tables, by name, at most `limit`, and how many there
    /// are in all. Each says which of these, and of `drawn`, it reads.
    async fn read_dashboards(
        &self,
        data_asset_ids: &[Uuid],
        limit: usize,
        drawn: Option<&[Uuid]>,
    ) -> Result<(Vec<DashboardRow>, i64), DbError>;

    /// The columns each of these arrows carries, every row's together: an arrow no source named
    /// columns on is not in it. With a pipeline, only the rows of its own runs.
    async fn read_column_mappings(
        &self,
        pairs: &[TablePair],
        data_pipeline_id: Option<Uuid>,
    ) -> Result<HashMap<TablePair, Vec<ColumnMapping>>, DbError>;

    /// Whether it says a table's columns in their own order: a reader in memory may have none to
    /// say.
    fn reads_column_order(&self) -> bool {
        true
    }

    /// A table's columns in its own order, as its last collection read them: empty when none
    /// were read.
    async fn read_column_order(&self, data_asset_id: Uuid) -> Result<Vec<String>, DbError>;
}

/// The reader of the project's own rows, counting alerts as `reader` may see them: none is
/// OneUptime's own read, which counts no private alert.
#[derive(Debug)]
pub struct PgLineageReader<'a> {
    /// Reads alerts with the reader's privacy.
    pub service: &'a PgService,
    /// Reads every other row, as OneUptime.
    pub pool: &'a PgPool,
    /// The project.
    pub project_id: Uuid,
    /// Who the open alerts are counted for.
    pub reader: Option<&'a InteractionProps>,
}

type EdgeColumns = (
    Option<Uuid>,
    Uuid,
    Option<Uuid>,
    Option<String>,
    Option<DateTime<Utc>>,
);

fn edge_row((upstream, downstream, pipeline, source, last_seen_at): EdgeColumns) -> EdgeRow {
    EdgeRow {
        upstream_data_asset_id: upstream,
        downstream_data_asset_id: downstream,
        data_pipeline_id: pipeline,
        source: LineageSource::read(source.as_deref()),
        last_seen_at: opt_to_ms(last_seen_at),
    }
}

fn limit_of(limit: usize) -> i64 {
    i64::try_from(limit.max(1)).unwrap_or(i64::MAX)
}

fn owned(text: Option<String>) -> Option<String> {
    text_or_none(text.as_deref()).map(str::to_string)
}

#[async_trait]
impl LineageReader for PgLineageReader<'_> {
    async fn read_edges(
        &self,
        direction: Direction,
        data_asset_ids: &[Uuid],
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError> {
        let mut rows = Vec::new();
        for ids in data_asset_ids.chunks(READ_CHUNK) {
            let sql = match direction {
                Direction::Upstream => {
                    r#"SELECT "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "source", "lastSeenAt"
                       FROM "DataAssetLineage"
                       WHERE "projectId" = $1 AND "downstreamDataAssetId" = ANY($2) AND "deletedAt" IS NULL
                       ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $3"#
                }
                Direction::Downstream => {
                    r#"SELECT "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "source", "lastSeenAt"
                       FROM "DataAssetLineage"
                       WHERE "projectId" = $1 AND "upstreamDataAssetId" = ANY($2) AND "deletedAt" IS NULL
                       ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $3"#
                }
            };
            let found: Vec<EdgeColumns> = sqlx::query_as(sql)
                .bind(self.project_id)
                .bind(ids)
                .bind(limit_of(limit.saturating_sub(rows.len())))
                .fetch_all(self.pool)
                .await
                .map_err(db)?;
            rows.extend(found.into_iter().map(edge_row));
            if rows.len() >= limit {
                break;
            }
        }
        Ok(rows)
    }

    async fn read_pipeline_edges(
        &self,
        data_pipeline_id: Uuid,
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError> {
        let found: Vec<EdgeColumns> = sqlx::query_as(
            r#"SELECT "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "source", "lastSeenAt"
               FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "dataPipelineId" = $2 AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $3"#,
        )
        .bind(self.project_id)
        .bind(data_pipeline_id)
        .bind(limit_of(limit))
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        Ok(found.into_iter().map(edge_row).collect())
    }

    async fn read_tables(&self, data_asset_ids: &[Uuid]) -> Result<Vec<TableRow>, DbError> {
        type Columns = (
            Uuid,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<DateTime<Utc>>,
            Option<DateTime<Utc>>,
            Option<i32>,
            Option<bool>,
        );
        let mut tables = Vec::new();
        for ids in data_asset_ids.chunks(READ_CHUNK) {
            let found: Vec<Columns> = sqlx::query_as(
                r#"SELECT "_id", "assetKey", "name", "dataStoreName", "assetKind",
                          "lastCollectedAt", "lastChangedAt", "updateIntervalInSeconds", "isDropped"
                   FROM "DataAsset"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
            )
            .bind(self.project_id)
            .bind(ids)
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
            tables.extend(found.into_iter().map(
                |(id, key, name, database, kind, collected, changed, interval, dropped)| TableRow {
                    data_asset_id: id,
                    asset_key: key.unwrap_or_default(),
                    name: owned(name),
                    database: owned(database),
                    asset_kind: data_asset_kind(kind.as_deref()),
                    last_collected_at: opt_to_ms(collected),
                    last_changed_at: opt_to_ms(changed),
                    update_interval_in_seconds: interval.map(i64::from),
                    is_dropped: dropped.unwrap_or(false),
                },
            ));
        }
        Ok(tables)
    }

    async fn read_pipelines(
        &self,
        data_pipeline_ids: &[Uuid],
    ) -> Result<Vec<PipelineRow>, DbError> {
        type Columns = (
            Uuid,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<DateTime<Utc>>,
            Option<String>,
        );
        let mut pipelines = Vec::new();
        for ids in data_pipeline_ids.chunks(READ_CHUNK) {
            let found: Vec<Columns> = sqlx::query_as(
                r#"SELECT "_id", "jobName", "jobNamespace", "lastRunState", "lastRunStartedAt", "lastErrorMessage"
                   FROM "DataPipeline"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
            )
            .bind(self.project_id)
            .bind(ids)
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
            pipelines.extend(found.into_iter().map(
                |(id, name, namespace, state, started, error)| PipelineRow {
                    data_pipeline_id: id,
                    job_name: name.unwrap_or_default(),
                    job_namespace: owned(namespace),
                    last_run_state: owned(state),
                    last_run_started_at: started.map(to_ms),
                    last_error_message: owned(error),
                },
            ));
        }
        Ok(pipelines)
    }

    async fn read_open_alert_counts(
        &self,
        data_asset_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, i64>, DbError> {
        let mut counts = HashMap::new();
        if data_asset_ids.is_empty() {
            return Ok(counts);
        }
        // Which table each data alert is about, the newest first.
        let mut table_of_alert: HashMap<Uuid, Uuid> = HashMap::new();
        let mut alerts: Vec<Uuid> = Vec::new();
        for ids in data_asset_ids.chunks(READ_CHUNK) {
            let found: Vec<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
                r#"SELECT "alertId", "dataAssetId" FROM "DataAlert"
                   WHERE "projectId" = $1 AND "dataAssetId" = ANY($2) AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC LIMIT $3"#,
            )
            .bind(self.project_id)
            .bind(ids)
            .bind(MAX_DATA_ALERT_ROWS)
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
            for (alert, table) in found {
                let (Some(alert), Some(table)) = (alert, table) else {
                    continue;
                };
                if table_of_alert.insert(alert, table).is_none() {
                    alerts.push(alert);
                }
            }
        }
        if alerts.is_empty() {
            return Ok(counts);
        }
        // Still open, and only the ones the reader may see: nobody in particular, or a run read
        // as root, sees the alerts that are not private.
        let root = InteractionProps::root();
        let reader = self.reader.unwrap_or(&root);
        for ids in alerts.chunks(READ_CHUNK) {
            let open = open_alerts(
                self.service,
                self.project_id,
                query([("_id", any_of(ids.iter().copied()))]),
                &query([("_id", json!(true))]),
                u32::try_from(ids.len()).unwrap_or(u32::MAX),
                reader,
            )
            .await?;
            for alert in open {
                if let Some(table) = row::id(&alert, "_id").and_then(|id| table_of_alert.get(&id)) {
                    *counts.entry(*table).or_insert(0) += 1;
                }
            }
        }
        Ok(counts)
    }

    async fn read_dashboards(
        &self,
        data_asset_ids: &[Uuid],
        limit: usize,
        drawn: Option<&[Uuid]>,
    ) -> Result<(Vec<DashboardRow>, i64), DbError> {
        if data_asset_ids.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let asked: Vec<Uuid> = data_asset_ids
            .iter()
            .chain(drawn.unwrap_or_default())
            .copied()
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        type Columns = (
            Uuid,
            Option<String>,
            Option<String>,
            Option<String>,
            Vec<Uuid>,
        );
        let found: Vec<Columns> = sqlx::query_as(
            r#"SELECT d."_id", d."name", d."tool", d."url", ARRAY(
                 SELECT r."dataAssetId" FROM "DataDashboardDataAsset" r
                 WHERE r."dataDashboardId" = d."_id" AND r."dataAssetId" = ANY($3)
               ) AS "reads"
               FROM "DataDashboard" d
               WHERE d."projectId" = $1 AND d."deletedAt" IS NULL AND EXISTS (
                 SELECT 1 FROM "DataDashboardDataAsset" r
                 WHERE r."dataDashboardId" = d."_id" AND r."dataAssetId" = ANY($2)
               )
               ORDER BY d."name" ASC, d."_id" ASC LIMIT $4"#,
        )
        .bind(self.project_id)
        .bind(data_asset_ids)
        .bind(&asked)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let total: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "DataDashboard" d
               WHERE d."projectId" = $1 AND d."deletedAt" IS NULL AND EXISTS (
                 SELECT 1 FROM "DataDashboardDataAsset" r
                 WHERE r."dataDashboardId" = d."_id" AND r."dataAssetId" = ANY($2)
               )"#,
        )
        .bind(self.project_id)
        .bind(data_asset_ids)
        .fetch_one(self.pool)
        .await
        .map_err(db)?;
        let dashboards = found
            .into_iter()
            .map(|(id, name, tool, url, reads)| DashboardRow {
                data_dashboard_id: id,
                name: name.unwrap_or_default(),
                tool: owned(tool),
                url: owned(url),
                data_asset_ids: reads,
            })
            .collect();
        Ok((dashboards, total))
    }

    async fn read_column_mappings(
        &self,
        pairs: &[TablePair],
        data_pipeline_id: Option<Uuid>,
    ) -> Result<HashMap<TablePair, Vec<ColumnMapping>>, DbError> {
        let mut columns: HashMap<TablePair, Vec<ColumnMapping>> = HashMap::new();
        if pairs.is_empty() {
            return Ok(columns);
        }
        let wanted: HashSet<TablePair> = pairs.iter().copied().collect();
        let distinct = |of: fn(&TablePair) -> Uuid| -> Vec<Uuid> {
            pairs
                .iter()
                .map(of)
                .collect::<HashSet<Uuid>>()
                .into_iter()
                .collect()
        };
        let upstream = distinct(|pair| pair.upstream);
        let downstream = distinct(|pair| pair.downstream);
        // Every row of the arrows asked about that names columns: rows of other arrows between
        // these tables are left out.
        let found: Vec<(Uuid, Uuid, Option<Value>)> = sqlx::query_as(
            r#"SELECT "upstreamDataAssetId", "downstreamDataAssetId", "columnMappings"
               FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "upstreamDataAssetId" = ANY($2)
                 AND "downstreamDataAssetId" = ANY($3) AND "columnMappings" IS NOT NULL
                 AND ($4::uuid IS NULL OR "dataPipelineId" = $4) AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC, "_id" ASC LIMIT $5"#,
        )
        .bind(self.project_id)
        .bind(&upstream)
        .bind(&downstream)
        .bind(data_pipeline_id)
        .bind(limit_of(MAX_DATA_LINEAGE_EDGE_ROWS))
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        for (upstream, downstream, mappings) in found {
            let pair = TablePair {
                upstream,
                downstream,
            };
            if !wanted.contains(&pair) {
                continue;
            }
            let merged = merge_column_mappings(
                columns.get(&pair).map(Vec::as_slice).unwrap_or_default(),
                mappings.as_ref(),
            );
            if !merged.is_empty() {
                columns.insert(pair, merged);
            }
        }
        Ok(columns)
    }

    async fn read_column_order(&self, data_asset_id: Uuid) -> Result<Vec<String>, DbError> {
        let found: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "columns" FROM "DataAsset"
               WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(data_asset_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let columns = found.flatten();
        Ok(read_data_asset_columns(columns.as_ref())
            .into_iter()
            .map(|column| column.name)
            .collect())
    }
}
