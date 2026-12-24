//! A table's lineage as one drawing: where its data comes from and where it goes, several steps
//! each way (Node's `Types/DataObservability/DataTableLineage.ts` and `DataLineageExpansion.ts`,
//! at `9d77202ce4e`).
//!
//! The drawing holds the table itself, the tables it is built from (upstream) and the tables built
//! from it (downstream), each with how it is now; the pipelines that write a table from data
//! OneUptime does not watch, drawn where that data comes in; and the dashboards built on the table
//! and the tables built from it. Each table shows its nearest neighbours each way, problems first,
//! and counts the rest, which pressing the count draws where they are.

use crate::data_observability::lineage::columns::{mappings_json, ColumnMapping};
use crate::data_observability::read_scope::iso;
use chrono::{DateTime, Utc};
use ou_sandbox::js::value::string_to_number;
use serde_json::{json, Map, Value};

/// The steps each way a drawing shows unless asked for another number.
pub const DEFAULT_DATA_LINEAGE_DEPTH: i64 = 3;
/// A pipeline's drawing: the tables it reads and the tables it writes, unless asked for more.
pub const DEFAULT_DATA_PIPELINE_LINEAGE_DEPTH: i64 = 1;
/// The most steps each way one drawing walks: the depth a data alert's cause is looked for at.
pub const MAX_DATA_LINEAGE_DEPTH: i64 = 5;
/// The most tables drawn next to one table, each way; the rest are counted.
pub const MAX_DATA_LINEAGE_NEIGHBORS: usize = 10;
/// The most tables drawn on each side of the table.
pub const MAX_DATA_LINEAGE_TABLES_PER_SIDE: usize = 120;
/// The most pipelines drawn writing one table from outside.
pub const MAX_DATA_LINEAGE_PIPELINES_PER_TABLE: usize = 5;
/// The most dashboards drawn; the rest are counted.
pub const MAX_DATA_LINEAGE_DASHBOARDS: usize = 25;
/// The longest pipeline error a card carries: the pipeline's page has all of it.
pub const MAX_DATA_LINEAGE_ERROR_LENGTH: usize = 500;
/// The most column pairs one answer carries, the arrows nearest the drawing's own card first.
pub const MAX_DATA_LINEAGE_COLUMN_MAPPINGS: usize = 10_000;
/// The most tables one drawing holds: its own, and the most each side.
pub const MAX_DATA_LINEAGE_DRAWN_TABLES: usize = 2 * MAX_DATA_LINEAGE_TABLES_PER_SIDE + 1;

/// What a card is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeKind {
    /// A table.
    Table,
    /// A pipeline.
    Pipeline,
    /// A dashboard, or a reverse ETL sync.
    Dashboard,
}

impl NodeKind {
    /// As the drawing says it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Table => "Table",
            Self::Pipeline => "Pipeline",
            Self::Dashboard => "Dashboard",
        }
    }
}

/// Where a card sits from the table the drawing is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    /// What it is built from.
    Upstream,
    /// The table, or pipeline, the drawing is about.
    Focus,
    /// What is built from it.
    Downstream,
}

impl Side {
    /// As the drawing says it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upstream => "Upstream",
            Self::Focus => "Focus",
            Self::Downstream => "Downstream",
        }
    }

    /// A side, as a request names one.
    pub fn read(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "Upstream" => Some(Self::Upstream),
            "Focus" => Some(Self::Focus),
            "Downstream" => Some(Self::Downstream),
            _ => None,
        }
    }
}

/// What an arrow says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdgeKind {
    /// One table is built from another.
    Feeds,
    /// A pipeline writes a table from data OneUptime does not watch.
    Writes,
    /// A dashboard or a reverse ETL sync reads a table.
    Reads,
}

impl EdgeKind {
    /// As the drawing says it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Feeds => "Feeds",
            Self::Writes => "Writes",
            Self::Reads => "Reads",
        }
    }
}

/// Where an edge of lineage was seen (`DataAssetLineageSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LineageSource {
    /// A pipeline's run read one table and wrote the other.
    Pipeline,
    /// The database's own record of the queries it ran.
    QueryHistory,
    /// The second is a view the database defines over the first.
    ViewDefinition,
}

impl LineageSource {
    /// As the column keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pipeline => "Pipeline",
            Self::QueryHistory => "Query History",
            Self::ViewDefinition => "View Definition",
        }
    }

    /// A source the column keeps, or none for one it does not know.
    pub fn read(value: Option<&str>) -> Option<Self> {
        match value? {
            "Pipeline" => Some(Self::Pipeline),
            "Query History" => Some(Self::QueryHistory),
            "View Definition" => Some(Self::ViewDefinition),
            _ => None,
        }
    }
}

/// The kinds a data asset is (`DATA_ASSET_KINDS`).
const DATA_ASSET_KINDS: [&str; 6] = [
    "Table",
    "View",
    "Materialized View",
    "Partitioned Table",
    "Foreign Table",
    "Storage Path",
];

/// A kind of data asset, or none for one it is not (`isDataAssetKind`).
pub fn data_asset_kind(value: Option<&str>) -> Option<String> {
    value
        .filter(|kind| DATA_ASSET_KINDS.contains(kind))
        .map(str::to_string)
}

/// `table:<id>`: a table's card.
pub fn table_node_id(data_asset_id: &str) -> String {
    format!("table:{data_asset_id}")
}

/// `pipeline:<id>`: a pipeline's card.
pub fn pipeline_node_id(data_pipeline_id: &str) -> String {
    format!("pipeline:{data_pipeline_id}")
}

/// `dashboard:<id>`: a dashboard's card.
pub fn dashboard_node_id(data_dashboard_id: &str) -> String {
    format!("dashboard:{data_dashboard_id}")
}

/// `<kind>:<source>><target>`: one arrow each.
pub fn edge_id(kind: EdgeKind, source: &str, target: &str) -> String {
    format!("{}:{source}>{target}", kind.as_str())
}

/// The steps each way a request asks for (`readDataLineageDepth`): a whole number from 1 to the
/// most, `fallback` when it names none or one that cannot be read. A number past the most is the
/// most, so a request for "all of it" draws what can be.
pub fn read_lineage_depth(value: Option<&Value>, fallback: i64) -> i64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if !text.trim().is_empty() => string_to_number(text),
        _ => f64::NAN,
    };
    if !number.is_finite() {
        return fallback;
    }
    clamp_depth_f64(number)
}

fn clamp_depth_f64(number: f64) -> i64 {
    // Within one and five, so the cast is exact.
    number.floor().clamp(1.0, MAX_DATA_LINEAGE_DEPTH as f64) as i64
}

/// Steps one way: a whole number from one to the most (`clampDepth`).
pub fn clamp_depth(depth: i64) -> i64 {
    depth.clamp(1, MAX_DATA_LINEAGE_DEPTH)
}

/// Whether a pipeline's latest run went wrong: it failed, or it was aborted.
pub fn is_failed_run_state(state: Option<&str>) -> bool {
    matches!(state, Some("FAIL" | "ABORT"))
}

/// Whether a pipeline is running now.
pub fn is_running_run_state(state: Option<&str>) -> bool {
    matches!(state, Some("START" | "RUNNING"))
}

/// A pipeline that moves data along an arrow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgePipeline {
    /// Its id.
    pub data_pipeline_id: String,
    /// Its job name.
    pub name: String,
    /// OpenLineage's: COMPLETE, FAIL, ABORT, START, RUNNING, RESCHEDULED; none before any run.
    pub last_run_state: Option<String>,
}

impl EdgePipeline {
    fn to_json(&self) -> Value {
        json!({
            "dataPipelineId": self.data_pipeline_id,
            "name": self.name,
            "lastRunState": self.last_run_state,
        })
    }
}

/// What a card carries beside what every card does.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeDetail {
    /// A table's.
    Table {
        /// Its id.
        data_asset_id: String,
        /// Its database's name.
        database: Option<String>,
        /// What kind of table it is.
        asset_kind: Option<String>,
        /// Fresh, Late, Unknown, Not Watched or Not Applicable.
        freshness: &'static str,
        /// How long it has been late; 0 when it is not.
        late_by_seconds: i64,
        /// Dropped from its database.
        is_dropped: bool,
        /// Its open alerts that the drawing's reader may see.
        open_alert_count: i64,
        /// Tables next to it upstream that are not drawn.
        hidden_upstream_count: usize,
        /// Tables next to it downstream that are not drawn.
        hidden_downstream_count: usize,
    },
    /// A pipeline's.
    Pipeline {
        /// Its id.
        data_pipeline_id: String,
        /// Its job's namespace.
        job_namespace: Option<String>,
        /// How its latest run went.
        last_run_state: Option<String>,
        /// When its latest run started.
        last_run_started_at: Option<DateTime<Utc>>,
        /// Its latest error, cut to what a card carries.
        last_error_message: Option<String>,
        /// On its own drawing: the tables it reads and writes that are not drawn.
        hidden: Option<(usize, usize)>,
    },
    /// A dashboard's.
    Dashboard {
        /// Its id.
        data_dashboard_id: String,
        /// The BI tool it is in.
        tool: Option<String>,
        /// Where it is.
        url: Option<String>,
    },
}

/// One card of a drawing.
#[derive(Debug, Clone, PartialEq)]
pub struct LineageNode {
    /// `table:<id>`, `pipeline:<id>` or `dashboard:<id>`.
    pub id: String,
    /// What it is.
    pub kind: NodeKind,
    /// Where it sits.
    pub side: Side,
    /// Its steps from the drawing's own card: negative upstream.
    pub depth: i64,
    /// A table's `schema.table` key, a pipeline's job name, a dashboard's name.
    pub name: String,
    /// What its kind carries.
    pub detail: NodeDetail,
}

impl LineageNode {
    /// A table's id, for a table's card.
    pub fn data_asset_id(&self) -> Option<&str> {
        match &self.detail {
            NodeDetail::Table { data_asset_id, .. } => Some(data_asset_id),
            _ => None,
        }
    }

    /// A pipeline's id, for a pipeline's card.
    pub fn data_pipeline_id(&self) -> Option<&str> {
        match &self.detail {
            NodeDetail::Pipeline {
                data_pipeline_id, ..
            } => Some(data_pipeline_id),
            _ => None,
        }
    }

    /// The card as the drawing hands it back.
    pub fn to_json(&self) -> Value {
        let mut card = Map::new();
        card.insert("id".to_string(), json!(self.id));
        card.insert("kind".to_string(), json!(self.kind.as_str()));
        card.insert("side".to_string(), json!(self.side.as_str()));
        card.insert("depth".to_string(), json!(self.depth));
        card.insert("name".to_string(), json!(self.name));
        let detail = match &self.detail {
            NodeDetail::Table {
                data_asset_id,
                database,
                asset_kind,
                freshness,
                late_by_seconds,
                is_dropped,
                open_alert_count,
                hidden_upstream_count,
                hidden_downstream_count,
            } => json!({
                "dataAssetId": data_asset_id,
                "database": database,
                "assetKind": asset_kind,
                "freshness": freshness,
                "lateBySeconds": late_by_seconds,
                "isDropped": is_dropped,
                "openAlertCount": open_alert_count,
                "hiddenUpstreamCount": hidden_upstream_count,
                "hiddenDownstreamCount": hidden_downstream_count,
            }),
            NodeDetail::Pipeline {
                data_pipeline_id,
                job_namespace,
                last_run_state,
                last_run_started_at,
                last_error_message,
                hidden,
            } => {
                let mut pipeline = json!({
                    "dataPipelineId": data_pipeline_id,
                    "jobNamespace": job_namespace,
                    "lastRunState": last_run_state,
                    "lastRunStartedAt": last_run_started_at.map(iso),
                    "lastErrorMessage": last_error_message,
                });
                if let (Some((upstream, downstream)), Some(fields)) =
                    (hidden, pipeline.as_object_mut())
                {
                    fields.insert("hiddenUpstreamCount".to_string(), json!(upstream));
                    fields.insert("hiddenDownstreamCount".to_string(), json!(downstream));
                }
                pipeline
            }
            NodeDetail::Dashboard {
                data_dashboard_id,
                tool,
                url,
            } => json!({
                "dataDashboardId": data_dashboard_id,
                "tool": tool,
                "url": url,
            }),
        };
        if let Value::Object(fields) = detail {
            card.extend(fields);
        }
        Value::Object(card)
    }
}

/// One arrow of a drawing.
#[derive(Debug, Clone, PartialEq)]
pub struct LineageEdge {
    /// `<kind>:<source>><target>`.
    pub id: String,
    /// The card it leaves.
    pub source: String,
    /// The card it reaches.
    pub target: String,
    /// What it says.
    pub kind: EdgeKind,
    /// Every source that saw a Feeds edge.
    pub seen_in: Vec<LineageSource>,
    /// The pipelines that move data along it, a failed run first.
    pub pipelines: Vec<EdgePipeline>,
    /// When it was last seen; none for a dashboard's read.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Which columns of the upstream table feed which columns of the downstream one, when asked
    /// for and a source named them.
    pub column_mappings: Option<Vec<ColumnMapping>>,
}

impl LineageEdge {
    /// A dashboard's read of a table.
    pub fn dashboard_read(table_node: String, dashboard_node: String) -> Self {
        Self {
            id: edge_id(EdgeKind::Reads, &table_node, &dashboard_node),
            source: table_node,
            target: dashboard_node,
            kind: EdgeKind::Reads,
            seen_in: Vec::new(),
            pipelines: Vec::new(),
            last_seen_at: None,
            column_mappings: None,
        }
    }

    /// The arrow as the drawing hands it back.
    pub fn to_json(&self) -> Value {
        let mut arrow = json!({
            "id": self.id,
            "source": self.source,
            "target": self.target,
            "kind": self.kind.as_str(),
            "seenIn": self.seen_in.iter().map(|source| source.as_str()).collect::<Vec<_>>(),
            "pipelines": self.pipelines.iter().map(EdgePipeline::to_json).collect::<Vec<_>>(),
            "lastSeenAt": self.last_seen_at.map(iso),
        });
        if let (Some(mappings), Some(fields)) = (&self.column_mappings, arrow.as_object_mut()) {
            fields.insert("columnMappings".to_string(), mappings_json(mappings));
        }
        arrow
    }
}

/// What a drawing picks out on a data alert's page: the way up to the alert it is a consequence
/// of, and down to each alert it caused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineageHighlight {
    /// Every card along the ways, the drawing's own among them.
    pub node_ids: Vec<String>,
    /// Every arrow along them.
    pub edge_ids: Vec<String>,
    /// Where the way up ends.
    pub cause_node_ids: Vec<String>,
    /// Where the ways down end.
    pub consequence_node_ids: Vec<String>,
    /// A cause or consequence that is a pipeline drawn only on arrows.
    pub data_pipeline_ids: Vec<String>,
    /// Of those, the cause's.
    pub cause_data_pipeline_ids: Vec<String>,
    /// And those an alert it caused is on.
    pub consequence_data_pipeline_ids: Vec<String>,
}

impl LineageHighlight {
    fn to_json(&self) -> Value {
        json!({
            "nodeIds": self.node_ids,
            "edgeIds": self.edge_ids,
            "causeNodeIds": self.cause_node_ids,
            "consequenceNodeIds": self.consequence_node_ids,
            "dataPipelineIds": self.data_pipeline_ids,
            "causeDataPipelineIds": self.cause_data_pipeline_ids,
            "consequenceDataPipelineIds": self.consequence_data_pipeline_ids,
        })
    }
}

/// A drawing (`DataTableLineage`).
#[derive(Debug, Clone, PartialEq)]
pub struct TableLineage {
    /// The card the drawing is about: a table's, or a pipeline's.
    pub focus_node_id: String,
    /// The steps each way this drawing walked.
    pub depth: i64,
    /// Its cards.
    pub nodes: Vec<LineageNode>,
    /// Its arrows, in one order.
    pub edges: Vec<LineageEdge>,
    /// Dashboards built on the drawn tables that are not drawn.
    pub hidden_dashboard_count: i64,
    /// The tables next to the drawn ones that are not drawn, upstream, each counted once.
    pub hidden_upstream_total: Option<usize>,
    /// And downstream.
    pub hidden_downstream_total: Option<usize>,
    /// More lineage than one drawing holds.
    pub is_truncated: bool,
    /// On a data alert's page: the ways to its cause and to the alerts it caused.
    pub highlight: Option<LineageHighlight>,
    /// A pipeline's drawing asked for with its columns: the columns of the first table it writes
    /// whose arrow names some, in that table's own order.
    pub column_order: Option<Vec<String>>,
}

impl TableLineage {
    /// The drawing as its routes hand it back.
    pub fn to_json(&self) -> Value {
        let mut drawing = json!({
            "focusNodeId": self.focus_node_id,
            "depth": self.depth,
            "nodes": self.nodes.iter().map(LineageNode::to_json).collect::<Vec<_>>(),
            "edges": self.edges.iter().map(LineageEdge::to_json).collect::<Vec<_>>(),
            "hiddenDashboardCount": self.hidden_dashboard_count,
            "isTruncated": self.is_truncated,
        });
        let Some(fields) = drawing.as_object_mut() else {
            return drawing;
        };
        if let Some(total) = self.hidden_upstream_total {
            fields.insert("hiddenUpstreamTotal".to_string(), json!(total));
        }
        if let Some(total) = self.hidden_downstream_total {
            fields.insert("hiddenDownstreamTotal".to_string(), json!(total));
        }
        if let Some(highlight) = &self.highlight {
            fields.insert("highlight".to_string(), highlight.to_json());
        }
        if let Some(order) = &self.column_order {
            fields.insert("columnOrder".to_string(), json!(order));
        }
        drawing
    }

    /// The card of this id.
    pub fn node(&self, id: &str) -> Option<&LineageNode> {
        self.nodes.iter().find(|node| node.id == id)
    }
}

/// The next tables a card does not draw, drawn where it is (`DataLineageExpansion`).
#[derive(Debug, Clone, PartialEq)]
pub struct LineageExpansion {
    /// The card pressed, as the request named it.
    pub node_id: String,
    /// Which of its ways.
    pub side: Side,
    /// How many tables that way the card still does not draw.
    pub hidden_count: usize,
    /// The cards drawn now.
    pub nodes: Vec<LineageNode>,
    /// The arrows drawn now.
    pub edges: Vec<LineageEdge>,
    /// How many dashboards built on the drawn tables are not drawn, all told, once tables are
    /// drawn downstream; none when none are.
    pub hidden_dashboard_count: Option<i64>,
    /// More lineage than was read.
    pub is_truncated: bool,
}

impl LineageExpansion {
    /// The expansion as its route hands it back.
    pub fn to_json(&self) -> Value {
        json!({
            "nodeId": self.node_id,
            "side": self.side.as_str(),
            "hiddenCount": self.hidden_count,
            "nodes": self.nodes.iter().map(LineageNode::to_json).collect::<Vec<_>>(),
            "edges": self.edges.iter().map(LineageEdge::to_json).collect::<Vec<_>>(),
            "hiddenDashboardCount": self.hidden_dashboard_count,
            "isTruncated": self.is_truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_depth_is_a_whole_number_from_one_to_the_most() {
        let fallback = DEFAULT_DATA_LINEAGE_DEPTH;
        for (given, read) in [
            (json!(2), 2),
            (json!(2.9), 2),
            (json!(0), 1),
            (json!(-4), 1),
            (json!(50), MAX_DATA_LINEAGE_DEPTH),
            (json!("4"), 4),
            (json!(" 2 "), 2),
            (json!("all"), fallback),
            (json!(""), fallback),
            (json!("  "), fallback),
            (json!(null), fallback),
            (json!(true), fallback),
        ] {
            assert_eq!(read_lineage_depth(Some(&given), fallback), read, "{given}");
        }
        assert_eq!(read_lineage_depth(None, fallback), fallback);
        assert_eq!(
            read_lineage_depth(None, DEFAULT_DATA_PIPELINE_LINEAGE_DEPTH),
            1
        );
    }

    #[test]
    fn each_kind_of_card_and_arrow_has_a_name_of_its_own() {
        assert_eq!(table_node_id("a"), "table:a");
        assert_eq!(pipeline_node_id("a"), "pipeline:a");
        assert_eq!(dashboard_node_id("a"), "dashboard:a");
        assert_eq!(
            edge_id(EdgeKind::Feeds, "table:a", "table:b"),
            "Feeds:table:a>table:b"
        );
    }

    #[test]
    fn a_failed_or_aborted_run_went_wrong_and_a_started_one_is_running() {
        assert!(is_failed_run_state(Some("FAIL")));
        assert!(is_failed_run_state(Some("ABORT")));
        for state in [Some("COMPLETE"), Some("START"), None] {
            assert!(!is_failed_run_state(state));
        }
        assert!(is_running_run_state(Some("START")));
        assert!(is_running_run_state(Some("RUNNING")));
        assert!(!is_running_run_state(Some("FAIL")));
    }

    #[test]
    fn a_source_the_column_does_not_know_is_none() {
        assert_eq!(
            LineageSource::read(Some("Query History")),
            Some(LineageSource::QueryHistory)
        );
        assert_eq!(LineageSource::read(Some("Spark")), None);
        assert_eq!(LineageSource::read(None), None);
    }
}
