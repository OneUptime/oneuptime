//! The project's lineage map, worked out from the rows read (Node's
//! `Types/DataObservability/DataLineageMap.ts`, at `9d77202ce4e`): which flows one map draws,
//! which BI dashboards fit in the room they leave, and the map itself - free of the database.
//!
//! Every arrow on it is a fact OneUptime recorded, never a guess: one table built from another,
//! a pipeline or a service writing a table, a service or a dashboard reading one. A drawing past
//! a few hundred cards is read by nobody, so the map holds the flows seen most recently first, at
//! most [`MAX_DATA_LINEAGE_MAP_NODES`] cards, and says when there were more.

use crate::data_observability::asset_facts::data_asset_freshness;
use crate::data_observability::bi_lineage::{BiSource, DashboardDataset, DashboardUpstream};
use crate::data_observability::js::js_trim;
use crate::data_observability::lineage::columns::compare_js;
use crate::data_observability::lineage::reader::{EdgeRow, PipelineRow, TableRow};
use crate::data_observability::lineage::types::{is_failed_run_state, LineageSource};
use crate::data_observability::read_scope::iso;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The most lineage rows read, the newest first.
pub const MAX_DATA_LINEAGE_MAP_LINEAGE_ROWS: usize = 5_000;
/// The most rows of services reading and writing tables read, the newest first.
pub const MAX_DATA_LINEAGE_MAP_USAGE_ROWS: usize = 5_000;
/// The most cards one map draws.
pub const MAX_DATA_LINEAGE_MAP_NODES: usize = 400;
/// The most dashboards one map draws, of the cards above.
pub const MAX_DATA_LINEAGE_MAP_DASHBOARDS: usize = 100;
/// The most operations an arrow from a service names.
pub const MAX_DATA_LINEAGE_MAP_OPERATIONS: usize = 6;
/// The most tables a map that starts somewhere reads the flows of.
pub const MAX_DATA_LINEAGE_MAP_FOCUS_TABLES: usize = 1_000;
/// The most pipelines, services and dashboards one search of the map matches.
pub const MAX_DATA_LINEAGE_MAP_SEARCH_MATCHES: usize = 100;
/// The longest search the map takes.
pub const MAX_DATA_LINEAGE_MAP_SEARCH_LENGTH: usize = 100;
/// The most BI tools the map tells of whose dashboards are on no watched table.
pub const MAX_DATA_LINEAGE_MAP_BI_TOOLS: i64 = 20;
/// The most BI dashboards read to fill the room the flows leave.
pub const MAX_DATA_LINEAGE_MAP_BI_DASHBOARD_ROWS: usize = 300;
/// The most tables drawn for a dashboard no flow draws.
pub const MAX_DATA_LINEAGE_MAP_TABLES_PER_DASHBOARD: usize = 10;
/// The most datasets drawn for a dashboard on no watched table.
pub const MAX_DATA_LINEAGE_MAP_DATASETS_PER_DASHBOARD: usize = 5;
/// The most sources drawn for one dataset.
pub const MAX_DATA_LINEAGE_MAP_SOURCES_PER_DATASET: usize = 5;

/// Where a map starts: the whole project, one database, one BI tool, or a search of the whole
/// project. Any combination narrows it together (`DataLineageMapRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapRequest {
    /// The flows of this database's tables.
    pub data_store_id: Option<Uuid>,
    /// The dashboards of this BI tool, their tables, and the flows those tables join.
    pub data_bi_connection_id: Option<Uuid>,
    /// The flows of what these words name.
    pub search: Option<String>,
}

impl MapRequest {
    /// Whether it starts the map somewhere (`isFocusedDataLineageMapRequest`).
    pub fn is_focused(&self) -> bool {
        self.data_store_id.is_some()
            || self.data_bi_connection_id.is_some()
            || self.search.is_some()
    }
}

/// `^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`, in any case.
fn is_uuid_text(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(index, c)| match index {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A map's request as sent, or why it is refused (`readDataLineageMapRequest`).
pub fn read_map_request(body: &Value) -> Result<MapRequest, String> {
    let fields = match body {
        Value::Null => return Ok(MapRequest::default()),
        Value::Object(fields) => fields,
        _ => return Err("Send the map's request as an object.".to_string()),
    };
    let id_of = |key: &str, refused: &str| -> Result<Option<Uuid>, String> {
        match fields.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) if text.is_empty() => Ok(None),
            Some(Value::String(text)) if is_uuid_text(text) => Ok(Uuid::parse_str(text).ok()),
            Some(_) => Err(refused.to_string()),
        }
    };
    let data_store_id = id_of("dataStoreId", "Name the database by its ID.")?;
    let data_bi_connection_id = id_of("dataBiConnectionId", "Name the BI tool by its ID.")?;
    let search =
        match fields.get("search") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => {
                let words = js_trim(text);
                if words.encode_utf16().count() > MAX_DATA_LINEAGE_MAP_SEARCH_LENGTH {
                    return Err(format!(
                        "Search for at most {MAX_DATA_LINEAGE_MAP_SEARCH_LENGTH} characters."
                    ));
                }
                (!words.is_empty()).then(|| words.to_string())
            }
            Some(_) => return Err(
                "Search for words: a table's name, or a pipeline's, a service's or a dashboard's."
                    .to_string(),
            ),
        };
    Ok(MapRequest {
        data_store_id,
        data_bi_connection_id,
        search,
    })
}

/// A service seen reading or writing a table in its spans (`DataLineageMapUsageRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    /// The table.
    pub data_asset_id: Uuid,
    /// The service; none when only its name is known.
    pub service_id: Option<Uuid>,
    /// Its name.
    pub service_name: String,
    /// It writes the table; else it reads it.
    pub is_write: bool,
    /// The statements it ran on the table (SELECT, INSERT...).
    pub operations: Vec<String>,
    /// When it was last seen.
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// A BI dashboard as the map reads it (`DataLineageMapDashboardRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapDashboardRow {
    /// Its id.
    pub data_dashboard_id: Uuid,
    /// Its name.
    pub name: String,
    /// Its BI tool.
    pub tool: Option<String>,
    /// Where it is.
    pub url: Option<String>,
    /// The tables it is built on, of those asked about.
    pub data_asset_ids: Vec<Uuid>,
    /// What its tool says it is built on (Power BI): its datasets and their data sources.
    pub upstream: Option<DashboardUpstream>,
}

/// What was chosen to draw, before the tables, pipelines and dashboards are read
/// (`DataLineageMapChoice`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowChoice {
    /// The lineage rows drawn.
    pub lineage: Vec<EdgeRow>,
    /// The usage rows drawn.
    pub usages: Vec<UsageRow>,
    /// The tables they need, in order.
    pub data_asset_ids: Vec<Uuid>,
    /// The pipelines they need, in order.
    pub data_pipeline_ids: Vec<Uuid>,
    /// Cards left for dashboards.
    pub dashboard_room: usize,
    /// Cards the flows draw.
    pub node_count: usize,
    /// A flow left out, or more rows than were read.
    pub is_truncated: bool,
    /// The tables the flows read need that are not drawn, each once.
    pub hidden_table_count: usize,
    /// More rows than were read: there are at least that many.
    pub is_hidden_table_count_at_least: bool,
}

/// The dashboards drawn in the room the flows leave (`DataLineageMapBiChoice`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiChoice {
    /// On watched tables no flow draws, each with the tables drawn for it.
    pub table_dashboards: Vec<MapDashboardRow>,
    /// On no watched table, drawn with what their tool says they are built on.
    pub upstream_dashboards: Vec<MapDashboardRow>,
    /// The tables they need drawn that no flow draws.
    pub data_asset_ids: Vec<Uuid>,
    /// One was passed over for room.
    pub is_truncated: bool,
    /// The cards they add.
    pub node_count: usize,
}

impl BiChoice {
    /// Two choices drawn together, the first's dashboards first (`combineDataLineageMapBiChoices`).
    pub fn combined(self, second: BiChoice) -> BiChoice {
        let ids: BTreeSet<Uuid> = self
            .data_asset_ids
            .iter()
            .chain(&second.data_asset_ids)
            .copied()
            .collect();
        BiChoice {
            table_dashboards: [self.table_dashboards, second.table_dashboards].concat(),
            upstream_dashboards: [self.upstream_dashboards, second.upstream_dashboards].concat(),
            data_asset_ids: ids.into_iter().collect(),
            is_truncated: self.is_truncated || second.is_truncated,
            node_count: self.node_count + second.node_count,
        }
    }

    /// The dashboards it draws, by id (`getDataLineageMapBiDashboardIds`).
    pub fn dashboard_ids(&self) -> Vec<Uuid> {
        self.table_dashboards
            .iter()
            .chain(&self.upstream_dashboards)
            .map(|row| row.data_dashboard_id)
            .collect()
    }
}

/// `table:<id>`.
pub fn map_table_node_id(id: Uuid) -> String {
    format!("table:{id}")
}

/// `pipeline:<id>`.
pub fn map_pipeline_node_id(id: Uuid) -> String {
    format!("pipeline:{id}")
}

/// `dashboard:<id>`.
pub fn map_dashboard_node_id(id: Uuid) -> String {
    format!("dashboard:{id}")
}

fn part(text: Option<&str>) -> String {
    js_trim(text.unwrap_or_default()).to_lowercase()
}

/// A dataset by its id in its tool; one with none by its name and workspace.
pub fn map_dataset_node_id(dataset: &DashboardDataset) -> String {
    match &dataset.id {
        Some(id) => format!("dataset:{}", id.to_lowercase()),
        None => format!(
            "dataset-name:{}|{}",
            part(dataset.workspace.as_deref()),
            part(Some(&dataset.name))
        ),
    }
}

/// A data source by what it is and where.
pub fn map_source_node_id(source: &BiSource) -> String {
    format!(
        "source:{}|{}|{}|{}",
        part(Some(&source.kind)),
        part(source.server.as_deref()),
        part(source.database.as_deref()),
        part(source.location.as_deref())
    )
}

/// A service by its id; one known only by name, by its name.
pub fn map_service_node_id(service_id: Option<Uuid>, service_name: &str) -> String {
    match service_id {
        Some(id) => format!("service:{id}"),
        None => format!("service-name:{}", js_trim(service_name).to_lowercase()),
    }
}

/// The cards a dashboard on no watched table is drawn with: its datasets, each with its sources,
/// or the sources its tool names with no dataset between (`getLineageMapUpstreamCards`).
#[derive(Debug)]
pub struct UpstreamCards<'a> {
    /// Each dataset, its card and its sources' cards.
    pub datasets: Vec<DatasetCard<'a>>,
    /// Sources drawn reading straight into the dashboard.
    pub sources: Vec<SourceCard<'a>>,
}

/// A source's card: its node id, and the source.
pub type SourceCard<'a> = (String, &'a BiSource);

/// A dataset's card: its node id, the dataset, and its sources' cards.
pub type DatasetCard<'a> = (String, &'a DashboardDataset, Vec<SourceCard<'a>>);

/// The cards of what a dashboard is built on.
pub fn upstream_cards(upstream: Option<&DashboardUpstream>) -> UpstreamCards<'_> {
    let Some(upstream) = upstream else {
        return UpstreamCards {
            datasets: Vec::new(),
            sources: Vec::new(),
        };
    };
    fn source_card(source: &BiSource) -> (String, &BiSource) {
        (map_source_node_id(source), source)
    }
    let datasets: Vec<_> = upstream
        .datasets
        .iter()
        .take(MAX_DATA_LINEAGE_MAP_DATASETS_PER_DASHBOARD)
        .map(|dataset| {
            (
                map_dataset_node_id(dataset),
                dataset,
                dataset
                    .sources
                    .iter()
                    .take(MAX_DATA_LINEAGE_MAP_SOURCES_PER_DATASET)
                    .map(source_card)
                    .collect(),
            )
        })
        .collect();
    let sources = if datasets.is_empty() {
        upstream
            .sources
            .iter()
            .take(MAX_DATA_LINEAGE_MAP_SOURCES_PER_DATASET)
            .map(source_card)
            .collect()
    } else {
        Vec::new()
    };
    UpstreamCards { datasets, sources }
}

fn upstream_node_ids(cards: &UpstreamCards<'_>) -> Vec<String> {
    let mut seen = HashSet::new();
    cards
        .datasets
        .iter()
        .flat_map(|(id, _, sources)| {
            std::iter::once(id.clone()).chain(sources.iter().map(|(id, _)| id.clone()))
        })
        .chain(cards.sources.iter().map(|(id, _)| id.clone()))
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

fn time_of(at: Option<DateTime<Utc>>) -> i64 {
    at.map_or(0, |at| at.timestamp_millis())
}

/// The cards a lineage row needs.
fn lineage_row_nodes(row: &EdgeRow) -> Option<Vec<String>> {
    let downstream = map_table_node_id(row.downstream_data_asset_id);
    if let Some(upstream) = row.upstream_data_asset_id {
        // A table built from itself (an append, a merge): no flow to draw.
        if upstream == row.downstream_data_asset_id {
            return None;
        }
        return Some(vec![map_table_node_id(upstream), downstream]);
    }
    row.data_pipeline_id
        .map(|pipeline| vec![map_pipeline_node_id(pipeline), downstream])
}

fn usage_row_nodes(row: &UsageRow) -> Option<Vec<String>> {
    if js_trim(&row.service_name).is_empty() && row.service_id.is_none() {
        return None;
    }
    Some(vec![
        map_service_node_id(row.service_id, &row.service_name),
        map_table_node_id(row.data_asset_id),
    ])
}

/// Which flows the map draws (`chooseDataLineageMapFlows`): every flow, newest first, as long as
/// the cards it needs fit in the most a map draws; a flow whose cards are drawn already always
/// fits. The room left goes to dashboards. A flow left out, or rows past those read, make the
/// map truncated.
pub fn choose_flows(
    lineage: Vec<EdgeRow>,
    usages: Vec<UsageRow>,
    max_nodes: usize,
    had_more_rows: bool,
) -> FlowChoice {
    enum Row {
        Lineage(EdgeRow),
        Usage(UsageRow),
    }
    let mut flows: Vec<(Vec<String>, i64, Row)> = Vec::new();
    for row in lineage {
        if let Some(nodes) = lineage_row_nodes(&row) {
            flows.push((nodes, time_of(row.last_seen_at), Row::Lineage(row)));
        }
    }
    for row in usages {
        if let Some(nodes) = usage_row_nodes(&row) {
            flows.push((nodes, time_of(row.last_seen_at), Row::Usage(row)));
        }
    }
    // Newest first; ties in the order read, so a choice is the same each time.
    flows.sort_by_key(|(_, at, _)| std::cmp::Reverse(*at));
    let mut drawn: HashSet<String> = HashSet::new();
    let mut choice = FlowChoice {
        is_truncated: had_more_rows,
        is_hidden_table_count_at_least: had_more_rows,
        ..FlowChoice::default()
    };
    let mut needed_by: Vec<Vec<String>> = Vec::new();
    for (nodes, _, row) in flows {
        let needed = nodes.iter().filter(|id| !drawn.contains(*id)).count();
        if drawn.len() + needed > max_nodes {
            choice.is_truncated = true;
            needed_by.push(nodes);
            continue;
        }
        drawn.extend(nodes.iter().cloned());
        needed_by.push(nodes);
        match row {
            Row::Lineage(row) => choice.lineage.push(row),
            Row::Usage(row) => choice.usages.push(row),
        }
    }
    let mut tables: BTreeSet<Uuid> = BTreeSet::new();
    let mut pipelines: BTreeSet<Uuid> = BTreeSet::new();
    for row in &choice.lineage {
        tables.insert(row.downstream_data_asset_id);
        tables.extend(row.upstream_data_asset_id);
        pipelines.extend(row.data_pipeline_id);
    }
    tables.extend(choice.usages.iter().map(|row| row.data_asset_id));
    // Every table a flow read needs that no drawn flow does: left out, each once.
    let hidden: HashSet<&String> = needed_by
        .iter()
        .flatten()
        .filter(|id| id.starts_with("table:") && !drawn.contains(*id))
        .collect();
    choice.hidden_table_count = hidden.len();
    choice.data_asset_ids = tables.into_iter().collect();
    choice.data_pipeline_ids = pipelines.into_iter().collect();
    choice.dashboard_room =
        MAX_DATA_LINEAGE_MAP_DASHBOARDS.min(max_nodes.saturating_sub(drawn.len()));
    choice.node_count = drawn.len();
    choice
}

/// Dashboards round-robin across BI tools, each tool's own order kept
/// (`interleaveBiDashboardsByTool`): one high-volume tool never fills the whole room.
pub fn interleave_by_tool(rows: Vec<MapDashboardRow>) -> Vec<MapDashboardRow> {
    let mut keys: Vec<String> = Vec::new();
    let mut buckets: HashMap<String, Vec<MapDashboardRow>> = HashMap::new();
    let total = rows.len();
    for row in rows.iter() {
        let key = js_trim(row.tool.as_deref().unwrap_or_default()).to_lowercase();
        if !buckets.contains_key(&key) {
            keys.push(key.clone());
        }
        buckets.entry(key).or_default().push(row.clone());
    }
    if keys.len() <= 1 {
        return rows;
    }
    let groups: Vec<Vec<MapDashboardRow>> =
        keys.iter().filter_map(|key| buckets.remove(key)).collect();
    let mut result = Vec::with_capacity(total);
    let mut index = 0;
    while result.len() < total {
        for group in &groups {
            if let Some(row) = group.get(index) {
                result.push(row.clone());
            }
        }
        index += 1;
    }
    result
}

/// Which more dashboards fit in the room the flows and the dashboards on their tables leave
/// (`chooseDataLineageMapBiDashboards`): first those on watched tables nothing else draws - each
/// with its tables - then those on no watched table, with their datasets and data sources.
/// Capacity and placement constraints for selecting BI dashboards on a lineage map.
#[derive(Debug, Clone, Copy)]
pub struct BiDashboardBudget<'a> {
    /// Data asset IDs already placed on the map.
    pub drawn_data_asset_ids: &'a HashSet<Uuid>,
    /// Dashboard IDs already placed on the map.
    pub drawn_dashboard_ids: &'a HashSet<Uuid>,
    /// Remaining node slots available on the map.
    pub node_room: i64,
    /// Remaining dashboard slots available on the map.
    pub dashboard_room: i64,
    /// Whether the query hit its row limit before reaching all candidate dashboards.
    pub had_more_rows: bool,
    /// Whether to interleave dashboards across BI tools.
    pub balance_by_tool: bool,
}

/// Balanced across BI tools unless asked not to; one too big for the room left is passed over,
/// and the map says there were more.
pub fn choose_bi_dashboards(
    rows: Vec<MapDashboardRow>,
    budget: &BiDashboardBudget<'_>,
) -> BiChoice {
    let &BiDashboardBudget {
        drawn_data_asset_ids,
        drawn_dashboard_ids,
        node_room,
        dashboard_room,
        had_more_rows,
        balance_by_tool,
    } = budget;
    let mut drawn: HashSet<Uuid> = drawn_data_asset_ids.clone();
    let mut drawn_upstream: HashSet<String> = HashSet::new();
    let mut data_asset_ids: BTreeSet<Uuid> = BTreeSet::new();
    let mut choice = BiChoice {
        is_truncated: had_more_rows,
        ..BiChoice::default()
    };
    let (mut nodes_left, mut dashboards_left) = (node_room, dashboard_room);
    let candidates: Vec<MapDashboardRow> = rows
        .into_iter()
        .filter(|row| !drawn_dashboard_ids.contains(&row.data_dashboard_id))
        .collect();
    let (on_tables, upstream_only): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|row| !row.data_asset_ids.is_empty());
    let (on_tables, upstream_only) = if balance_by_tool {
        (
            interleave_by_tool(on_tables),
            interleave_by_tool(upstream_only),
        )
    } else {
        (on_tables, upstream_only)
    };
    for row in on_tables {
        let mut seen = HashSet::new();
        let tables: Vec<Uuid> = row
            .data_asset_ids
            .iter()
            .copied()
            .filter(|id| seen.insert(*id))
            .take(MAX_DATA_LINEAGE_MAP_TABLES_PER_DASHBOARD)
            .collect();
        if tables.is_empty() {
            continue;
        }
        let needed: Vec<Uuid> = tables
            .iter()
            .copied()
            .filter(|id| !drawn.contains(id))
            .collect();
        let cost = i64::try_from(needed.len()).unwrap_or(i64::MAX) + 1;
        if dashboards_left <= 0 || cost > nodes_left {
            choice.is_truncated = true;
            continue;
        }
        drawn.extend(needed.iter().copied());
        data_asset_ids.extend(needed.iter().copied());
        nodes_left -= cost;
        dashboards_left -= 1;
        choice.table_dashboards.push(MapDashboardRow {
            data_asset_ids: tables,
            ..row
        });
    }
    for row in upstream_only {
        let ids = upstream_node_ids(&upstream_cards(row.upstream.as_ref()));
        if ids.is_empty() {
            continue;
        }
        let needed: Vec<String> = ids
            .into_iter()
            .filter(|id| !drawn_upstream.contains(id))
            .collect();
        let cost = i64::try_from(needed.len()).unwrap_or(i64::MAX) + 1;
        if dashboards_left <= 0 || cost > nodes_left {
            choice.is_truncated = true;
            continue;
        }
        drawn_upstream.extend(needed);
        nodes_left -= cost;
        dashboards_left -= 1;
        choice.upstream_dashboards.push(row);
    }
    choice.data_asset_ids = data_asset_ids.into_iter().collect();
    choice.node_count = usize::try_from(node_room - nodes_left).unwrap_or_default();
    choice
}

/// Where an arrow was seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Evidence {
    Pipeline,
    QueryHistory,
    ViewDefinition,
    Traces,
    BiTool,
}

impl Evidence {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Pipeline => "Pipeline",
            Self::QueryHistory => "Query History",
            Self::ViewDefinition => "View Definition",
            Self::Traces => "Traces",
            Self::BiTool => "BI Tool",
        }
    }

    fn of_lineage(source: Option<LineageSource>) -> Self {
        match source {
            Some(LineageSource::QueryHistory) => Self::QueryHistory,
            Some(LineageSource::ViewDefinition) => Self::ViewDefinition,
            _ => Self::Pipeline,
        }
    }
}

/// An arrow of the map, as it is built.
struct MapEdge {
    source: String,
    target: String,
    kind: &'static str,
    seen_in: Vec<Evidence>,
    /// Each pipeline's id, name and how its latest run went.
    pipelines: Vec<(Uuid, String, Option<String>)>,
    operations: Vec<String>,
    last_seen_at: Option<DateTime<Utc>>,
}

/// What the map is assembled from.
#[derive(Debug)]
pub struct MapParts<'a> {
    /// The flows chosen.
    pub choice: &'a FlowChoice,
    /// The tables read.
    pub tables: Vec<TableRow>,
    /// The pipelines read.
    pub pipelines: Vec<PipelineRow>,
    /// The dashboards on the flows' tables.
    pub dashboards: Vec<MapDashboardRow>,
    /// The dashboards drawn in the room left.
    pub bi: Option<BiChoice>,
    /// Each table's open alerts its reader may see.
    pub open_alert_counts: HashMap<Uuid, i64>,
    /// Now.
    pub now: DateTime<Utc>,
}

struct MapEdgeInput<'a> {
    kind: &'static str,
    source: &'a str,
    target: &'a str,
    evidence: Evidence,
    last_seen_at: Option<DateTime<Utc>>,
    pipeline: Option<&'a PipelineRow>,
    operations: &'a [String],
}

struct Assembly<'a> {
    tables: HashMap<Uuid, TableRow>,
    nodes: HashMap<String, Value>,
    edges: HashMap<String, MapEdge>,
    open_alert_counts: &'a HashMap<Uuid, i64>,
    now: DateTime<Utc>,
}

impl Assembly<'_> {
    fn add_table(&mut self, id: Uuid) -> Option<String> {
        let table = self.tables.get(&id)?;
        let node_id = map_table_node_id(id);
        if !self.nodes.contains_key(&node_id) {
            let (freshness, late_by_seconds) = data_asset_freshness(
                table.asset_kind.as_deref().unwrap_or_default(),
                table.last_collected_at,
                table.last_changed_at,
                table.update_interval_in_seconds,
                self.now,
            );
            let name = if !table.asset_key.is_empty() {
                table.asset_key.clone()
            } else {
                table
                    .name
                    .clone()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| id.to_string())
            };
            self.nodes.insert(
                node_id.clone(),
                json!({
                    "id": node_id,
                    "kind": "Table",
                    "name": name,
                    "dataAssetId": id.to_string(),
                    "database": table.database,
                    "assetKind": table.asset_kind,
                    "freshness": freshness.as_str(),
                    "lateBySeconds": late_by_seconds,
                    "isDropped": table.is_dropped,
                    "openAlertCount": self.open_alert_counts.get(&id).copied().unwrap_or(0),
                }),
            );
        }
        Some(node_id)
    }

    fn add_edge(&mut self, edge: MapEdgeInput<'_>) {
        let MapEdgeInput {
            kind,
            source,
            target,
            evidence,
            last_seen_at,
            pipeline,
            operations,
        } = edge;
        let id = format!("{kind}:{source}>{target}");
        let kept = self.edges.entry(id).or_insert_with(|| MapEdge {
            source: source.to_string(),
            target: target.to_string(),
            kind,
            seen_in: Vec::new(),
            pipelines: Vec::new(),
            operations: Vec::new(),
            last_seen_at: None,
        });
        if !kept.seen_in.contains(&evidence) {
            kept.seen_in.push(evidence);
        }
        if let Some(pipeline) = pipeline {
            if !kept
                .pipelines
                .iter()
                .any(|(id, ..)| *id == pipeline.data_pipeline_id)
            {
                kept.pipelines.push((
                    pipeline.data_pipeline_id,
                    pipeline.job_name.clone(),
                    pipeline.last_run_state.clone(),
                ));
            }
        }
        for operation in operations {
            if kept.operations.len() < MAX_DATA_LINEAGE_MAP_OPERATIONS
                && !kept.operations.contains(operation)
            {
                kept.operations.push(operation.clone());
            }
        }
        if let Some(at) = last_seen_at {
            if kept.last_seen_at.is_none_or(|kept| at > kept) {
                kept.last_seen_at = Some(at);
            }
        }
    }

    fn add_dashboard(&mut self, dashboard: &MapDashboardRow) -> String {
        let id = map_dashboard_node_id(dashboard.data_dashboard_id);
        let name = if dashboard.name.is_empty() {
            dashboard.data_dashboard_id.to_string()
        } else {
            dashboard.name.clone()
        };
        self.nodes.insert(
            id.clone(),
            json!({
                "id": id,
                "kind": "Dashboard",
                "name": name,
                "dataDashboardId": dashboard.data_dashboard_id.to_string(),
                "tool": dashboard.tool,
                "url": dashboard.url,
            }),
        );
        id
    }

    fn add_source(&mut self, node_id: &str, source: &BiSource) {
        if !self.nodes.contains_key(node_id) {
            self.nodes.insert(
                node_id.to_string(),
                json!({
                    "id": node_id,
                    "kind": "Source",
                    "name": source.name(),
                    "sourceType": source.kind,
                    "isDatabaseSource": source.is_database(),
                }),
            );
        }
    }
}

/// The map from what was chosen and read (`assembleDataLineageMap`): one card per service,
/// table, pipeline and dashboard, one arrow per pair and kind, every place it was seen together.
/// A flow whose table or pipeline is gone is left out: an arrow to nothing says nothing true.
pub fn assemble_map(parts: MapParts<'_>) -> Value {
    let choice = parts.choice;
    let pipelines: HashMap<Uuid, PipelineRow> = parts
        .pipelines
        .into_iter()
        .map(|pipeline| (pipeline.data_pipeline_id, pipeline))
        .collect();
    let mut map = Assembly {
        tables: parts
            .tables
            .into_iter()
            .map(|table| (table.data_asset_id, table))
            .collect(),
        nodes: HashMap::new(),
        edges: HashMap::new(),
        open_alert_counts: &parts.open_alert_counts,
        now: parts.now,
    };
    for row in &choice.lineage {
        let Some(downstream) = map.add_table(row.downstream_data_asset_id) else {
            continue;
        };
        let pipeline = row.data_pipeline_id.and_then(|id| pipelines.get(&id));
        if let Some(upstream) = row.upstream_data_asset_id {
            let Some(upstream) = map.add_table(upstream).filter(|up| *up != downstream) else {
                continue;
            };
            map.add_edge(MapEdgeInput {
                kind: "Feeds",
                source: &upstream,
                target: &downstream,
                evidence: Evidence::of_lineage(row.source),
                last_seen_at: row.last_seen_at,
                pipeline,
                operations: &[],
            });
            continue;
        }
        let Some(pipeline) = pipeline else {
            continue;
        };
        let node_id = map_pipeline_node_id(pipeline.data_pipeline_id);
        if !map.nodes.contains_key(&node_id) {
            let name = if pipeline.job_name.is_empty() {
                pipeline.data_pipeline_id.to_string()
            } else {
                pipeline.job_name.clone()
            };
            map.nodes.insert(
                node_id.clone(),
                json!({
                    "id": node_id,
                    "kind": "Pipeline",
                    "name": name,
                    "dataPipelineId": pipeline.data_pipeline_id.to_string(),
                    "jobNamespace": pipeline.job_namespace,
                    "lastRunState": pipeline.last_run_state,
                }),
            );
        }
        map.add_edge(MapEdgeInput {
            kind: "Writes",
            source: &node_id,
            target: &downstream,
            evidence: Evidence::Pipeline,
            last_seen_at: row.last_seen_at,
            pipeline: None,
            operations: &[],
        });
    }
    for row in &choice.usages {
        let Some(table) = map.add_table(row.data_asset_id) else {
            continue;
        };
        let service = map_service_node_id(row.service_id, &row.service_name);
        if !map.nodes.contains_key(&service) {
            let name = js_trim(&row.service_name).to_string();
            let name = if name.is_empty() {
                row.service_id.map(|id| id.to_string()).unwrap_or_default()
            } else {
                name
            };
            map.nodes.insert(
                service.clone(),
                json!({
                    "id": service,
                    "kind": "Service",
                    "name": name,
                    "serviceId": row.service_id.map(|id| id.to_string()),
                }),
            );
        }
        let (kind, source, target) = if row.is_write {
            ("Writes", &service, &table)
        } else {
            ("Reads", &table, &service)
        };
        map.add_edge(MapEdgeInput {
            kind,
            source,
            target,
            evidence: Evidence::Traces,
            last_seen_at: row.last_seen_at,
            pipeline: None,
            operations: &row.operations,
        });
    }

    let mut is_truncated = choice.is_truncated;
    let mut dashboards = parts.dashboards;
    dashboards.sort_by(|a, b| compare_js(&a.name, &b.name));
    let mut drawn_dashboards = 0;
    for dashboard in &dashboards {
        let mut seen = HashSet::new();
        let mut table_ids: Vec<Uuid> = dashboard
            .data_asset_ids
            .iter()
            .copied()
            .filter(|id| seen.insert(*id) && map.nodes.contains_key(&map_table_node_id(*id)))
            .collect();
        table_ids.sort();
        if table_ids.is_empty() {
            continue;
        }
        if drawn_dashboards >= choice.dashboard_room {
            is_truncated = true;
            break;
        }
        let node_id = map.add_dashboard(dashboard);
        drawn_dashboards += 1;
        for table in table_ids {
            map.add_edge(MapEdgeInput {
                kind: "Reads",
                source: &map_table_node_id(table),
                target: &node_id,
                evidence: Evidence::BiTool,
                last_seen_at: None,
                pipeline: None,
                operations: &[],
            });
        }
    }
    if let Some(bi) = &parts.bi {
        // On watched tables no flow draws: drawn with them.
        for dashboard in &bi.table_dashboards {
            let table_ids: Vec<Uuid> = dashboard
                .data_asset_ids
                .iter()
                .copied()
                .filter(|id| map.add_table(*id).is_some())
                .collect();
            if table_ids.is_empty() {
                continue;
            }
            let node_id = map.add_dashboard(dashboard);
            for table in table_ids {
                map.add_edge(MapEdgeInput {
                    kind: "Reads",
                    source: &map_table_node_id(table),
                    target: &node_id,
                    evidence: Evidence::BiTool,
                    last_seen_at: None,
                    pipeline: None,
                    operations: &[],
                });
            }
        }
        // On no watched table: drawn with what its tool says it is built on.
        for dashboard in &bi.upstream_dashboards {
            let cards = upstream_cards(dashboard.upstream.as_ref());
            if cards.datasets.is_empty() && cards.sources.is_empty() {
                continue;
            }
            let node_id = map.add_dashboard(dashboard);
            for (dataset_id, dataset, sources) in &cards.datasets {
                if !map.nodes.contains_key(dataset_id) {
                    map.nodes.insert(
                        dataset_id.clone(),
                        json!({
                            "id": dataset_id,
                            "kind": "Dataset",
                            "name": dataset.name,
                            "tool": dashboard.tool,
                            "workspace": dataset.workspace,
                        }),
                    );
                }
                map.add_edge(MapEdgeInput {
                    kind: "Reads",
                    source: dataset_id,
                    target: &node_id,
                    evidence: Evidence::BiTool,
                    last_seen_at: None,
                    pipeline: None,
                    operations: &[],
                });
                for (source_id, source) in sources {
                    map.add_source(source_id, source);
                    map.add_edge(MapEdgeInput {
                        kind: "Feeds",
                        source: source_id,
                        target: dataset_id,
                        evidence: Evidence::BiTool,
                        last_seen_at: None,
                        pipeline: None,
                        operations: &[],
                    });
                }
            }
            for (source_id, source) in &cards.sources {
                map.add_source(source_id, source);
                map.add_edge(MapEdgeInput {
                    kind: "Reads",
                    source: source_id,
                    target: &node_id,
                    evidence: Evidence::BiTool,
                    last_seen_at: None,
                    pipeline: None,
                    operations: &[],
                });
            }
        }
        if bi.is_truncated {
            is_truncated = true;
        }
    }

    let mut nodes: Vec<(String, Value)> = map.nodes.into_iter().collect();
    nodes.sort_by(|a, b| compare_js(&a.0, &b.0));
    let mut edges: Vec<(String, MapEdge)> = map.edges.into_iter().collect();
    edges.sort_by(|a, b| compare_js(&a.0, &b.0));
    let edges: Vec<Value> = edges
        .into_iter()
        .map(|(id, mut edge)| {
            edge.seen_in.sort();
            // A failed run first on each arrow, as a table's diagram orders them.
            edge.pipelines.sort_by(|a, b| {
                is_failed_run_state(b.2.as_deref())
                    .cmp(&is_failed_run_state(a.2.as_deref()))
                    .then_with(|| compare_js(&a.1, &b.1))
            });
            json!({
                "id": id,
                "source": edge.source,
                "target": edge.target,
                "kind": edge.kind,
                "seenIn": edge.seen_in.iter().map(|evidence| evidence.as_str()).collect::<Vec<_>>(),
                "pipelines": edge.pipelines.iter().map(|(id, name, state)| json!({
                    "dataPipelineId": id.to_string(),
                    "name": name,
                    "lastRunState": state,
                })).collect::<Vec<_>>(),
                "operations": edge.operations,
                "lastSeenAt": edge.last_seen_at.map(iso),
            })
        })
        .collect();
    let mut answer = Map::new();
    answer.insert(
        "nodes".to_string(),
        Value::Array(nodes.into_iter().map(|(_, node)| node).collect()),
    );
    answer.insert("edges".to_string(), Value::Array(edges));
    answer.insert("isTruncated".to_string(), json!(is_truncated));
    answer.insert(
        "hiddenTableCount".to_string(),
        json!(choice.hidden_table_count),
    );
    answer.insert(
        "isHiddenTableCountAtLeast".to_string(),
        json!(choice.is_hidden_table_count_at_least),
    );
    Value::Object(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::lineage::memory::{hours_ago, now, p, t};

    fn row(
        upstream: Option<Uuid>,
        downstream: Uuid,
        pipeline: Option<Uuid>,
        hours: i64,
    ) -> EdgeRow {
        EdgeRow {
            upstream_data_asset_id: upstream,
            downstream_data_asset_id: downstream,
            data_pipeline_id: pipeline,
            source: None,
            last_seen_at: Some(hours_ago(hours)),
        }
    }

    fn usage(table: Uuid, service: &str, is_write: bool, hours: i64) -> UsageRow {
        UsageRow {
            data_asset_id: table,
            service_id: None,
            service_name: service.to_string(),
            is_write,
            operations: vec!["SELECT".to_string()],
            last_seen_at: Some(hours_ago(hours)),
        }
    }

    #[test]
    fn a_request_is_read_strictly() {
        let id = "0A0B0C0D-0000-4000-8000-000000000001";
        assert_eq!(
            read_map_request(&json!({ "dataStoreId": id, "search": "  orders " })),
            Ok(MapRequest {
                data_store_id: Uuid::parse_str(id).ok(),
                data_bi_connection_id: None,
                search: Some("orders".to_string()),
            })
        );
        assert_eq!(read_map_request(&Value::Null), Ok(MapRequest::default()));
        assert_eq!(
            read_map_request(&json!({ "dataStoreId": "", "search": "   " })),
            Ok(MapRequest::default())
        );
        for (body, why) in [
            (json!([]), "Send the map's request as an object."),
            (
                json!({ "dataStoreId": "x" }),
                "Name the database by its ID.",
            ),
            (
                json!({ "dataBiConnectionId": 7 }),
                "Name the BI tool by its ID.",
            ),
            (
                json!({ "search": 3 }),
                "Search for words: a table's name, or a pipeline's, a service's or a dashboard's.",
            ),
            (
                json!({ "search": "x".repeat(101) }),
                "Search for at most 100 characters.",
            ),
        ] {
            assert_eq!(read_map_request(&body), Err(why.to_string()));
        }
    }

    #[test]
    fn the_newest_flows_are_drawn_as_long_as_their_cards_fit() {
        // Four flows, newest first: 1->2, a service writing 3, the pipeline loading 4, 5->6.
        let choice = choose_flows(
            vec![
                row(Some(t(1)), t(2), None, 1),
                row(None, t(4), Some(p(1)), 3),
                row(Some(t(5)), t(6), None, 4),
                row(Some(t(7)), t(7), None, 0),
            ],
            vec![usage(t(3), "checkout", true, 2)],
            6,
            false,
        );
        assert_eq!(choice.lineage.len(), 2);
        assert_eq!(choice.usages.len(), 1);
        assert_eq!(choice.data_asset_ids, {
            let mut ids = vec![t(1), t(2), t(3), t(4)];
            ids.sort();
            ids
        });
        assert_eq!(choice.data_pipeline_ids, vec![p(1)]);
        assert_eq!(choice.node_count, 6);
        assert!(choice.is_truncated);
        // 5 and 6 are left out, each counted once.
        assert_eq!(choice.hidden_table_count, 2);
        assert_eq!(choice.dashboard_room, 0);
    }

    #[test]
    fn bi_dashboards_take_turns_by_tool_and_pass_over_one_too_big_for_the_room() {
        let dashboard = |index: u32, tool: &str, tables: Vec<Uuid>| MapDashboardRow {
            data_dashboard_id: crate::data_observability::lineage::memory::d(index),
            name: format!("D{index}"),
            tool: Some(tool.to_string()),
            url: None,
            data_asset_ids: tables,
            upstream: None,
        };
        let rows = vec![
            dashboard(1, "Looker", vec![t(1)]),
            dashboard(2, "Looker", vec![t(2)]),
            dashboard(3, "Tableau", vec![t(3), t(4), t(5)]),
        ];
        let interleaved: Vec<String> = interleave_by_tool(rows.clone())
            .into_iter()
            .map(|row| row.name)
            .collect();
        assert_eq!(interleaved, vec!["D1", "D3", "D2"]);
        let choice = choose_bi_dashboards(
            rows,
            &BiDashboardBudget {
                drawn_data_asset_ids: &HashSet::from([t(1)]),
                drawn_dashboard_ids: &HashSet::new(),
                node_room: 4,
                dashboard_room: 10,
                had_more_rows: false,
                balance_by_tool: true,
            },
        );
        // D1 costs its card alone, D3 its card and three tables: too many after D1; D2 fits.
        let names: Vec<&str> = choice
            .table_dashboards
            .iter()
            .map(|row| row.name.as_str())
            .collect();
        assert_eq!(names, vec!["D1", "D2"]);
        assert_eq!(choice.data_asset_ids, vec![t(2)]);
        assert!(choice.is_truncated);
        assert_eq!(choice.node_count, 3);
    }

    #[test]
    fn the_map_is_one_card_per_thing_and_one_arrow_per_pair_and_kind() {
        let choice = choose_flows(
            vec![row(Some(t(1)), t(2), Some(p(1)), 1), {
                let mut again = row(Some(t(1)), t(2), None, 2);
                again.source = Some(LineageSource::QueryHistory);
                again
            }],
            vec![
                usage(t(2), " Checkout ", false, 3),
                usage(t(9), "gone", false, 3),
            ],
            400,
            false,
        );
        let table = |id: Uuid, key: &str| TableRow {
            data_asset_id: id,
            asset_key: key.to_string(),
            name: None,
            database: Some("Shop".to_string()),
            asset_kind: Some("Table".to_string()),
            last_collected_at: Some(now()),
            last_changed_at: Some(now()),
            update_interval_in_seconds: Some(3600),
            is_dropped: false,
        };
        let map = assemble_map(MapParts {
            choice: &choice,
            tables: vec![table(t(1), "raw.orders"), table(t(2), "public.orders")],
            pipelines: vec![PipelineRow {
                data_pipeline_id: p(1),
                job_name: "load".to_string(),
                job_namespace: None,
                last_run_state: Some("FAIL".to_string()),
                last_run_started_at: None,
                last_error_message: None,
            }],
            dashboards: Vec::new(),
            bi: None,
            open_alert_counts: HashMap::from([(t(2), 3)]),
            now: now(),
        });
        let ids: Vec<&str> = map["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|node| node["id"].as_str())
            .collect();
        let mut expected = vec![
            map_table_node_id(t(1)),
            map_table_node_id(t(2)),
            "service-name:checkout".to_string(),
        ];
        expected.sort();
        assert_eq!(ids, expected);
        let feeds = &map["edges"][0];
        assert_eq!(feeds["kind"], "Feeds");
        assert_eq!(feeds["seenIn"], json!(["Pipeline", "Query History"]));
        assert_eq!(feeds["pipelines"][0]["name"], "load");
        let reads = &map["edges"][1];
        assert_eq!(reads["kind"], "Reads");
        assert_eq!(reads["target"], "service-name:checkout");
        assert_eq!(reads["operations"], json!(["SELECT"]));
        assert_eq!(map["isTruncated"], false);
    }

    #[test]
    fn covers_bi_table_dashboards_upstream_cards_truncation_and_pipeline_sorting() {
        let dash = |n: u32| crate::data_observability::lineage::memory::d(n);
        let choice = FlowChoice {
            data_asset_ids: vec![t(1), t(2)],
            data_pipeline_ids: vec![p(1), p(2)],
            lineage: vec![
                EdgeRow {
                    upstream_data_asset_id: Some(t(1)),
                    downstream_data_asset_id: t(2),
                    data_pipeline_id: Some(p(1)),
                    source: Some(LineageSource::Pipeline),
                    last_seen_at: Some(now()),
                },
                EdgeRow {
                    upstream_data_asset_id: Some(t(1)),
                    downstream_data_asset_id: t(2),
                    data_pipeline_id: Some(p(2)),
                    source: Some(LineageSource::Pipeline),
                    last_seen_at: Some(now()),
                },
            ],
            usages: Vec::new(),
            node_count: 2,
            dashboard_room: 1,
            is_truncated: false,
            hidden_table_count: 0,
            is_hidden_table_count_at_least: false,
        };
        let table = |id: Uuid, key: &str| TableRow {
            data_asset_id: id,
            asset_key: key.to_string(),
            name: None,
            database: Some("Shop".to_string()),
            asset_kind: Some("Table".to_string()),
            last_collected_at: Some(now()),
            last_changed_at: Some(now()),
            update_interval_in_seconds: Some(3600),
            is_dropped: false,
        };
        let src_db = crate::data_observability::bi_lineage::BiSource {
            kind: "Snowflake".into(),
            engine: Some("snowflake".into()),
            server: Some("acme.snowflakecomputing.com".into()),
            database: Some("DW".into()),
            location: None,
        };
        let src_web = crate::data_observability::bi_lineage::BiSource {
            kind: "Web".into(),
            engine: None,
            server: None,
            database: None,
            location: Some("https://api.example.com".into()),
        };
        let bi = BiChoice {
            data_asset_ids: vec![t(3)],
            table_dashboards: vec![
                MapDashboardRow {
                    data_dashboard_id: dash(10),
                    name: "Table BI".into(),
                    tool: Some("Power BI".into()),
                    url: Some("https://app.powerbi.com/1".into()),
                    data_asset_ids: vec![t(3)],
                    upstream: None,
                },
                MapDashboardRow {
                    data_dashboard_id: dash(11),
                    name: "Missing Table BI".into(),
                    tool: Some("Power BI".into()),
                    url: None,
                    data_asset_ids: vec![t(99)],
                    upstream: None,
                },
            ],
            upstream_dashboards: vec![
                MapDashboardRow {
                    data_dashboard_id: dash(12),
                    name: "Upstream Cards BI".into(),
                    tool: Some("Power BI".into()),
                    url: None,
                    data_asset_ids: Vec::new(),
                    upstream: Some(crate::data_observability::bi_lineage::DashboardUpstream {
                        datasets: vec![crate::data_observability::bi_lineage::DashboardDataset {
                            id: Some("ds-1".into()),
                            name: "Finance Model".into(),
                            workspace: Some("Finance".into()),
                            sources: vec![src_db],
                        }],
                        sources: vec![src_web],
                    }),
                },
                MapDashboardRow {
                    data_dashboard_id: dash(13),
                    name: "Empty Upstream BI".into(),
                    tool: Some("Power BI".into()),
                    url: None,
                    data_asset_ids: Vec::new(),
                    upstream: None,
                },
            ],
            node_count: 5,
            is_truncated: true,
        };
        let map = assemble_map(MapParts {
            choice: &choice,
            tables: vec![
                table(t(1), "raw.a"),
                table(t(2), "pub.b"),
                table(t(3), "pub.c"),
            ],
            pipelines: vec![
                PipelineRow {
                    data_pipeline_id: p(1),
                    job_name: "a_ok".into(),
                    job_namespace: None,
                    last_run_state: Some("COMPLETE".into()),
                    last_run_started_at: None,
                    last_error_message: None,
                },
                PipelineRow {
                    data_pipeline_id: p(2),
                    job_name: "z_fail".into(),
                    job_namespace: None,
                    last_run_state: Some("FAIL".into()),
                    last_run_started_at: None,
                    last_error_message: None,
                },
            ],
            dashboards: vec![
                MapDashboardRow {
                    data_dashboard_id: dash(1),
                    name: "Flow Dash 1".into(),
                    tool: Some("Metabase".into()),
                    url: None,
                    data_asset_ids: vec![t(2)],
                    upstream: None,
                },
                MapDashboardRow {
                    data_dashboard_id: dash(2),
                    name: "Flow Dash 2 Truncated".into(),
                    tool: Some("Metabase".into()),
                    url: None,
                    data_asset_ids: vec![t(2)],
                    upstream: None,
                },
                MapDashboardRow {
                    data_dashboard_id: dash(3),
                    name: "Unattached Flow Dash".into(),
                    tool: Some("Metabase".into()),
                    url: None,
                    data_asset_ids: vec![t(88)],
                    upstream: None,
                },
            ],
            bi: Some(bi),
            open_alert_counts: HashMap::new(),
            now: now(),
        });
        assert_eq!(map["isTruncated"], json!(true));
        // Failed pipeline sorts ahead of COMPLETE pipeline on the Feeds edge.
        let feeds = map["edges"].as_array().and_then(|arr| {
            arr.iter().find(|e| {
                e["kind"] == "Feeds" && e["pipelines"].as_array().is_some_and(|p| !p.is_empty())
            })
        });
        assert_eq!(
            feeds.and_then(|e| e["pipelines"][0]["name"].as_str()),
            Some("z_fail")
        );
    }
}
