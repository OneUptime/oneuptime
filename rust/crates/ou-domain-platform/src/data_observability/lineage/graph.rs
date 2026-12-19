//! A table's lineage graph, several steps each way (Node's `DataTableLineageReader`, at
//! `9d77202ce4e`: `build`, `buildForPipeline`, `buildExpansion` and the walk they share).
//!
//! The walk goes one step at a time from the table, upstream first and then downstream, reading
//! the lineage edges of every table one step out in one read. At each step each table keeps its
//! nearest neighbours that way, at most [`MAX_DATA_LINEAGE_NEIGHBORS`], problems first: a table
//! that is late, or an edge whose pipeline's latest run failed. The rest are counted on the table,
//! not drawn. One step past the steps asked for is read too, only to count what lies beyond each
//! table at the edge of the drawing. A table reached on both sides - a cycle through the table -
//! keeps the side it was reached on first (upstream), and the edges both ways are drawn.
//!
//! A pipeline's drawing has the pipeline in the middle: the tables it reads on the left, the
//! tables it writes on the right, and from each of them the same walk, a step further out. A
//! card's count of tables not drawn can be pressed: the walk then takes one more step from that
//! card alone, with every table already drawn placed before it starts.

use crate::data_observability::asset_facts::{data_asset_freshness, Freshness};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::lineage::columns::{
    compare_js, mappings_json, merge_column_mappings, ColumnMapping,
};
use crate::data_observability::lineage::expand::{read_card_id, CardKind, ExpandRequest};
use crate::data_observability::lineage::reader::{
    Direction, LineageReader, PipelineRow, TablePair, TableRow, MAX_DATA_LINEAGE_EDGE_ROWS,
};
use crate::data_observability::lineage::types::{
    clamp_depth, dashboard_node_id, edge_id, is_failed_run_state, pipeline_node_id, table_node_id,
    EdgeKind, EdgePipeline, LineageEdge, LineageExpansion, LineageNode, LineageSource, NodeDetail,
    NodeKind, Side, TableLineage, MAX_DATA_LINEAGE_COLUMN_MAPPINGS, MAX_DATA_LINEAGE_DASHBOARDS,
    MAX_DATA_LINEAGE_ERROR_LENGTH, MAX_DATA_LINEAGE_NEIGHBORS,
    MAX_DATA_LINEAGE_PIPELINES_PER_TABLE, MAX_DATA_LINEAGE_TABLES_PER_SIDE,
};
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::Hash;
use uuid::Uuid;

/// The most arrows whose columns one read asks for.
const COLUMN_READ_CHUNK: usize = 100;

/// How a table's card id starts.
const TABLE_NODE_PREFIX: &str = "table:";

/// A map that keeps the order its keys were first put in, as JavaScript's `Map` does.
#[derive(Debug, Clone)]
pub struct Ordered<K, V> {
    keys: Vec<K>,
    values: HashMap<K, V>,
}

impl<K: Copy + Eq + Hash, V> Default for Ordered<K, V> {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            values: HashMap::new(),
        }
    }
}

impl<K: Copy + Eq + Hash, V> Ordered<K, V> {
    /// The value of `key`.
    pub fn get(&self, key: &K) -> Option<&V> {
        self.values.get(key)
    }

    /// Whether `key` is set.
    pub fn contains(&self, key: &K) -> bool {
        self.values.contains_key(key)
    }

    /// Sets `key`, which keeps its place when it was set before.
    pub fn insert(&mut self, key: K, value: V) {
        if self.values.insert(key, value).is_none() {
            self.keys.push(key);
        }
    }

    /// The value of `key`, made first when it is not set.
    pub fn get_or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> &mut V {
        if !self.values.contains_key(&key) {
            self.keys.push(key);
        }
        self.values.entry(key).or_insert_with(make)
    }

    /// How many keys are set.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Takes `key` out, the rest keeping their order.
    pub fn remove(&mut self, key: &K) {
        if self.values.remove(key).is_some() {
            self.keys.retain(|kept| kept != key);
        }
    }

    /// The keys, in order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.keys.iter()
    }

    /// The keys and their values, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.keys
            .iter()
            .filter_map(|key| self.values.get(key).map(|value| (key, value)))
    }
}

/// What a drawing draws whatever else it does: the ways to a data alert's cause and to the alerts
/// it caused. A pinned table is chosen first at its step, past the most per table; a pinned
/// pipeline is drawn writing its table from outside, first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pins {
    /// Tables.
    pub data_asset_ids: HashSet<Uuid>,
    /// Pipelines.
    pub data_pipeline_ids: HashSet<Uuid>,
}

/// The tables a pipeline reads and writes, with when each was last seen, in the order its rows
/// name them.
#[derive(Debug, Clone, Default)]
pub struct PipelineTables {
    /// What it reads and does not write: a table it reads and writes is drawn where it writes.
    pub read: Ordered<Uuid, Option<DateTime<Utc>>>,
    /// What it writes.
    pub written: Ordered<Uuid, Option<DateTime<Utc>>>,
    /// It had more rows than were read.
    pub is_truncated: bool,
}

/// An edge between two tables, every row of it together.
#[derive(Debug, Clone)]
struct FeedsEdge {
    upstream: Uuid,
    downstream: Uuid,
    seen_in: BTreeSet<LineageSource>,
    pipeline_ids: BTreeSet<Uuid>,
    last_seen_at: Option<DateTime<Utc>>,
}

/// Where a drawn table sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placed {
    pub(crate) side: Side,
    /// Steps from the table the drawing is about: negative upstream.
    pub(crate) depth: i64,
}

/// A pipeline that writes a table, from the table's writes rows.
#[derive(Debug, Clone, Copy)]
struct Writer {
    data_pipeline_id: Uuid,
    last_seen_at: Option<DateTime<Utc>>,
}

/// What the walks build together.
#[derive(Debug, Default)]
struct WalkState {
    tables: HashMap<Uuid, TableRow>,
    pipelines: HashMap<Uuid, PipelineRow>,
    /// Every drawn table, in the order it was placed: the table, upstream, downstream.
    placed: Ordered<Uuid, Placed>,
    edges: HashMap<(Uuid, Uuid), FeedsEdge>,
    /// By drawn table, its neighbours that way that are not drawn, with the edge to each.
    hidden_upstream: HashMap<Uuid, HashMap<Uuid, FeedsEdge>>,
    hidden_downstream: HashMap<Uuid, HashMap<Uuid, FeedsEdge>>,
    /// By table: the pipelines whose writes rows name it.
    writers: HashMap<Uuid, HashMap<Uuid, Writer>>,
    /// By table: the pipelines on an edge into it from a watched table.
    feeding_pipelines: HashMap<Uuid, HashSet<Uuid>>,
    is_truncated: bool,
}

/// The later of two times, either missing.
fn later_of(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => Some(if a >= b { a } else { b }),
    }
}

fn to_time(at: Option<DateTime<Utc>>) -> i64 {
    at.map_or(0, |at| at.timestamp_millis())
}

fn unique(ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

/// A text cut to `length` UTF-16 units, an ellipsis standing for the rest (`clip`).
fn clip(value: Option<&str>, length: usize) -> Option<String> {
    let value = value.filter(|value| !value.is_empty())?;
    if value.encode_utf16().count() > length {
        Some(format!(
            "{}\u{2026}",
            clamp_utf16(value, length.saturating_sub(1))
        ))
    } else {
        Some(value.to_string())
    }
}

/// The table's id a table's card stands for.
fn table_of_node(node_id: &str) -> Option<Uuid> {
    node_id
        .strip_prefix(TABLE_NODE_PREFIX)
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// How fresh a table is, as a card says it.
pub(crate) fn freshness_text(freshness: Freshness) -> &'static str {
    match freshness {
        Freshness::Fresh => "Fresh",
        Freshness::Late => "Late",
        Freshness::Unknown => "Unknown",
        Freshness::NotApplicable => "Not Applicable",
    }
}

fn freshness_of(table: &TableRow, now: DateTime<Utc>) -> (Freshness, i64) {
    data_asset_freshness(
        table.asset_kind.as_deref().unwrap_or_default(),
        table.last_changed_at,
        table.update_interval_in_seconds,
        now,
    )
}

fn keep_edge(edges: &mut HashMap<(Uuid, Uuid), FeedsEdge>, edge: FeedsEdge) {
    match edges.get_mut(&(edge.upstream, edge.downstream)) {
        None => {
            edges.insert((edge.upstream, edge.downstream), edge);
        }
        Some(kept) => {
            kept.seen_in.extend(edge.seen_in);
            kept.pipeline_ids.extend(edge.pipeline_ids);
            kept.last_seen_at = later_of(kept.last_seen_at, edge.last_seen_at);
        }
    }
}

/// A pipeline's own arrow: from a table it reads, or to a table it writes.
fn pipeline_table_edge(
    pipeline: &PipelineRow,
    data_asset_id: Uuid,
    is_read: bool,
    last_seen_at: Option<DateTime<Utc>>,
) -> LineageEdge {
    let pipeline_node = pipeline_node_id(&pipeline.data_pipeline_id.to_string());
    let table_node = table_node_id(&data_asset_id.to_string());
    if is_read {
        // What it reads, into it: a read is no run of its own, so it carries no pipeline.
        return LineageEdge {
            id: edge_id(EdgeKind::Reads, &table_node, &pipeline_node),
            source: table_node,
            target: pipeline_node,
            kind: EdgeKind::Reads,
            seen_in: vec![LineageSource::Pipeline],
            pipelines: Vec::new(),
            last_seen_at,
            column_mappings: None,
        };
    }
    // What it writes, out of it: its run moves the data, so a failed run is told on the arrow.
    LineageEdge {
        id: edge_id(EdgeKind::Writes, &pipeline_node, &table_node),
        source: pipeline_node,
        target: table_node,
        kind: EdgeKind::Writes,
        seen_in: vec![LineageSource::Pipeline],
        pipelines: vec![edge_pipeline(pipeline)],
        last_seen_at,
        column_mappings: None,
    }
}

fn edge_pipeline(pipeline: &PipelineRow) -> EdgePipeline {
    EdgePipeline {
        data_pipeline_id: pipeline.data_pipeline_id.to_string(),
        name: pipeline.job_name.clone(),
        last_run_state: pipeline.last_run_state.clone(),
    }
}

fn pipeline_node(pipeline: &PipelineRow, side: Side, depth: i64) -> LineageNode {
    let id = pipeline.data_pipeline_id.to_string();
    LineageNode {
        id: pipeline_node_id(&id),
        kind: NodeKind::Pipeline,
        side,
        depth,
        name: pipeline.job_name.clone(),
        detail: NodeDetail::Pipeline {
            data_pipeline_id: id,
            job_namespace: pipeline.job_namespace.clone(),
            last_run_state: pipeline.last_run_state.clone(),
            last_run_started_at: pipeline.last_run_started_at,
            last_error_message: clip(
                pipeline.last_error_message.as_deref(),
                MAX_DATA_LINEAGE_ERROR_LENGTH,
            ),
            hidden: None,
        },
    }
}

fn table_node(
    table: &TableRow,
    placed: Placed,
    now: DateTime<Utc>,
    open_alert_count: i64,
    hidden: (usize, usize),
) -> LineageNode {
    let (freshness, late_by_seconds) = freshness_of(table, now);
    let id = table.data_asset_id.to_string();
    let name = if !table.asset_key.is_empty() {
        table.asset_key.clone()
    } else {
        table
            .name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| id.clone())
    };
    LineageNode {
        id: table_node_id(&id),
        kind: NodeKind::Table,
        side: placed.side,
        depth: placed.depth,
        name,
        detail: NodeDetail::Table {
            data_asset_id: id,
            database: table.database.clone(),
            asset_kind: table.asset_kind.clone(),
            freshness: freshness_text(freshness),
            late_by_seconds,
            is_dropped: table.is_dropped,
            open_alert_count,
            // Counted on the side it is drawn on, and both ways on the table itself.
            hidden_upstream_count: if placed.side == Side::Downstream {
                0
            } else {
                hidden.0
            },
            hidden_downstream_count: if placed.side == Side::Upstream {
                0
            } else {
                hidden.1
            },
        },
    }
}

fn sort_edges(edges: &mut [LineageEdge]) {
    edges.sort_by(|a, b| compare_js(&a.id, &b.id));
}

/// A table's neighbour one way, with what decides whether it is drawn first.
struct Ranked {
    id: Uuid,
    has_problem: bool,
    is_dropped: bool,
    seen: i64,
    key: String,
}

/// The walk, and what it builds.
struct Walk<'r> {
    reader: &'r dyn LineageReader,
    now: DateTime<Utc>,
    state: WalkState,
}

impl<'r> Walk<'r> {
    fn new(reader: &'r dyn LineageReader, now: DateTime<Utc>) -> Self {
        Self {
            reader,
            now,
            state: WalkState::default(),
        }
    }

    fn hidden_of(&self, id: &Uuid) -> (usize, usize) {
        (
            self.state.hidden_upstream.get(id).map_or(0, HashMap::len),
            self.state.hidden_downstream.get(id).map_or(0, HashMap::len),
        )
    }

    async fn read_missing_tables(&mut self, ids: &[Uuid]) -> Result<(), DbError> {
        let missing: Vec<Uuid> = unique(ids.iter().copied())
            .into_iter()
            .filter(|id| !self.state.tables.contains_key(id))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        for table in self.reader.read_tables(&missing).await? {
            self.state.tables.insert(table.data_asset_id, table);
        }
        Ok(())
    }

    /// The pipelines of these ids, with the writers of the tables a step in.
    async fn read_missing_pipelines(&mut self, ids: &[Uuid]) -> Result<(), DbError> {
        let writers = self
            .state
            .writers
            .values()
            .flat_map(|writers| writers.keys().copied());
        let missing: Vec<Uuid> = unique(ids.iter().copied().chain(writers))
            .into_iter()
            .filter(|id| !self.state.pipelines.contains_key(id))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        for pipeline in self.reader.read_pipelines(&missing).await? {
            self.state
                .pipelines
                .insert(pipeline.data_pipeline_id, pipeline);
        }
        Ok(())
    }

    /// A table's neighbours one way, the ones to draw first (`rankNeighbours`): a problem first -
    /// a late table, or an edge whose pipeline's latest run failed - then one still in its
    /// database, then the edge seen last, then by name. Only the tables the project still has.
    fn rank<'e>(
        &self,
        edges: impl IntoIterator<Item = (Uuid, &'e BTreeSet<Uuid>, Option<DateTime<Utc>>)>,
    ) -> Vec<Uuid> {
        let mut ranked: Vec<Ranked> = Vec::new();
        for (id, pipeline_ids, last_seen_at) in edges {
            let Some(table) = self.state.tables.get(&id) else {
                continue;
            };
            let is_late = freshness_of(table, self.now).0 == Freshness::Late;
            let has_failed_pipeline = pipeline_ids.iter().any(|pipeline| {
                is_failed_run_state(
                    self.state
                        .pipelines
                        .get(pipeline)
                        .and_then(|pipeline| pipeline.last_run_state.as_deref()),
                )
            });
            ranked.push(Ranked {
                id,
                has_problem: (is_late && !table.is_dropped) || has_failed_pipeline,
                is_dropped: table.is_dropped,
                seen: to_time(last_seen_at),
                key: if table.asset_key.is_empty() {
                    id.to_string()
                } else {
                    table.asset_key.clone()
                },
            });
        }
        ranked.sort_by(|a, b| {
            b.has_problem
                .cmp(&a.has_problem)
                .then(a.is_dropped.cmp(&b.is_dropped))
                .then(b.seen.cmp(&a.seen))
                .then_with(|| compare_js(&a.key, &b.key))
                .then(a.id.cmp(&b.id))
        });
        ranked.into_iter().map(|entry| entry.id).collect()
    }

    /// One side of the drawing, a step at a time, from the tables a step in.
    #[allow(clippy::too_many_arguments)]
    async fn walk(
        &mut self,
        direction: Direction,
        frontier: Vec<Uuid>,
        first_step: i64,
        depth: i64,
        placed_on_side: usize,
        pins: &HashSet<Uuid>,
    ) -> Result<(), DbError> {
        let is_upstream = direction == Direction::Upstream;
        let side = if is_upstream {
            Side::Upstream
        } else {
            Side::Downstream
        };
        let mut placed_on_side = placed_on_side;
        let mut frontier = frontier;
        let mut step = first_step;
        while !frontier.is_empty() {
            let is_beyond = step > depth;
            let in_frontier: HashSet<Uuid> = frontier.iter().copied().collect();
            let rows = self
                .reader
                .read_edges(direction, &frontier, MAX_DATA_LINEAGE_EDGE_ROWS)
                .await?;
            if rows.len() >= MAX_DATA_LINEAGE_EDGE_ROWS {
                self.state.is_truncated = true;
            }
            // By table one step in, its neighbours one step out, every row of each edge together.
            let mut neighbours: Ordered<Uuid, Ordered<Uuid, FeedsEdge>> = Ordered::default();
            for row in rows {
                let parent = if is_upstream {
                    Some(row.downstream_data_asset_id)
                } else {
                    row.upstream_data_asset_id
                };
                let Some(parent) = parent.filter(|parent| in_frontier.contains(parent)) else {
                    continue;
                };
                if is_upstream && row.upstream_data_asset_id.is_none() {
                    // A writes row: the pipeline writes this table, whatever it reads.
                    if let Some(pipeline) = row.data_pipeline_id {
                        let writers = self.state.writers.entry(parent).or_default();
                        let known = writers
                            .get(&pipeline)
                            .and_then(|writer| writer.last_seen_at);
                        writers.insert(
                            pipeline,
                            Writer {
                                data_pipeline_id: pipeline,
                                last_seen_at: later_of(known, row.last_seen_at),
                            },
                        );
                    }
                    continue;
                }
                let neighbour = if is_upstream {
                    row.upstream_data_asset_id
                } else {
                    Some(row.downstream_data_asset_id)
                };
                let Some(neighbour) = neighbour.filter(|neighbour| *neighbour != parent) else {
                    continue;
                };
                if let Some(pipeline) = row.data_pipeline_id {
                    self.state
                        .feeding_pipelines
                        .entry(row.downstream_data_asset_id)
                        .or_default()
                        .insert(pipeline);
                }
                let edge = neighbours
                    .get_or_insert_with(parent, Ordered::default)
                    .get_or_insert_with(neighbour, || FeedsEdge {
                        upstream: if is_upstream { neighbour } else { parent },
                        downstream: if is_upstream { parent } else { neighbour },
                        seen_in: BTreeSet::new(),
                        pipeline_ids: BTreeSet::new(),
                        last_seen_at: None,
                    });
                edge.seen_in
                    .insert(row.source.unwrap_or(LineageSource::Pipeline));
                if let Some(pipeline) = row.data_pipeline_id {
                    edge.pipeline_ids.insert(pipeline);
                }
                edge.last_seen_at = later_of(edge.last_seen_at, row.last_seen_at);
            }

            // The tables a step out that are not drawn yet, and the pipelines on their edges.
            let mut unplaced = Vec::new();
            let mut pipeline_ids = Vec::new();
            for (_, of_parent) in neighbours.iter() {
                for (neighbour, edge) in of_parent.iter() {
                    if !self.state.placed.contains(neighbour) {
                        unplaced.push(*neighbour);
                    }
                    pipeline_ids.extend(edge.pipeline_ids.iter().copied());
                }
            }
            self.read_missing_tables(&unplaced).await?;
            self.read_missing_pipelines(&pipeline_ids).await?;

            let mut chosen: Ordered<Uuid, ()> = Ordered::default();
            if !is_beyond {
                // The ways to an alert's cause and to the alerts it caused, first and past the
                // most per table.
                for parent in &frontier {
                    let Some(of_parent) = neighbours.get(parent) else {
                        continue;
                    };
                    for neighbour in of_parent.keys() {
                        if !pins.contains(neighbour)
                            || !self.state.tables.contains_key(neighbour)
                            || self.state.placed.contains(neighbour)
                            || chosen.contains(neighbour)
                        {
                            continue;
                        }
                        if placed_on_side + chosen.len() >= MAX_DATA_LINEAGE_TABLES_PER_SIDE {
                            self.state.is_truncated = true;
                            break;
                        }
                        chosen.insert(*neighbour, ());
                    }
                }
                for parent in &frontier {
                    let Some(of_parent) = neighbours.get(parent) else {
                        continue;
                    };
                    // The ways' tables take their places first: the rest fill what is left.
                    let mut drawn = of_parent
                        .keys()
                        .filter(|neighbour| pins.contains(neighbour) && chosen.contains(neighbour))
                        .count();
                    let ranked = self.rank(
                        of_parent
                            .iter()
                            .map(|(id, edge)| (*id, &edge.pipeline_ids, edge.last_seen_at)),
                    );
                    for neighbour in ranked {
                        if self.state.placed.contains(&neighbour) {
                            continue;
                        }
                        if chosen.contains(&neighbour) {
                            if !pins.contains(&neighbour) {
                                drawn += 1;
                            }
                            continue;
                        }
                        if drawn >= MAX_DATA_LINEAGE_NEIGHBORS {
                            break;
                        }
                        if placed_on_side + chosen.len() >= MAX_DATA_LINEAGE_TABLES_PER_SIDE {
                            self.state.is_truncated = true;
                            break;
                        }
                        chosen.insert(neighbour, ());
                        drawn += 1;
                    }
                }
            }

            // Every edge whose two tables are drawn is drawn; every other neighbour is counted.
            for (parent, of_parent) in neighbours.iter() {
                for (neighbour, edge) in of_parent.iter() {
                    if self.state.placed.contains(neighbour) || chosen.contains(neighbour) {
                        keep_edge(&mut self.state.edges, edge.clone());
                    } else if self.state.tables.contains_key(neighbour) {
                        let hidden = if is_upstream {
                            &mut self.state.hidden_upstream
                        } else {
                            &mut self.state.hidden_downstream
                        };
                        hidden
                            .entry(*parent)
                            .or_default()
                            .insert(*neighbour, edge.clone());
                    }
                }
            }
            let at = if is_upstream { -step } else { step };
            for id in chosen.keys() {
                self.state.placed.insert(*id, Placed { side, depth: at });
            }
            placed_on_side += chosen.len();
            frontier = chosen.keys().copied().collect();
            step += 1;
        }
        Ok(())
    }

    /// The pipelines on an edge, as the drawing names them: a failed run first, then by name.
    fn edge_pipelines(&self, pipeline_ids: &BTreeSet<Uuid>) -> Vec<EdgePipeline> {
        let mut pipelines: Vec<EdgePipeline> = pipeline_ids
            .iter()
            .filter_map(|id| self.state.pipelines.get(id))
            .map(edge_pipeline)
            .collect();
        pipelines.sort_by(|a, b| {
            let a_failed = is_failed_run_state(a.last_run_state.as_deref());
            let b_failed = is_failed_run_state(b.last_run_state.as_deref());
            b_failed
                .cmp(&a_failed)
                .then_with(|| compare_js(&a.name, &b.name))
                .then_with(|| compare_js(&a.data_pipeline_id, &b.data_pipeline_id))
        });
        pipelines
    }

    /// An arrow between two tables, as a drawing draws it.
    fn feeds_edge(&self, edge: &FeedsEdge) -> LineageEdge {
        let source = table_node_id(&edge.upstream.to_string());
        let target = table_node_id(&edge.downstream.to_string());
        LineageEdge {
            id: edge_id(EdgeKind::Feeds, &source, &target),
            source,
            target,
            kind: EdgeKind::Feeds,
            seen_in: edge.seen_in.iter().copied().collect(),
            pipelines: self.edge_pipelines(&edge.pipeline_ids),
            last_seen_at: edge.last_seen_at,
            column_mappings: None,
        }
    }

    /// The pipelines that bring data into the upstream side from outside what OneUptime watches
    /// (`addWriters`): one whose writes rows name a drawn table (or the table itself) and that is
    /// on no edge into it from a watched table. One card per pipeline, a step before the first
    /// table it writes; a pinned one first, and never the pipeline the drawing is about. Drawing
    /// more of a drawing, only the tables drawn now (`table_ids`).
    fn add_writers(
        &self,
        nodes: &mut Vec<LineageNode>,
        edges: &mut Vec<LineageEdge>,
        pins: &HashSet<Uuid>,
        focus_pipeline_id: Option<Uuid>,
        table_ids: Option<&HashSet<Uuid>>,
    ) {
        let mut cards: HashMap<Uuid, usize> = HashMap::new();
        let none = HashSet::new();
        for (table_id, placed) in self.state.placed.iter() {
            let Some(writers) = self.state.writers.get(table_id) else {
                continue;
            };
            if placed.side == Side::Downstream
                || table_ids.is_some_and(|ids| !ids.contains(table_id))
            {
                continue;
            }
            let feeding = self.state.feeding_pipelines.get(table_id).unwrap_or(&none);
            let mut outside: Vec<(&PipelineRow, &Writer)> = writers
                .values()
                .filter_map(|writer| {
                    let pipeline = self.state.pipelines.get(&writer.data_pipeline_id)?;
                    let is_outside = !feeding.contains(&writer.data_pipeline_id)
                        && Some(writer.data_pipeline_id) != focus_pipeline_id;
                    is_outside.then_some((pipeline, writer))
                })
                .collect();
            outside.sort_by(|(a, a_writer), (b, b_writer)| {
                let a_pinned = pins.contains(&a.data_pipeline_id);
                let b_pinned = pins.contains(&b.data_pipeline_id);
                let a_failed = is_failed_run_state(a.last_run_state.as_deref());
                let b_failed = is_failed_run_state(b.last_run_state.as_deref());
                b_pinned
                    .cmp(&a_pinned)
                    .then(b_failed.cmp(&a_failed))
                    .then(to_time(b_writer.last_seen_at).cmp(&to_time(a_writer.last_seen_at)))
                    .then_with(|| compare_js(&a.job_name, &b.job_name))
                    .then(a.data_pipeline_id.cmp(&b.data_pipeline_id))
            });
            for (pipeline, writer) in outside
                .into_iter()
                .take(MAX_DATA_LINEAGE_PIPELINES_PER_TABLE)
            {
                let depth = placed.depth - 1;
                let node_id = pipeline_node_id(&pipeline.data_pipeline_id.to_string());
                match cards.get(&pipeline.data_pipeline_id) {
                    Some(&index) => {
                        if let Some(card) = nodes.get_mut(index) {
                            card.depth = card.depth.min(depth);
                        }
                    }
                    None => {
                        cards.insert(pipeline.data_pipeline_id, nodes.len());
                        nodes.push(pipeline_node(pipeline, Side::Upstream, depth));
                    }
                }
                let target = table_node_id(&table_id.to_string());
                edges.push(LineageEdge {
                    id: edge_id(EdgeKind::Writes, &node_id, &target),
                    source: node_id,
                    target,
                    kind: EdgeKind::Writes,
                    seen_in: vec![LineageSource::Pipeline],
                    pipelines: vec![edge_pipeline(pipeline)],
                    last_seen_at: writer.last_seen_at,
                    column_mappings: None,
                });
            }
        }
    }

    /// The dashboards built on the table and on the drawn tables built from it, a step after the
    /// last of them each reads (`addDashboards`). Returns how many more there are than are drawn.
    async fn add_dashboards(
        &self,
        nodes: &mut Vec<LineageNode>,
        edges: &mut Vec<LineageEdge>,
    ) -> Result<i64, DbError> {
        let read_ids: Vec<Uuid> = self
            .state
            .placed
            .iter()
            .filter(|(_, placed)| placed.side != Side::Upstream)
            .map(|(id, _)| *id)
            .collect();
        let (dashboards, total) = self
            .reader
            .read_dashboards(&read_ids, MAX_DATA_LINEAGE_DASHBOARDS, None)
            .await?;
        let mut drawn: i64 = 0;
        for dashboard in dashboards.iter().take(MAX_DATA_LINEAGE_DASHBOARDS) {
            let mut table_ids: Vec<Uuid> = unique(dashboard.data_asset_ids.iter().copied())
                .into_iter()
                .filter(|id| {
                    self.state
                        .placed
                        .get(id)
                        .is_some_and(|placed| placed.side != Side::Upstream)
                })
                .collect();
            let Some(depth) = table_ids
                .iter()
                .filter_map(|id| self.state.placed.get(id).map(|placed| placed.depth))
                .max()
            else {
                continue;
            };
            let dashboard_id = dashboard.data_dashboard_id.to_string();
            let node_id = dashboard_node_id(&dashboard_id);
            nodes.push(LineageNode {
                id: node_id.clone(),
                kind: NodeKind::Dashboard,
                side: Side::Downstream,
                depth: depth + 1,
                name: dashboard.name.clone(),
                detail: NodeDetail::Dashboard {
                    data_dashboard_id: dashboard_id,
                    tool: dashboard.tool.clone(),
                    url: dashboard.url.clone(),
                },
            });
            drawn += 1;
            table_ids.sort();
            for table_id in table_ids {
                edges.push(LineageEdge::dashboard_read(
                    table_node_id(&table_id.to_string()),
                    node_id.clone(),
                ));
            }
        }
        Ok((total - drawn).max(0))
    }

    /// Everything both kinds of drawing do once their walks are done.
    #[allow(clippy::too_many_arguments)]
    async fn finish(
        &mut self,
        focus_node_id: String,
        depth: i64,
        pins: &Pins,
        focus_node: Option<LineageNode>,
        focus_edges: Vec<LineageEdge>,
        focus_pipeline_id: Option<Uuid>,
        focus_hidden: Option<(HashSet<Uuid>, HashSet<Uuid>)>,
    ) -> Result<TableLineage, DbError> {
        // A table one table did not draw - past its most neighbours - can be drawn all the same,
        // reached through another: its edge to the first is drawn then, and it is no longer
        // counted there.
        let state = &mut self.state;
        for hidden in [&mut state.hidden_upstream, &mut state.hidden_downstream] {
            for of_table in hidden.values_mut() {
                let drawn: Vec<Uuid> = of_table
                    .keys()
                    .copied()
                    .filter(|neighbour| state.placed.contains(neighbour))
                    .collect();
                for neighbour in drawn {
                    if let Some(edge) = of_table.remove(&neighbour) {
                        keep_edge(&mut state.edges, edge);
                    }
                }
            }
        }

        // Each side's tables not drawn, each once: counted as each card counts - upstream from
        // the cards that are not downstream, and the other way.
        let (mut hidden_upstream, mut hidden_downstream) = focus_hidden.unwrap_or_default();
        for (id, placed) in self.state.placed.iter() {
            if placed.side != Side::Downstream {
                if let Some(of_table) = self.state.hidden_upstream.get(id) {
                    hidden_upstream.extend(of_table.keys().copied());
                }
            }
            if placed.side != Side::Upstream {
                if let Some(of_table) = self.state.hidden_downstream.get(id) {
                    hidden_downstream.extend(of_table.keys().copied());
                }
            }
        }

        let placed_ids: Vec<Uuid> = self.state.placed.keys().copied().collect();
        let open_alerts = self.reader.read_open_alert_counts(&placed_ids).await?;
        let mut nodes: Vec<LineageNode> = focus_node.into_iter().collect();
        let mut edges: Vec<LineageEdge> = focus_edges;
        for (id, placed) in self.state.placed.iter() {
            let Some(table) = self.state.tables.get(id) else {
                continue;
            };
            nodes.push(table_node(
                table,
                *placed,
                self.now,
                open_alerts.get(id).copied().unwrap_or(0),
                self.hidden_of(id),
            ));
        }
        for edge in self.state.edges.values() {
            edges.push(self.feeds_edge(edge));
        }
        self.add_writers(
            &mut nodes,
            &mut edges,
            &pins.data_pipeline_ids,
            focus_pipeline_id,
            None,
        );
        let hidden_dashboard_count = self.add_dashboards(&mut nodes, &mut edges).await?;
        // One order whatever order the rows came in.
        sort_edges(&mut edges);
        Ok(TableLineage {
            focus_node_id,
            depth,
            nodes,
            edges,
            hidden_dashboard_count,
            hidden_upstream_total: Some(hidden_upstream.len()),
            hidden_downstream_total: Some(hidden_downstream.len()),
            is_truncated: self.state.is_truncated,
            highlight: None,
            column_order: None,
        })
    }

    /// The tables a pipeline reads, or writes, that its drawing draws (`choosePipelineTables`):
    /// the pinned first, then its nearest as a table's are chosen, at most the most next to one
    /// card, or the room `most` leaves. The rest are counted on its card.
    fn choose_pipeline_tables(
        &self,
        seen: &Ordered<Uuid, Option<DateTime<Utc>>>,
        pins: &HashSet<Uuid>,
        most: Option<usize>,
    ) -> (Vec<Uuid>, usize) {
        let none = BTreeSet::new();
        let ranked = self.rank(seen.iter().map(|(id, at)| (*id, &none, *at)));
        let mut chosen: Vec<Uuid> = ranked
            .iter()
            .copied()
            .filter(|id| pins.contains(id))
            .collect();
        let most = MAX_DATA_LINEAGE_NEIGHBORS.min(most.unwrap_or(MAX_DATA_LINEAGE_NEIGHBORS));
        for id in &ranked {
            if chosen.len() >= most {
                break;
            }
            if !chosen.contains(id) {
                chosen.push(*id);
            }
        }
        let hidden = ranked.len().saturating_sub(chosen.len());
        (chosen, hidden)
    }

    /// The arrows the walk does not read, from the tables drawn now (`keepEdgesBack`): the other
    /// way from them, to the tables drawn whose own way they are. An arrow from a table upstream
    /// to one downstream is left out, as a drawing read whole leaves it out. Nothing is counted
    /// this way.
    async fn keep_edges_back(
        &mut self,
        direction: Direction,
        data_asset_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if data_asset_ids.is_empty() {
            return Ok(());
        }
        let is_upstream = direction == Direction::Upstream;
        let ids: HashSet<Uuid> = data_asset_ids.iter().copied().collect();
        let rows = self
            .reader
            .read_edges(direction, data_asset_ids, MAX_DATA_LINEAGE_EDGE_ROWS)
            .await?;
        if rows.len() >= MAX_DATA_LINEAGE_EDGE_ROWS {
            self.state.is_truncated = true;
        }
        let mut pipeline_ids = Vec::new();
        for row in rows {
            // A writes row: no table at its other end.
            let Some(upstream) = row.upstream_data_asset_id else {
                continue;
            };
            let (own, other) = if is_upstream {
                (row.downstream_data_asset_id, upstream)
            } else {
                (upstream, row.downstream_data_asset_id)
            };
            if !ids.contains(&own) || other == own {
                continue;
            }
            let own_way = if is_upstream {
                Side::Upstream
            } else {
                Side::Downstream
            };
            // Not drawn, or drawn where this arrow is not its own way.
            let is_its_way = self
                .state
                .placed
                .get(&other)
                .is_some_and(|placed| placed.side != own_way);
            if !is_its_way {
                continue;
            }
            pipeline_ids.extend(row.data_pipeline_id);
            keep_edge(
                &mut self.state.edges,
                FeedsEdge {
                    upstream,
                    downstream: row.downstream_data_asset_id,
                    seen_in: BTreeSet::from([row.source.unwrap_or(LineageSource::Pipeline)]),
                    pipeline_ids: row.data_pipeline_id.into_iter().collect(),
                    last_seen_at: row.last_seen_at,
                },
            );
        }
        self.read_missing_pipelines(&pipeline_ids).await
    }

    /// The dashboards built on the tables drawn now downstream (`addExpansionDashboards`): an
    /// arrow from each such table to each dashboard drawn already that reads it, and the
    /// dashboards not drawn yet, first by name while the drawing has room for them. Returns how
    /// many dashboards built on the drawn tables are then not drawn, all told; none when no table
    /// was drawn downstream.
    async fn add_expansion_dashboards(
        &self,
        new_ids: &[Uuid],
        drawn_dashboard_ids: &[Uuid],
        nodes: &mut Vec<LineageNode>,
        edges: &mut Vec<LineageEdge>,
    ) -> Result<Option<i64>, DbError> {
        // A dashboard is drawn after the table itself and the tables built from it, never
        // upstream.
        let is_read = |id: &Uuid| {
            self.state
                .placed
                .get(id)
                .is_some_and(|placed| placed.side != Side::Upstream)
        };
        let new_read_ids: Vec<Uuid> = new_ids.iter().copied().filter(|id| is_read(id)).collect();
        if new_read_ids.is_empty() {
            return Ok(None);
        }
        let is_new: HashSet<Uuid> = new_read_ids.iter().copied().collect();
        let drawn_read_ids: Vec<Uuid> = self
            .state
            .placed
            .keys()
            .copied()
            .filter(|id| is_read(id) && !is_new.contains(id))
            .collect();
        let drawn_dashboards: HashSet<Uuid> = drawn_dashboard_ids.iter().copied().collect();
        let (found, _) = self
            .reader
            .read_dashboards(
                &new_read_ids,
                MAX_DATA_LINEAGE_DASHBOARDS + drawn_dashboards.len(),
                Some(&drawn_read_ids),
            )
            .await?;
        let mut drawn = i64::try_from(drawn_dashboards.len()).unwrap_or(i64::MAX);
        for dashboard in found {
            let mut table_ids: Vec<Uuid> = unique(dashboard.data_asset_ids.iter().copied())
                .into_iter()
                .filter(|id| is_read(id))
                .collect();
            table_ids.sort();
            let is_drawn = drawn_dashboards.contains(&dashboard.data_dashboard_id);
            if !table_ids.iter().any(|id| is_new.contains(id)) {
                continue;
            }
            let dashboard_id = dashboard.data_dashboard_id.to_string();
            let node_id = dashboard_node_id(&dashboard_id);
            if !is_drawn {
                if drawn >= MAX_DATA_LINEAGE_DASHBOARDS as i64 {
                    continue;
                }
                let depth = table_ids
                    .iter()
                    .filter_map(|id| self.state.placed.get(id).map(|placed| placed.depth))
                    .max()
                    .unwrap_or(0);
                nodes.push(LineageNode {
                    id: node_id.clone(),
                    kind: NodeKind::Dashboard,
                    side: Side::Downstream,
                    depth: depth + 1,
                    name: dashboard.name.clone(),
                    detail: NodeDetail::Dashboard {
                        data_dashboard_id: dashboard_id,
                        tool: dashboard.tool.clone(),
                        url: dashboard.url.clone(),
                    },
                });
                drawn += 1;
            }
            for table_id in table_ids {
                // A dashboard drawn already has its arrows from the tables drawn before.
                if is_drawn && !is_new.contains(&table_id) {
                    continue;
                }
                edges.push(LineageEdge::dashboard_read(
                    table_node_id(&table_id.to_string()),
                    node_id.clone(),
                ));
            }
        }
        // All told: the dashboards on every drawn table, less those drawn.
        let every: Vec<Uuid> = drawn_read_ids
            .iter()
            .chain(new_read_ids.iter())
            .copied()
            .collect();
        let (_, total) = self.reader.read_dashboards(&every, 1, None).await?;
        Ok(Some((total - drawn).max(0)))
    }
}

/// The tables a pipeline reads and writes, from its own rows (`readPipelineTables`): each row
/// names a table it wrote, and - when it read one to write it - that table.
pub async fn read_pipeline_tables(
    reader: &dyn LineageReader,
    data_pipeline_id: Uuid,
) -> Result<PipelineTables, DbError> {
    let rows = reader
        .read_pipeline_edges(data_pipeline_id, MAX_DATA_LINEAGE_EDGE_ROWS)
        .await?;
    let mut tables = PipelineTables {
        is_truncated: rows.len() >= MAX_DATA_LINEAGE_EDGE_ROWS,
        ..PipelineTables::default()
    };
    for row in &rows {
        if row.data_pipeline_id != Some(data_pipeline_id) {
            continue;
        }
        let written = tables
            .written
            .get(&row.downstream_data_asset_id)
            .copied()
            .flatten();
        tables.written.insert(
            row.downstream_data_asset_id,
            later_of(written, row.last_seen_at),
        );
        if let Some(upstream) = row
            .upstream_data_asset_id
            .filter(|upstream| *upstream != row.downstream_data_asset_id)
        {
            let read = tables.read.get(&upstream).copied().flatten();
            tables
                .read
                .insert(upstream, later_of(read, row.last_seen_at));
        }
    }
    let written: Vec<Uuid> = tables.written.keys().copied().collect();
    for id in written {
        tables.read.remove(&id);
    }
    Ok(tables)
}

/// The columns each arrow between two tables carries, the arrows nearest the drawing's own card
/// first, until one answer holds the most it carries (`addColumnMappings`): an arrow past them
/// carries none, as one no source named columns on.
async fn add_column_mappings(
    reader: &dyn LineageReader,
    edges: &mut [LineageEdge],
    depths: &HashMap<String, i64>,
    carried: usize,
) -> Result<(), DbError> {
    let steps_of = |edge: &LineageEdge| {
        let steps = |node: &str| depths.get(node).map_or(i64::MAX, |depth| depth.abs());
        steps(&edge.source).min(steps(&edge.target))
    };
    let mut arrows: Vec<(usize, TablePair)> = edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| edge.kind == EdgeKind::Feeds)
        .filter_map(|(index, edge)| {
            Some((
                index,
                TablePair {
                    upstream: table_of_node(&edge.source)?,
                    downstream: table_of_node(&edge.target)?,
                },
            ))
        })
        .collect();
    arrows.sort_by(|(a, _), (b, _)| {
        let (a, b) = (&edges[*a], &edges[*b]);
        steps_of(a)
            .cmp(&steps_of(b))
            .then_with(|| compare_js(&a.id, &b.id))
    });
    let mut carried = carried;
    for chunk in arrows.chunks(COLUMN_READ_CHUNK) {
        let pairs: Vec<TablePair> = chunk.iter().map(|(_, pair)| *pair).collect();
        let found = reader.read_column_mappings(&pairs, None).await?;
        for (index, pair) in chunk {
            let Some(mappings) = found.get(pair).filter(|mappings| !mappings.is_empty()) else {
                continue;
            };
            // The rest are further from the drawing's own card: none of them is carried.
            if carried + mappings.len() > MAX_DATA_LINEAGE_COLUMN_MAPPINGS {
                return Ok(());
            }
            if let Some(edge) = edges.get_mut(*index) {
                edge.column_mappings = Some(mappings.clone());
            }
            carried += mappings.len();
        }
    }
    Ok(())
}

fn depths_of(nodes: &[LineageNode]) -> HashMap<String, i64> {
    nodes
        .iter()
        .map(|node| (node.id.clone(), node.depth))
        .collect()
}

/// What a table's drawing is asked for.
#[derive(Debug, Clone, Default)]
pub struct TableDrawing {
    /// Steps each way.
    pub depth: i64,
    /// Steps up when they differ: an alert's drawing reaching its cause.
    pub upstream_depth: Option<i64>,
    /// Steps down when they differ.
    pub downstream_depth: Option<i64>,
    /// What it draws whatever else it does.
    pub pins: Pins,
    /// Each arrow between two tables with the columns it carries.
    pub with_columns: bool,
}

/// A table's graph, from any reader (`build`): none when the table is not one of the project's.
pub async fn build_table(
    reader: &dyn LineageReader,
    focus: Uuid,
    asked: &TableDrawing,
    now: DateTime<Utc>,
) -> Result<Option<TableLineage>, DbError> {
    let depth = clamp_depth(asked.depth);
    let upstream_depth = clamp_depth(asked.upstream_depth.unwrap_or(depth));
    let downstream_depth = clamp_depth(asked.downstream_depth.unwrap_or(depth));
    let mut walk = Walk::new(reader, now);
    walk.read_missing_tables(&[focus]).await?;
    if !walk.state.tables.contains_key(&focus) {
        return Ok(None);
    }
    walk.state.placed.insert(
        focus,
        Placed {
            side: Side::Focus,
            depth: 0,
        },
    );
    let pins = &asked.pins.data_asset_ids;
    walk.walk(Direction::Upstream, vec![focus], 1, upstream_depth, 0, pins)
        .await?;
    walk.walk(
        Direction::Downstream,
        vec![focus],
        1,
        downstream_depth,
        0,
        pins,
    )
    .await?;
    let mut lineage = walk
        .finish(
            table_node_id(&focus.to_string()),
            upstream_depth.max(downstream_depth),
            &asked.pins,
            None,
            Vec::new(),
            None,
            None,
        )
        .await?;
    if asked.with_columns {
        let depths = depths_of(&lineage.nodes);
        add_column_mappings(reader, &mut lineage.edges, &depths, 0).await?;
    }
    Ok(Some(lineage))
}

/// A pipeline's graph (`buildForPipeline`): the pipeline in the middle, the tables it reads on
/// the left and the tables it writes on the right - its nearest each way, problems first, the
/// rest counted on its card - then from those tables the walk goes on as it does from a table,
/// the pipeline one step in. None when the pipeline is not one of the project's.
pub async fn build_pipeline(
    reader: &dyn LineageReader,
    pipeline_id: Uuid,
    asked: &TableDrawing,
    tables: Option<PipelineTables>,
    now: DateTime<Utc>,
) -> Result<Option<TableLineage>, DbError> {
    let depth = clamp_depth(asked.depth);
    let upstream_depth = clamp_depth(asked.upstream_depth.unwrap_or(depth));
    let downstream_depth = clamp_depth(asked.downstream_depth.unwrap_or(depth));
    let pins = &asked.pins;
    let mut walk = Walk::new(reader, now);
    walk.read_missing_pipelines(&[pipeline_id]).await?;
    let Some(focus) = walk.state.pipelines.get(&pipeline_id).cloned() else {
        return Ok(None);
    };
    let tables = match tables {
        Some(tables) => tables,
        None => read_pipeline_tables(reader, pipeline_id).await?,
    };
    if tables.is_truncated {
        walk.state.is_truncated = true;
    }
    let seen: Vec<Uuid> = tables
        .read
        .keys()
        .chain(tables.written.keys())
        .copied()
        .collect();
    walk.read_missing_tables(&seen).await?;
    let (reads, _) = walk.choose_pipeline_tables(&tables.read, &pins.data_asset_ids, None);
    let (writes, _) = walk.choose_pipeline_tables(&tables.written, &pins.data_asset_ids, None);
    for id in &reads {
        walk.state.placed.insert(
            *id,
            Placed {
                side: Side::Upstream,
                depth: -1,
            },
        );
    }
    for id in &writes {
        walk.state.placed.insert(
            *id,
            Placed {
                side: Side::Downstream,
                depth: 1,
            },
        );
    }
    let mut focus_edges: Vec<LineageEdge> = Vec::new();
    for id in &reads {
        let seen = tables.read.get(id).copied().flatten();
        focus_edges.push(pipeline_table_edge(&focus, *id, true, seen));
    }
    for id in &writes {
        let seen = tables.written.get(id).copied().flatten();
        focus_edges.push(pipeline_table_edge(&focus, *id, false, seen));
    }
    walk.walk(
        Direction::Upstream,
        reads.clone(),
        2,
        upstream_depth,
        reads.len(),
        &pins.data_asset_ids,
    )
    .await?;
    walk.walk(
        Direction::Downstream,
        writes.clone(),
        2,
        downstream_depth,
        writes.len(),
        &pins.data_asset_ids,
    )
    .await?;

    // A table it reads, or writes, past the most its card draws can be drawn all the same,
    // reached through another table - or round a circle, on the other side: it is joined to the
    // pipeline, and its card no longer counts it.
    let mut hidden_of =
        |seen: &Ordered<Uuid, Option<DateTime<Utc>>>, chosen: &[Uuid], is_read: bool| {
            let mut hidden = HashSet::new();
            for (id, last_seen_at) in seen.iter() {
                if chosen.contains(id) || !walk.state.tables.contains_key(id) {
                    continue;
                }
                if !walk.state.placed.contains(id) {
                    hidden.insert(*id);
                    continue;
                }
                focus_edges.push(pipeline_table_edge(&focus, *id, is_read, *last_seen_at));
            }
            hidden
        };
    let hidden_reads = hidden_of(&tables.read, &reads, true);
    let hidden_writes = hidden_of(&tables.written, &writes, false);
    let mut focus_node = pipeline_node(&focus, Side::Focus, 0);
    if let NodeDetail::Pipeline { hidden, .. } = &mut focus_node.detail {
        *hidden = Some((hidden_reads.len(), hidden_writes.len()));
    }
    let mut lineage = walk
        .finish(
            pipeline_node_id(&pipeline_id.to_string()),
            upstream_depth.max(downstream_depth),
            pins,
            Some(focus_node),
            focus_edges,
            Some(pipeline_id),
            Some((hidden_reads, hidden_writes)),
        )
        .await?;
    if asked.with_columns {
        add_pipeline_columns(reader, &mut lineage, pipeline_id).await?;
    }
    Ok(Some(lineage))
}

/// A pipeline's drawing with its columns (`addPipelineColumns`). Its runs say which columns of
/// each table they read fed which columns of each table they wrote; its own arrows carry them,
/// the card standing for the columns it writes: each arrow out of it carries the columns of that
/// table its runs wrote, each into itself; each arrow into it carries the columns of that table
/// its runs read, each into the column it was written to. Then every arrow between two tables
/// carries its own, within what one answer carries; and the drawing says the order of the first
/// table it writes whose arrow names columns, for the picker to offer them in.
async fn add_pipeline_columns(
    reader: &dyn LineageReader,
    lineage: &mut TableLineage,
    pipeline_id: Uuid,
) -> Result<(), DbError> {
    let pipeline_node = pipeline_node_id(&pipeline_id.to_string());
    let mut reads: Vec<usize> = Vec::new();
    let mut writes: Vec<usize> = Vec::new();
    for (index, edge) in lineage.edges.iter().enumerate() {
        if edge.kind == EdgeKind::Reads
            && edge.target == pipeline_node
            && edge.source.starts_with(TABLE_NODE_PREFIX)
        {
            reads.push(index);
        } else if edge.kind == EdgeKind::Writes
            && edge.source == pipeline_node
            && edge.target.starts_with(TABLE_NODE_PREFIX)
        {
            writes.push(index);
        }
    }
    // The table at the other end of each of its arrows.
    let read_tables: Vec<Option<Uuid>> = reads
        .iter()
        .map(|index| table_of_node(&lineage.edges[*index].source))
        .collect();
    let written_tables: Vec<Option<Uuid>> = writes
        .iter()
        .map(|index| table_of_node(&lineage.edges[*index].target))
        .collect();
    let mut pairs: Vec<TablePair> = Vec::new();
    for upstream in read_tables.iter().flatten() {
        for downstream in written_tables.iter().flatten() {
            pairs.push(TablePair {
                upstream: *upstream,
                downstream: *downstream,
            });
        }
    }
    let mut found: HashMap<TablePair, Vec<ColumnMapping>> = HashMap::new();
    for chunk in pairs.chunks(COLUMN_READ_CHUNK) {
        found.extend(
            reader
                .read_column_mappings(chunk, Some(pipeline_id))
                .await?,
        );
    }

    // What each arrow into it carries, and the columns written to each table.
    let mut read_columns: HashMap<Uuid, Vec<ColumnMapping>> = HashMap::new();
    let mut written_columns: HashMap<Uuid, Vec<String>> = HashMap::new();
    for pair in &pairs {
        let Some(mappings) = found.get(pair).filter(|mappings| !mappings.is_empty()) else {
            continue;
        };
        let merged = merge_column_mappings(
            read_columns
                .get(&pair.upstream)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            Some(&mappings_json(mappings)),
        );
        read_columns.insert(pair.upstream, merged);
        let written = written_columns.entry(pair.downstream).or_default();
        for mapping in mappings {
            if !written.contains(&mapping.downstream_column) {
                written.push(mapping.downstream_column.clone());
            }
        }
    }

    let mut carried = 0;
    for (write, table) in writes.iter().zip(&written_tables) {
        // Each into itself, at most what one arrow holds, as every arrow's columns are kept.
        let columns = table
            .and_then(|table| written_columns.get(&table))
            .cloned()
            .unwrap_or_default();
        let itself: Vec<ColumnMapping> = columns
            .into_iter()
            .map(|column| ColumnMapping {
                upstream_column: column.clone(),
                downstream_column: column,
            })
            .collect();
        let written = merge_column_mappings(&[], Some(&mappings_json(&itself)));
        if written.is_empty() || carried + written.len() > MAX_DATA_LINEAGE_COLUMN_MAPPINGS {
            continue;
        }
        carried += written.len();
        lineage.edges[*write].column_mappings = Some(written);
    }
    for (read, table) in reads.iter().zip(&read_tables) {
        let mappings = table
            .and_then(|table| read_columns.get(&table))
            .cloned()
            .unwrap_or_default();
        if mappings.is_empty() || carried + mappings.len() > MAX_DATA_LINEAGE_COLUMN_MAPPINGS {
            continue;
        }
        carried += mappings.len();
        lineage.edges[*read].column_mappings = Some(mappings);
    }

    let depths = depths_of(&lineage.nodes);
    add_column_mappings(reader, &mut lineage.edges, &depths, carried).await?;

    // The order of the first table it writes whose arrow names columns, in the drawing's order.
    let first_written = lineage.nodes.iter().find_map(|node| {
        let table = node
            .data_asset_id()
            .and_then(|id| Uuid::parse_str(id).ok())?;
        let has_columns = written_columns
            .get(&table)
            .is_some_and(|columns| !columns.is_empty());
        let is_carried = writes.iter().any(|write| {
            let edge = &lineage.edges[*write];
            edge.target == node.id && edge.column_mappings.is_some()
        });
        (node.kind == NodeKind::Table && has_columns && is_carried).then_some(table)
    });
    if let Some(table) = first_written.filter(|_| reader.reads_column_order()) {
        let order = reader.read_column_order(table).await?;
        if !order.is_empty() {
            lineage.column_order = Some(order);
        }
    }
    Ok(())
}

/// The next tables a card does not draw (`buildExpansion`), from any reader. Every table the
/// request names as drawn is placed before the walk starts, so none is drawn twice and the
/// arrows to them are drawn; then the walk takes one step from the card alone - its nearest not
/// drawn, problems first, at most the most per card and what its side has room for - and a step
/// past them, to count what lies beyond each. A pipeline's own card chooses from the tables it
/// reads, or writes, as its drawing chose its first. None when the card's table, or the drawing's
/// pipeline, is not one of the project's.
pub async fn build_expansion(
    reader: &dyn LineageReader,
    request: &ExpandRequest,
    now: DateTime<Utc>,
) -> Result<Option<LineageExpansion>, DbError> {
    let (Some(focus), Some(card)) = (
        read_card_id(&request.focus_node_id),
        read_card_id(&request.node_id),
    ) else {
        return Ok(None);
    };
    let is_upstream = request.side == Side::Upstream;
    let direction = if is_upstream {
        Direction::Upstream
    } else {
        Direction::Downstream
    };
    let side = if is_upstream {
        Side::Upstream
    } else {
        Side::Downstream
    };
    let focus_pipeline_id = (focus.0 == CardKind::Pipeline).then_some(focus.1);
    let mut walk = Walk::new(reader, now);

    // What is drawn already: never drawn again, and the arrows to it are.
    for table in &request.tables {
        walk.state.placed.insert(
            table.data_asset_id,
            Placed {
                side: table.side,
                depth: table.depth,
            },
        );
    }
    let drawn_ids: HashSet<Uuid> = walk.state.placed.keys().copied().collect();
    let placed_on_side = request
        .tables
        .iter()
        .filter(|table| table.side == side)
        .count();
    let mut own_edges: Vec<LineageEdge> = Vec::new();
    let hidden_count;

    if card.0 == CardKind::Pipeline {
        // The drawing's own pipeline: the next tables it reads, or writes.
        walk.read_missing_pipelines(&[card.1]).await?;
        let Some(pipeline) = walk.state.pipelines.get(&card.1).cloned() else {
            return Ok(None);
        };
        let tables = read_pipeline_tables(reader, card.1).await?;
        if tables.is_truncated {
            walk.state.is_truncated = true;
        }
        let seen = if is_upstream {
            &tables.read
        } else {
            &tables.written
        };
        let mut not_drawn: Ordered<Uuid, Option<DateTime<Utc>>> = Ordered::default();
        for (id, at) in seen.iter().filter(|(id, _)| !drawn_ids.contains(id)) {
            not_drawn.insert(*id, *at);
        }
        let missing: Vec<Uuid> = not_drawn.keys().copied().collect();
        walk.read_missing_tables(&missing).await?;
        let room = MAX_DATA_LINEAGE_TABLES_PER_SIDE.saturating_sub(placed_on_side);
        let (chosen, hidden) = walk.choose_pipeline_tables(&not_drawn, &HashSet::new(), Some(room));
        // Its side had no room for as many as it would draw.
        if chosen.len() < MAX_DATA_LINEAGE_NEIGHBORS.min(chosen.len() + hidden) {
            walk.state.is_truncated = true;
        }
        hidden_count = hidden;
        let at = if is_upstream { -1 } else { 1 };
        for id in &chosen {
            walk.state.placed.insert(*id, Placed { side, depth: at });
        }
        // Its arrows to the tables drawn now: every other table it reads (or writes) that is
        // drawn is joined to it already.
        for id in &chosen {
            let last_seen_at = seen.get(id).copied().flatten();
            own_edges.push(pipeline_table_edge(
                &pipeline,
                *id,
                is_upstream,
                last_seen_at,
            ));
        }
        // What lies beyond the tables drawn now, counted.
        let placed = placed_on_side + chosen.len();
        walk.walk(direction, chosen, 2, 1, placed, &HashSet::new())
            .await?;
    } else {
        walk.read_missing_tables(&[card.1]).await?;
        let placed = walk.state.placed.get(&card.1).copied();
        let Some(placed) = placed.filter(|_| walk.state.tables.contains_key(&card.1)) else {
            return Ok(None);
        };
        // One step out from the card, then one past it to count what lies beyond.
        let step = placed.depth.abs() + 1;
        walk.walk(
            direction,
            vec![card.1],
            step,
            step,
            placed_on_side,
            &HashSet::new(),
        )
        .await?;
        let hidden = if is_upstream {
            &walk.state.hidden_upstream
        } else {
            &walk.state.hidden_downstream
        };
        hidden_count = hidden.get(&card.1).map_or(0, HashMap::len);
    }

    let new_ids: Vec<Uuid> = walk
        .state
        .placed
        .keys()
        .copied()
        .filter(|id| !drawn_ids.contains(id))
        .collect();
    let is_new: HashSet<Uuid> = new_ids.iter().copied().collect();

    // The arrows the walk does not read: the other way, between the tables drawn now and what is
    // drawn.
    let back = if is_upstream {
        Direction::Downstream
    } else {
        Direction::Upstream
    };
    walk.keep_edges_back(back, &new_ids).await?;

    // On a pipeline's drawing, a table drawn now that the pipeline reads, or writes, is joined to
    // it - on the other side too, round a circle - so its card counts it no more.
    if let Some(focus_pipeline) = focus_pipeline_id.filter(|_| card.0 == CardKind::Table) {
        if !new_ids.is_empty() {
            walk.read_missing_pipelines(&[focus_pipeline]).await?;
            if let Some(pipeline) = walk.state.pipelines.get(&focus_pipeline).cloned() {
                let tables = read_pipeline_tables(reader, focus_pipeline).await?;
                for id in &new_ids {
                    let is_read = tables.read.contains(id);
                    if is_read || tables.written.contains(id) {
                        let way = if is_read {
                            &tables.read
                        } else {
                            &tables.written
                        };
                        let last_seen_at = way.get(id).copied().flatten();
                        own_edges.push(pipeline_table_edge(&pipeline, *id, is_read, last_seen_at));
                    }
                }
            }
        }
    }

    let open_alerts = if new_ids.is_empty() {
        HashMap::new()
    } else {
        reader.read_open_alert_counts(&new_ids).await?
    };
    let mut nodes: Vec<LineageNode> = Vec::new();
    let mut edges: Vec<LineageEdge> = own_edges;
    for id in &new_ids {
        let (Some(table), Some(placed)) = (walk.state.tables.get(id), walk.state.placed.get(id))
        else {
            continue;
        };
        nodes.push(table_node(
            table,
            *placed,
            now,
            open_alerts.get(id).copied().unwrap_or(0),
            walk.hidden_of(id),
        ));
    }

    // The arrows with a table drawn now, and the card's own that way: a table it counted that is
    // drawn elsewhere - across a cycle, or reached another way - is joined to it now.
    let card_table_id = (card.0 == CardKind::Table).then_some(card.1);
    for edge in walk.state.edges.values() {
        let is_cards_own = card_table_id.is_some_and(|card| {
            if is_upstream {
                edge.downstream == card
            } else {
                edge.upstream == card
            }
        });
        if is_new.contains(&edge.upstream) || is_new.contains(&edge.downstream) || is_cards_own {
            edges.push(walk.feeds_edge(edge));
        }
    }
    walk.add_writers(
        &mut nodes,
        &mut edges,
        &HashSet::new(),
        focus_pipeline_id,
        Some(&is_new),
    );
    let hidden_dashboard_count = walk
        .add_expansion_dashboards(
            &new_ids,
            &request.data_dashboard_ids,
            &mut nodes,
            &mut edges,
        )
        .await?;
    if request.with_columns {
        let depths: HashMap<String, i64> = walk
            .state
            .placed
            .iter()
            .map(|(id, placed)| (table_node_id(&id.to_string()), placed.depth))
            .collect();
        add_column_mappings(reader, &mut edges, &depths, 0).await?;
    }
    sort_edges(&mut edges);
    Ok(Some(LineageExpansion {
        node_id: request.node_id.clone(),
        side,
        hidden_count,
        nodes,
        edges,
        hidden_dashboard_count,
        is_truncated: walk.state.is_truncated,
    }))
}
