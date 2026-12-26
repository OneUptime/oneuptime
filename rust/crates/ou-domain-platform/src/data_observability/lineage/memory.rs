//! Lineage held in memory, for the tests of the drawings (Node's `LineageMemoryGraph.ts`, at
//! `9d77202ce4e`): tables, edges, pipelines, open alerts and dashboards, read the way the database
//! reader reads them, every read written down.

use crate::data_observability::lineage::alert::{AlertRow, AlertRowReader};
use crate::data_observability::lineage::columns::{merge_column_mappings, ColumnMapping};
use crate::data_observability::lineage::reader::{
    DashboardRow, Direction, EdgeRow, LineageReader, PipelineRow, TablePair, TableRow,
};
use crate::data_observability::lineage::types::{
    LineageEdge, LineageNode, NodeKind, Side, TableLineage,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The test's now.
pub(crate) fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-10T12:00:00.000Z")
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

/// `hours` before now.
pub(crate) fn hours_ago(hours: i64) -> DateTime<Utc> {
    now() - Duration::hours(hours)
}

/// A uuid of its own for each table, pipeline, dashboard and alert a test names.
pub(crate) fn uuid(kind: u32, index: u32) -> Uuid {
    Uuid::parse_str(&format!("{kind:08}-0000-4000-8000-{index:012}")).unwrap_or_default()
}

pub(crate) fn t(index: u32) -> Uuid {
    uuid(1, index)
}

pub(crate) fn p(index: u32) -> Uuid {
    uuid(2, index)
}

pub(crate) fn d(index: u32) -> Uuid {
    uuid(3, index)
}

/// One row's columns of an arrow between two tables, as a source named them.
#[derive(Debug, Clone)]
pub(crate) struct ColumnRow {
    pub(crate) pair: TablePair,
    pub(crate) mappings: Value,
    /// The pipeline whose run named them; none for query history or a view.
    pub(crate) data_pipeline_id: Option<Uuid>,
}

/// One read of dashboards: the tables asked about, the most read, the tables drawn.
pub(crate) type DashboardRead = (Vec<Uuid>, usize, Vec<Uuid>);

#[derive(Debug, Default)]
pub(crate) struct MemoryGraph {
    pub(crate) tables: HashMap<Uuid, TableRow>,
    pub(crate) edges: Vec<EdgeRow>,
    pub(crate) pipelines: HashMap<Uuid, PipelineRow>,
    pub(crate) open_alerts: HashMap<Uuid, i64>,
    pub(crate) dashboards: Vec<DashboardRow>,
    pub(crate) column_rows: Vec<ColumnRow>,
    pub(crate) column_orders: HashMap<Uuid, Vec<String>>,
    /// Rows to hand back however many are asked for: more rows than are read.
    pub(crate) overflow: bool,
    /// Every read the walk made, in order.
    pub(crate) edge_reads: Mutex<Vec<(Direction, Vec<Uuid>)>>,
    pub(crate) pipeline_edge_reads: Mutex<Vec<Uuid>>,
    pub(crate) alert_reads: Mutex<Vec<Vec<Uuid>>>,
    /// Each read of dashboards: the tables asked about, the most read, the tables drawn.
    pub(crate) dashboard_reads: Mutex<Vec<DashboardRead>>,
    /// Each read of columns, and the pipeline it was narrowed to.
    pub(crate) column_reads: Mutex<Vec<(Vec<TablePair>, Option<Uuid>)>>,
    pub(crate) column_order_reads: Mutex<Vec<Uuid>>,
}

impl MemoryGraph {
    /// A table that changes hourly and last changed half an hour ago: fresh.
    pub(crate) fn table(&mut self, id: Uuid) -> &mut TableRow {
        let key = id.to_string();
        self.tables.insert(
            id,
            TableRow {
                data_asset_id: id,
                asset_key: format!("public.table_{}", &key[key.len() - 4..]),
                name: None,
                database: Some("Warehouse".to_string()),
                asset_kind: Some("Table".to_string()),
                last_collected_at: Some(now()),
                last_changed_at: Some(now() - Duration::minutes(30)),
                update_interval_in_seconds: Some(3600),
                is_dropped: false,
            },
        );
        self.tables.entry(id).or_insert_with(|| unreachable_row(id))
    }

    /// Last changed a day ago, changing hourly: late.
    pub(crate) fn late_table(&mut self, id: Uuid) -> &mut TableRow {
        let table = self.table(id);
        table.last_changed_at = Some(hours_ago(24));
        table
    }

    pub(crate) fn pipeline(&mut self, id: Uuid) -> &mut PipelineRow {
        let key = id.to_string();
        self.pipelines.insert(
            id,
            PipelineRow {
                data_pipeline_id: id,
                job_name: format!("job_{}", &key[key.len() - 4..]),
                job_namespace: Some("airflow".to_string()),
                last_run_state: Some("COMPLETE".to_string()),
                last_run_started_at: Some(hours_ago(1)),
                last_error_message: None,
            },
        );
        self.pipelines
            .entry(id)
            .or_insert_with(|| unreachable_pipeline(id))
    }

    /// One table built from another, seen an hour ago.
    pub(crate) fn feeds(&mut self, upstream: Uuid, downstream: Uuid) -> &mut EdgeRow {
        self.edges.push(EdgeRow {
            upstream_data_asset_id: Some(upstream),
            downstream_data_asset_id: downstream,
            data_pipeline_id: None,
            source: None,
            last_seen_at: Some(hours_ago(1)),
        });
        let last = self.edges.len() - 1;
        &mut self.edges[last]
    }

    /// A writes row: the pipeline writes the table, whatever it reads.
    pub(crate) fn writes(&mut self, pipeline: Uuid, downstream: Uuid, at: DateTime<Utc>) {
        self.edges.push(EdgeRow {
            upstream_data_asset_id: None,
            downstream_data_asset_id: downstream,
            data_pipeline_id: Some(pipeline),
            source: None,
            last_seen_at: Some(at),
        });
    }

    /// A run of a pipeline, as OpenLineage ingest records it: for each table it wrote, a writes
    /// row, and a row from each table it read.
    pub(crate) fn runs(
        &mut self,
        pipeline: Uuid,
        reads: &[Uuid],
        writes: &[Uuid],
        at: DateTime<Utc>,
    ) {
        for output in writes {
            self.writes(pipeline, *output, at);
            for input in reads.iter().filter(|input| *input != output) {
                let row = self.feeds(*input, *output);
                row.data_pipeline_id = Some(pipeline);
                row.last_seen_at = Some(at);
            }
        }
    }

    /// The columns one row of an arrow names, by a pipeline's run when one is named.
    pub(crate) fn columns(
        &mut self,
        upstream: Uuid,
        downstream: Uuid,
        pairs: &[(&str, &str)],
        pipeline: Option<Uuid>,
    ) {
        self.column_rows.push(ColumnRow {
            pair: TablePair {
                upstream,
                downstream,
            },
            mappings: Value::Array(
                pairs
                    .iter()
                    .map(|(up, down)| json!({ "upstreamColumn": up, "downstreamColumn": down }))
                    .collect(),
            ),
            data_pipeline_id: pipeline,
        });
    }

    pub(crate) fn dashboard(&mut self, id: Uuid, name: &str, reads: &[Uuid]) -> &mut DashboardRow {
        self.dashboards.push(DashboardRow {
            data_dashboard_id: id,
            name: name.to_string(),
            tool: Some("Metabase".to_string()),
            url: None,
            data_asset_ids: reads.to_vec(),
        });
        let last = self.dashboards.len() - 1;
        &mut self.dashboards[last]
    }

    fn pad(&self, rows: Vec<EdgeRow>, limit: usize) -> Vec<EdgeRow> {
        if self.overflow && !rows.is_empty() {
            // As many as were asked for: the database had more.
            return (0..limit)
                .map(|index| rows[index % rows.len()].clone())
                .collect();
        }
        rows.into_iter().take(limit).collect()
    }
}

fn unreachable_row(id: Uuid) -> TableRow {
    TableRow {
        data_asset_id: id,
        asset_key: String::new(),
        name: None,
        database: None,
        asset_kind: None,
        last_collected_at: None,
        last_changed_at: None,
        update_interval_in_seconds: None,
        is_dropped: false,
    }
}

fn unreachable_pipeline(id: Uuid) -> PipelineRow {
    PipelineRow {
        data_pipeline_id: id,
        job_name: String::new(),
        job_namespace: None,
        last_run_state: None,
        last_run_started_at: None,
        last_error_message: None,
    }
}

#[async_trait]
impl LineageReader for MemoryGraph {
    async fn read_edges(
        &self,
        direction: Direction,
        data_asset_ids: &[Uuid],
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError> {
        self.edge_reads
            .lock()
            .push((direction, data_asset_ids.to_vec()));
        let ids: HashSet<Uuid> = data_asset_ids.iter().copied().collect();
        let rows = self
            .edges
            .iter()
            .filter(|row| match direction {
                Direction::Upstream => ids.contains(&row.downstream_data_asset_id),
                Direction::Downstream => row
                    .upstream_data_asset_id
                    .is_some_and(|upstream| ids.contains(&upstream)),
            })
            .cloned()
            .collect();
        Ok(self.pad(rows, limit))
    }

    async fn read_pipeline_edges(
        &self,
        data_pipeline_id: Uuid,
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError> {
        self.pipeline_edge_reads.lock().push(data_pipeline_id);
        let rows = self
            .edges
            .iter()
            .filter(|row| row.data_pipeline_id == Some(data_pipeline_id))
            .cloned()
            .collect();
        Ok(self.pad(rows, limit))
    }

    async fn read_tables(&self, data_asset_ids: &[Uuid]) -> Result<Vec<TableRow>, DbError> {
        Ok(data_asset_ids
            .iter()
            .filter_map(|id| self.tables.get(id).cloned())
            .collect())
    }

    async fn read_pipelines(
        &self,
        data_pipeline_ids: &[Uuid],
    ) -> Result<Vec<PipelineRow>, DbError> {
        Ok(data_pipeline_ids
            .iter()
            .filter_map(|id| self.pipelines.get(id).cloned())
            .collect())
    }

    async fn read_open_alert_counts(
        &self,
        data_asset_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, i64>, DbError> {
        self.alert_reads.lock().push(data_asset_ids.to_vec());
        Ok(data_asset_ids
            .iter()
            .filter_map(|id| self.open_alerts.get(id).map(|count| (*id, *count)))
            .collect())
    }

    async fn read_dashboards(
        &self,
        data_asset_ids: &[Uuid],
        limit: usize,
        drawn: Option<&[Uuid]>,
    ) -> Result<(Vec<DashboardRow>, i64), DbError> {
        let drawn = drawn.unwrap_or_default();
        self.dashboard_reads
            .lock()
            .push((data_asset_ids.to_vec(), limit, drawn.to_vec()));
        let asked: HashSet<Uuid> = data_asset_ids.iter().copied().collect();
        // Which tables each says it reads: those asked about and those drawn.
        let told: HashSet<Uuid> = asked.iter().chain(drawn).copied().collect();
        let reading: Vec<DashboardRow> = self
            .dashboards
            .iter()
            .filter(|dashboard| dashboard.data_asset_ids.iter().any(|id| asked.contains(id)))
            .map(|dashboard| DashboardRow {
                data_asset_ids: dashboard
                    .data_asset_ids
                    .iter()
                    .copied()
                    .filter(|id| told.contains(id))
                    .collect(),
                ..dashboard.clone()
            })
            .collect();
        let total = i64::try_from(reading.len()).unwrap_or(i64::MAX);
        Ok((reading.into_iter().take(limit).collect(), total))
    }

    async fn read_column_mappings(
        &self,
        pairs: &[TablePair],
        data_pipeline_id: Option<Uuid>,
    ) -> Result<HashMap<TablePair, Vec<ColumnMapping>>, DbError> {
        self.column_reads
            .lock()
            .push((pairs.to_vec(), data_pipeline_id));
        let wanted: HashSet<TablePair> = pairs.iter().copied().collect();
        let mut found: HashMap<TablePair, Vec<ColumnMapping>> = HashMap::new();
        for row in &self.column_rows {
            if data_pipeline_id.is_some() && row.data_pipeline_id != data_pipeline_id {
                continue;
            }
            if wanted.contains(&row.pair) {
                let merged = merge_column_mappings(
                    found.get(&row.pair).map(Vec::as_slice).unwrap_or_default(),
                    Some(&row.mappings),
                );
                if !merged.is_empty() {
                    found.insert(row.pair, merged);
                }
            }
        }
        Ok(found)
    }

    async fn read_column_order(&self, data_asset_id: Uuid) -> Result<Vec<String>, DbError> {
        self.column_order_reads.lock().push(data_asset_id);
        Ok(self
            .column_orders
            .get(&data_asset_id)
            .cloned()
            .unwrap_or_default())
    }
}

/// Data alerts in memory, some the reader may not see, every read written down.
#[derive(Debug, Default)]
pub(crate) struct MemoryAlerts {
    pub(crate) rows: Vec<AlertRow>,
    pub(crate) hidden: HashSet<Uuid>,
    pub(crate) columns: HashMap<Uuid, String>,
    /// The checks behind them cannot be read.
    pub(crate) are_checks_away: bool,
    pub(crate) reads: Mutex<Vec<String>>,
}

impl MemoryAlerts {
    pub(crate) fn on_table(&mut self, id: Uuid, table: u32, cause: Option<Uuid>) {
        self.rows.push(AlertRow {
            alert_id: id,
            data_asset_id: Some(t(table)),
            data_pipeline_id: None,
            data_store_id: Some(uuid(5, 1)),
            cause_alert_id: cause,
        });
    }

    pub(crate) fn on_pipeline(&mut self, id: Uuid, pipeline: u32, cause: Option<Uuid>) {
        self.rows.push(AlertRow {
            alert_id: id,
            data_asset_id: None,
            data_pipeline_id: Some(p(pipeline)),
            data_store_id: None,
            cause_alert_id: cause,
        });
    }

    pub(crate) fn on_store(&mut self, id: Uuid, cause: Option<Uuid>) {
        self.rows.push(AlertRow {
            alert_id: id,
            data_asset_id: None,
            data_pipeline_id: None,
            data_store_id: Some(uuid(5, 1)),
            cause_alert_id: cause,
        });
    }

    fn is_seen(&self, id: Uuid) -> bool {
        !self.hidden.contains(&id) && self.rows.iter().any(|row| row.alert_id == id)
    }

    fn row(&self, id: Uuid) -> Option<AlertRow> {
        self.rows.iter().find(|row| row.alert_id == id).cloned()
    }
}

#[async_trait]
impl AlertRowReader for MemoryAlerts {
    async fn read_alert(&self, alert_id: Uuid) -> Result<Option<AlertRow>, DbError> {
        self.reads.lock().push(format!("alert:{alert_id}"));
        let row = self.row(alert_id).filter(|_| self.is_seen(alert_id));
        // The alert it is a consequence of: theirs to see too.
        Ok(row.filter(|row| row.cause_alert_id.is_none_or(|cause| self.is_seen(cause))))
    }

    async fn read_subject(&self, alert_id: Uuid) -> Result<Option<AlertRow>, DbError> {
        self.reads.lock().push(format!("subject:{alert_id}"));
        Ok(self.row(alert_id).filter(|_| self.is_seen(alert_id)))
    }

    async fn read_consequences(
        &self,
        alert_id: Uuid,
        limit: usize,
    ) -> Result<(Vec<AlertRow>, usize), DbError> {
        self.reads.lock().push(format!("consequences:{alert_id}"));
        let rows: Vec<AlertRow> = self
            .rows
            .iter()
            .filter(|row| row.cause_alert_id == Some(alert_id))
            .filter(|row| self.is_seen(alert_id) && self.is_seen(row.alert_id))
            .cloned()
            .collect();
        let total = rows.len();
        Ok((rows.into_iter().take(limit).collect(), total))
    }

    async fn read_check_column(&self, alert_id: Uuid) -> Result<Option<String>, DbError> {
        if self.are_checks_away {
            return Err(DbError::Database("the database is away".to_string()));
        }
        Ok(self.columns.get(&alert_id).cloned())
    }
}

/// A card of the drawing.
pub(crate) fn node_of<'a>(nodes: &'a [LineageNode], id: &str) -> Option<&'a LineageNode> {
    nodes.iter().find(|node| node.id == id)
}

/// A table's card of the drawing.
pub(crate) fn table_card(lineage: &TableLineage, id: Uuid) -> Option<&LineageNode> {
    node_of(&lineage.nodes, &format!("table:{id}"))
}

/// The tables drawn, in the drawing's order, on one side or all.
pub(crate) fn table_ids(nodes: &[LineageNode], side: Option<Side>) -> Vec<Uuid> {
    nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Table && side.is_none_or(|side| node.side == side))
        .filter_map(|node| node.data_asset_id().and_then(|id| Uuid::parse_str(id).ok()))
        .collect()
}

/// The arrows between two tables, `<up>><down>`, in order.
pub(crate) fn feeds_pairs(edges: &[LineageEdge]) -> Vec<String> {
    let mut pairs: Vec<String> = edges
        .iter()
        .filter(|edge| edge.kind == crate::data_observability::lineage::types::EdgeKind::Feeds)
        .map(|edge| {
            format!(
                "{}>{}",
                edge.source.trim_start_matches("table:"),
                edge.target.trim_start_matches("table:")
            )
        })
        .collect();
    pairs.sort();
    pairs
}

/// `<up>><down>` of two tables.
pub(crate) fn pair(upstream: Uuid, downstream: Uuid) -> String {
    format!("{upstream}>{downstream}")
}

/// The arrow from one card to another.
pub(crate) fn edge_between<'a>(
    edges: &'a [LineageEdge],
    source: &str,
    target: &str,
) -> Option<&'a LineageEdge> {
    edges
        .iter()
        .find(|edge| edge.source == source && edge.target == target)
}
