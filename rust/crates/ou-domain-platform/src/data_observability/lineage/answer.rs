//! "What is this table built from, and what is built from it?" - one answer, for an AI agent
//! (Node's `DataTableLineageAnswer.ts`, at `9d77202ce4e`): a table's drawing told in words,
//! problems first.
//!
//! - each table upstream and downstream that was dropped, is late, has open alerts, or whose
//!   pipeline failed its last run, nearest first, with how many steps away it is and the tables
//!   between;
//! - the rest of the tables, nearest first, each with how it is now;
//! - the pipelines that load the upstream tables from outside what OneUptime watches;
//! - the dashboards built on the table and on the tables built from it;
//! - how much lies past what is told, and how to see it.
//!
//! Each list keeps its first few and counts the rest, so one answer stays one answer. The drawing
//! is read as its reader may read it, so the answer counts only the alerts they may see, and
//! names only the tables and pipelines they may read.

use crate::data_observability::js::{clamp_utf16, is_js_white_space};
use crate::data_observability::lineage::columns::compare_js;
use crate::data_observability::lineage::graph::TableDrawing;
use crate::data_observability::lineage::types::{
    is_failed_run_state, is_running_run_state, EdgeKind, LineageNode, NodeDetail, NodeKind, Side,
    TableLineage, MAX_DATA_LINEAGE_DEPTH, MAX_DATA_LINEAGE_NEIGHBORS,
};
use crate::data_observability::lineage::LineageDesk;
use crate::data_observability::read_scope::{db, iso};
use crate::data_observability::table_answer::find_tables;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How much of each list one answer tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnswerLimits {
    /// The tables with a problem told on each side: the rest are counted.
    pub problems: usize,
    /// The other tables told on each side.
    pub others: usize,
    /// The pipelines told loading the upstream tables from outside.
    pub loaders: usize,
    /// The dashboards told.
    pub dashboards: usize,
}

/// The answer about one table.
pub const DATA_LINEAGE_ANSWER_LIMITS: AnswerLimits = AnswerLimits {
    problems: 10,
    others: 15,
    loaders: 10,
    dashboards: 10,
};

/// Each answer when a name matches several tables: shorter, so all of them stay one answer.
pub const DATA_LINEAGE_ANSWER_LIMITS_FOR_SEVERAL: AnswerLimits = AnswerLimits {
    problems: 5,
    others: 5,
    loaders: 5,
    dashboards: 5,
};

/// The answer that an investigation of a data alert starts from: the problems, and a few of the
/// rest, as it can ask for more.
pub const DATA_LINEAGE_ANSWER_LIMITS_FOR_INVESTIGATION: AnswerLimits = AnswerLimits {
    problems: 10,
    others: 5,
    loaders: 5,
    dashboards: 5,
};

/// The longest pipeline error told: the pipeline's page has all of it.
pub const MAX_DATA_LINEAGE_ANSWER_ERROR_LENGTH: usize = 200;
/// The most failed pipelines told of one table, with their errors.
pub const MAX_DATA_LINEAGE_ANSWER_FAILURES_TOLD: usize = 2;
/// The most tables named for one loader or one dashboard.
pub const MAX_DATA_LINEAGE_ANSWER_TABLES_NAMED: usize = 5;

/// "12 minutes", "6 hours", "3 days" (`describeDuration`).
pub(crate) fn describe_duration(seconds: f64) -> String {
    let minutes = (seconds / 60.0).round().max(1.0);
    if minutes < 60.0 {
        return if minutes == 1.0 {
            "1 minute".to_string()
        } else {
            format!("{minutes} minutes")
        };
    }
    let hours = (minutes / 60.0).round();
    if hours < 48.0 {
        return if hours == 1.0 {
            "1 hour".to_string()
        } else {
            format!("{hours} hours")
        };
    }
    format!("{} days", (hours / 24.0).round())
}

pub(super) fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// A pipeline's error as an answer tells it: on one line, cut to what an answer carries
/// (`clip`).
pub(crate) fn clip(value: Option<&str>, length: usize) -> Option<String> {
    let mut text = String::new();
    let mut in_space = false;
    for c in value.unwrap_or_default().chars() {
        if is_js_white_space(c) {
            in_space = true;
            continue;
        }
        if in_space && !text.is_empty() {
            text.push(' ');
        }
        in_space = false;
        text.push(c);
    }
    if text.is_empty() {
        return None;
    }
    if text.encode_utf16().count() > length {
        return Some(format!(
            "{}\u{2026}",
            clamp_utf16(&text, length.saturating_sub(1))
        ));
    }
    Some(text)
}

/// A sentence's full stop, unless it ends with one: a pipeline's error often does.
fn with_full_stop(text: &str) -> String {
    if text.ends_with(['.', '!', '?', '\u{2026}']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

/// A pipeline's error inside a sentence: its own full stops off, so "; " can follow it.
fn without_full_stop(text: &str) -> &str {
    text.trim_end_matches('.')
}

/// " 5 hours ago", from a time; "" when there is none.
fn ago_of(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    let Some(at) = at else {
        return String::new();
    };
    let seconds = ((now.timestamp_millis() - at.timestamp_millis()) as f64 / 1000.0).max(0.0);
    format!(" {} ago", describe_duration(seconds))
}

/// A pipeline whose latest run failed, loading a table from outside what OneUptime watches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedLoader {
    /// Its job name.
    pub name: String,
    /// When its run started.
    pub last_run_started_at: Option<DateTime<Utc>>,
    /// Its error, cut to what an answer carries.
    pub last_error_message: Option<String>,
}

/// A table, as an answer tells it (`DataLineageAnswerTable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerTable {
    /// Its id.
    pub data_asset_id: String,
    /// Its `schema.table` key.
    pub table: String,
    /// Its database.
    pub database: Option<String>,
    /// Steps from what the answer is about: 1 is next to it, 0 the table itself.
    pub steps: usize,
    /// The tables between, in the order the data flows.
    pub through: Vec<String>,
    /// Fresh, Late, Unknown or Not Applicable.
    pub freshness: String,
    /// How long it has been late; 0 when it is not.
    pub late_by_seconds: i64,
    /// Dropped from its database.
    pub is_dropped: bool,
    /// Its open alerts that the answer's reader may see.
    pub open_alert_count: i64,
    /// The pipelines whose latest run failed, moving data into it from a watched table.
    pub failed_pipelines: Vec<String>,
    /// The pipelines whose latest run failed, loading it from outside.
    pub failed_loaders: Vec<FailedLoader>,
    /// Failed pipelines into it past the most told.
    pub untold_failure_count: usize,
    /// Dropped, late, with open alerts, or a pipeline into it failed.
    pub has_problem: bool,
}

impl AnswerTable {
    fn to_json(&self) -> Value {
        json!({
            "dataAssetId": self.data_asset_id,
            "table": self.table,
            "database": self.database,
            "steps": self.steps,
            "through": self.through,
            "freshness": self.freshness,
            "lateBySeconds": self.late_by_seconds,
            "isDropped": self.is_dropped,
            "openAlertCount": self.open_alert_count,
            "failedPipelines": self.failed_pipelines,
            "failedLoaders": self.failed_loaders.iter().map(|loader| json!({
                "name": loader.name,
                "lastRunStartedAt": loader.last_run_started_at.map(iso),
                "lastErrorMessage": loader.last_error_message,
            })).collect::<Vec<_>>(),
            "untoldFailureCount": self.untold_failure_count,
            "hasProblem": self.has_problem,
        })
    }
}

/// One side of the answer: what it is built from, or what is built from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerSide {
    /// Every table drawn on this side.
    pub table_count: usize,
    /// How many of them have a problem.
    pub problem_count: usize,
    /// The tables with a problem, nearest first; at most the most told.
    pub problems: Vec<AnswerTable>,
    /// The others, nearest first; at most the most told.
    pub others: Vec<AnswerTable>,
    /// Problems past the most told.
    pub untold_problem_count: usize,
    /// Others past the most told.
    pub untold_other_count: usize,
    /// Tables next to the drawn ones that the drawing does not reach, each counted once.
    pub hidden_count: usize,
    /// Told of a drawing from before each side's tables not drawn were counted once.
    pub is_hidden_count_at_most: bool,
}

impl AnswerSide {
    fn to_json(&self) -> Value {
        json!({
            "tableCount": self.table_count,
            "problemCount": self.problem_count,
            "problems": self.problems.iter().map(AnswerTable::to_json).collect::<Vec<_>>(),
            "others": self.others.iter().map(AnswerTable::to_json).collect::<Vec<_>>(),
            "untoldProblemCount": self.untold_problem_count,
            "untoldOtherCount": self.untold_other_count,
            "hiddenCount": self.hidden_count,
            "isHiddenCountAtMost": self.is_hidden_count_at_most,
        })
    }
}

/// A pipeline that loads tables from outside what OneUptime watches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerLoader {
    /// Its id.
    pub data_pipeline_id: String,
    /// Its job name.
    pub name: String,
    /// How its latest run went.
    pub last_run_state: Option<String>,
    /// When its latest run started.
    pub last_run_started_at: Option<DateTime<Utc>>,
    /// Its error, cut to what an answer carries.
    pub last_error_message: Option<String>,
    /// The tables it loads that the drawing holds, those with a problem first, then the nearest.
    pub tables: Vec<String>,
    /// The tables it loads past the most named.
    pub untold_table_count: usize,
}

/// A dashboard built on the table, or on the tables built from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerDashboard {
    /// Its name.
    pub name: String,
    /// The BI tool it is in.
    pub tool: Option<String>,
    /// Whether it reads the table the answer is about itself.
    pub reads_the_table: bool,
    /// The other tables it reads, those with a problem first, then the nearest.
    pub tables: Vec<String>,
    /// The other tables it reads past the most named.
    pub untold_table_count: usize,
}

/// The answer about one table (`DataTableLineageAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineageAnswer {
    /// The table asked about; none on a pipeline's lineage.
    pub data_asset_id: Option<String>,
    /// The pipeline, on a pipeline's lineage.
    pub data_pipeline_id: Option<String>,
    /// The table's `schema.table` key, or the pipeline's job name.
    pub name: String,
    /// Its database.
    pub database: Option<String>,
    /// The steps each way it was read to.
    pub depth: i64,
    /// How the table itself is; none on a pipeline's lineage.
    pub own: Option<AnswerTable>,
    /// What it is built from.
    pub upstream: AnswerSide,
    /// What is built from it.
    pub downstream: AnswerSide,
    /// The pipelines that load it from outside.
    pub loaders: Vec<AnswerLoader>,
    /// Loaders past the most told.
    pub untold_loader_count: usize,
    /// The dashboards built on it.
    pub dashboards: Vec<AnswerDashboard>,
    /// Dashboards not in the list: past the most told, or past the most a drawing holds.
    pub untold_dashboard_count: i64,
    /// More lineage than one drawing reads.
    pub is_truncated: bool,
}

impl LineageAnswer {
    /// The answer as the route hands it back, told in words too.
    pub fn to_json(&self, now: DateTime<Utc>) -> Value {
        json!({
            "dataAssetId": self.data_asset_id,
            "dataPipelineId": self.data_pipeline_id,
            "name": self.name,
            "database": self.database,
            "depth": self.depth,
            "self": self.own.as_ref().map(AnswerTable::to_json),
            "upstream": self.upstream.to_json(),
            "downstream": self.downstream.to_json(),
            "loaders": self.loaders.iter().map(|loader| json!({
                "dataPipelineId": loader.data_pipeline_id,
                "name": loader.name,
                "lastRunState": loader.last_run_state,
                "lastRunStartedAt": loader.last_run_started_at.map(iso),
                "lastErrorMessage": loader.last_error_message,
                "tables": loader.tables,
                "untoldTableCount": loader.untold_table_count,
            })).collect::<Vec<_>>(),
            "untoldLoaderCount": self.untold_loader_count,
            "dashboards": self.dashboards.iter().map(|dashboard| json!({
                "name": dashboard.name,
                "tool": dashboard.tool,
                "readsTheTable": dashboard.reads_the_table,
                "tables": dashboard.tables,
                "untoldTableCount": dashboard.untold_table_count,
            })).collect::<Vec<_>>(),
            "untoldDashboardCount": self.untold_dashboard_count,
            "isTruncated": self.is_truncated,
            "answer": format_lineage_answer(self, now),
        })
    }
}

/// The fewest steps from the drawing's own card to each table on one side, through the arrows
/// drawn between them (`findNearer`): each table's card, and the card a step nearer. On a
/// pipeline's drawing the arrows into and out of it are the first steps. Neighbours are taken by
/// name, so one drawing always tells the same way.
fn find_nearer(
    lineage: &TableLineage,
    by_id: &HashMap<&str, &LineageNode>,
    side: Side,
) -> HashMap<String, String> {
    let focus = lineage.focus_node_id.as_str();
    let is_upstream = side == Side::Upstream;
    let mut further: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in &lineage.edges {
        let is_focus_read = edge.kind == EdgeKind::Reads && edge.target == focus;
        let is_focus_write = edge.kind == EdgeKind::Writes && edge.source == focus;
        if edge.kind != EdgeKind::Feeds && !is_focus_read && !is_focus_write {
            continue;
        }
        let (near, far) = if is_upstream {
            (edge.target.as_str(), edge.source.as_str())
        } else {
            (edge.source.as_str(), edge.target.as_str())
        };
        let is_far_on_side = by_id
            .get(far)
            .is_some_and(|node| node.kind == NodeKind::Table && node.side == side);
        let is_near_on_side =
            near == focus || by_id.get(near).is_some_and(|node| node.side == side);
        if !is_far_on_side || !is_near_on_side {
            continue;
        }
        further.entry(near).or_default().push(far);
    }
    let name_of = |id: &str| by_id.get(id).map_or("", |node| node.name.as_str());
    let mut nearer: HashMap<String, String> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::from([focus]);
    let mut frontier: Vec<&str> = vec![focus];
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for at in &frontier {
            let mut fars = further.get(at).cloned().unwrap_or_default();
            fars.sort_by(|a, b| compare_js(name_of(a), name_of(b)).then_with(|| compare_js(a, b)));
            for far in fars {
                if !seen.insert(far) {
                    continue;
                }
                nearer.insert(far.to_string(), (*at).to_string());
                next.push(far);
            }
        }
        frontier = next;
    }
    nearer
}

/// Every table a drawing holds, as an answer tells it, by card id (`readLineageAnswerTables`):
/// how many steps from what the drawing is about and the tables between, how it is now, and
/// whether something is wrong with it.
pub fn read_answer_tables(lineage: &TableLineage) -> HashMap<String, AnswerTable> {
    let by_id: HashMap<&str, &LineageNode> = lineage
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let mut into: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, edge) in lineage.edges.iter().enumerate() {
        into.entry(edge.target.as_str()).or_default().push(index);
    }
    let nearer_up = find_nearer(lineage, &by_id, Side::Upstream);
    let nearer_down = find_nearer(lineage, &by_id, Side::Downstream);
    let mut tables = HashMap::new();
    for node in &lineage.nodes {
        let NodeDetail::Table {
            data_asset_id,
            database,
            freshness,
            late_by_seconds,
            is_dropped,
            open_alert_count,
            ..
        } = &node.detail
        else {
            continue;
        };
        let is_upstream = node.side == Side::Upstream;
        let nearer = if is_upstream {
            &nearer_up
        } else {
            &nearer_down
        };
        let mut steps = usize::try_from(node.depth.unsigned_abs()).unwrap_or(usize::MAX);
        let mut through = Vec::new();
        if node.id != lineage.focus_node_id && nearer.contains_key(&node.id) {
            let mut between = Vec::new();
            let mut at = nearer.get(&node.id);
            while let Some(card) = at.filter(|card| **card != lineage.focus_node_id) {
                between.push(
                    by_id
                        .get(card.as_str())
                        .map_or_else(|| card.clone(), |node| node.name.clone()),
                );
                at = nearer.get(card);
            }
            // Walked toward the drawing's own card: upstream that is the way the data flows.
            if !is_upstream {
                between.reverse();
            }
            steps = between.len() + 1;
            through = between;
        }
        let mut failed_pipelines: Vec<String> = Vec::new();
        let mut failed_loaders: Vec<FailedLoader> = Vec::new();
        for edge in into
            .get(node.id.as_str())
            .into_iter()
            .flatten()
            .map(|index| &lineage.edges[*index])
        {
            if edge.kind == EdgeKind::Feeds {
                for pipeline in &edge.pipelines {
                    if is_failed_run_state(pipeline.last_run_state.as_deref())
                        && !failed_pipelines.contains(&pipeline.name)
                    {
                        failed_pipelines.push(pipeline.name.clone());
                    }
                }
            }
            if edge.kind == EdgeKind::Writes && edge.source != lineage.focus_node_id {
                let Some(loader) = by_id.get(edge.source.as_str()) else {
                    continue;
                };
                if let NodeDetail::Pipeline {
                    last_run_state,
                    last_run_started_at,
                    last_error_message,
                    ..
                } = &loader.detail
                {
                    if is_failed_run_state(last_run_state.as_deref()) {
                        failed_loaders.push(FailedLoader {
                            name: loader.name.clone(),
                            last_run_started_at: *last_run_started_at,
                            last_error_message: clip(
                                last_error_message.as_deref(),
                                MAX_DATA_LINEAGE_ANSWER_ERROR_LENGTH,
                            ),
                        });
                    }
                }
            }
        }
        // The pipelines that build it first, then those that load it: the rest counted.
        let told_pipelines: Vec<String> = failed_pipelines
            .iter()
            .take(MAX_DATA_LINEAGE_ANSWER_FAILURES_TOLD)
            .cloned()
            .collect();
        let told_loaders: Vec<FailedLoader> = failed_loaders
            .iter()
            .take(MAX_DATA_LINEAGE_ANSWER_FAILURES_TOLD - told_pipelines.len())
            .cloned()
            .collect();
        let untold_failure_count = failed_pipelines.len() + failed_loaders.len()
            - told_pipelines.len()
            - told_loaders.len();
        tables.insert(
            node.id.clone(),
            AnswerTable {
                data_asset_id: data_asset_id.clone(),
                table: node.name.clone(),
                database: database.clone().filter(|database| !database.is_empty()),
                steps,
                through,
                freshness: (*freshness).to_string(),
                late_by_seconds: *late_by_seconds,
                is_dropped: *is_dropped,
                open_alert_count: *open_alert_count,
                has_problem: *is_dropped
                    || *freshness == "Late"
                    || *open_alert_count > 0
                    || !failed_pipelines.is_empty()
                    || !failed_loaders.is_empty(),
                failed_pipelines: told_pipelines,
                failed_loaders: told_loaders,
                untold_failure_count,
            },
        );
    }
    tables
}

/// Nearest first, then by name: the order each side tells its tables in.
fn compare_nearest(a: &AnswerTable, b: &AnswerTable) -> std::cmp::Ordering {
    a.steps
        .cmp(&b.steps)
        .then_with(|| compare_js(&a.table, &b.table))
        .then_with(|| compare_js(&a.data_asset_id, &b.data_asset_id))
}

/// The tables of a loader or a dashboard, named (`nameTables`): those with a problem first, then
/// the nearest, at most the most named - the rest counted.
pub(super) fn name_tables(
    node_ids: &[&str],
    tables: &HashMap<String, AnswerTable>,
) -> (Vec<String>, usize) {
    let mut seen = HashSet::new();
    let mut named: Vec<&AnswerTable> = node_ids
        .iter()
        .filter(|id| seen.insert(**id))
        .filter_map(|id| tables.get(*id))
        .collect();
    named.sort_by(|a, b| {
        b.has_problem
            .cmp(&a.has_problem)
            .then_with(|| compare_nearest(a, b))
    });
    let untold = named
        .len()
        .saturating_sub(MAX_DATA_LINEAGE_ANSWER_TABLES_NAMED);
    (
        named
            .into_iter()
            .take(MAX_DATA_LINEAGE_ANSWER_TABLES_NAMED)
            .map(|table| table.table.clone())
            .collect(),
        untold,
    )
}

/// The answer from a drawing (`buildDataTableLineageAnswer`).
pub fn build_lineage_answer(lineage: &TableLineage, limits: AnswerLimits) -> LineageAnswer {
    let focus = lineage.node(&lineage.focus_node_id);
    let is_pipeline_focus = focus.is_some_and(|node| node.kind == NodeKind::Pipeline)
        || lineage.focus_node_id.starts_with("pipeline:");
    let tables = read_answer_tables(lineage);
    let side_of = |side: Side| {
        let mut of_side: Vec<&AnswerTable> = lineage
            .nodes
            .iter()
            .filter(|node| {
                node.kind == NodeKind::Table
                    && node.side == side
                    && node.id != lineage.focus_node_id
            })
            .filter_map(|node| tables.get(&node.id))
            .collect();
        of_side.sort_by(|a, b| compare_nearest(a, b));
        let problems: Vec<AnswerTable> = of_side
            .iter()
            .filter(|table| table.has_problem)
            .map(|table| (*table).clone())
            .collect();
        let others: Vec<AnswerTable> = of_side
            .iter()
            .filter(|table| !table.has_problem)
            .map(|table| (*table).clone())
            .collect();
        let is_upstream = side == Side::Upstream;
        // The side's own total: each table once, however many drawn cards count it.
        let total = if is_upstream {
            lineage.hidden_upstream_total
        } else {
            lineage.hidden_downstream_total
        };
        let (mut hidden_count, mut counted_on) = (0, 0);
        match total {
            Some(total) => hidden_count = total,
            None => {
                // A drawing from before the totals: the sum of the cards' counts, at most that many.
                for node in &lineage.nodes {
                    if node.side != side && node.id != lineage.focus_node_id {
                        continue;
                    }
                    let hidden = match &node.detail {
                        NodeDetail::Table {
                            hidden_upstream_count,
                            hidden_downstream_count,
                            ..
                        } => {
                            if is_upstream {
                                *hidden_upstream_count
                            } else {
                                *hidden_downstream_count
                            }
                        }
                        NodeDetail::Pipeline {
                            hidden: Some((upstream, downstream)),
                            ..
                        } => {
                            if is_upstream {
                                *upstream
                            } else {
                                *downstream
                            }
                        }
                        _ => 0,
                    };
                    hidden_count += hidden;
                    counted_on += usize::from(hidden > 0);
                }
            }
        }
        AnswerSide {
            table_count: of_side.len(),
            problem_count: problems.len(),
            untold_problem_count: problems.len().saturating_sub(limits.problems),
            untold_other_count: others.len().saturating_sub(limits.others),
            problems: problems.into_iter().take(limits.problems).collect(),
            others: others.into_iter().take(limits.others).collect(),
            hidden_count,
            is_hidden_count_at_most: counted_on > 1,
        }
    };

    // The pipelines that load drawn tables from outside: every pipeline card but the drawing's own.
    let mut loaders: Vec<AnswerLoader> = lineage
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Pipeline && node.id != lineage.focus_node_id)
        .filter_map(|node| {
            let NodeDetail::Pipeline {
                data_pipeline_id,
                last_run_state,
                last_run_started_at,
                last_error_message,
                ..
            } = &node.detail
            else {
                return None;
            };
            let writes: Vec<&str> = lineage
                .edges
                .iter()
                .filter(|edge| edge.kind == EdgeKind::Writes && edge.source == node.id)
                .map(|edge| edge.target.as_str())
                .collect();
            let (named, untold) = name_tables(&writes, &tables);
            Some(AnswerLoader {
                data_pipeline_id: data_pipeline_id.clone(),
                name: node.name.clone(),
                last_run_state: last_run_state.clone(),
                last_run_started_at: *last_run_started_at,
                last_error_message: clip(
                    last_error_message.as_deref(),
                    MAX_DATA_LINEAGE_ANSWER_ERROR_LENGTH,
                ),
                tables: named,
                untold_table_count: untold,
            })
        })
        .collect();
    loaders.sort_by(|a, b| {
        let a_failed = is_failed_run_state(a.last_run_state.as_deref());
        let b_failed = is_failed_run_state(b.last_run_state.as_deref());
        b_failed
            .cmp(&a_failed)
            .then_with(|| compare_js(&a.name, &b.name))
            .then_with(|| compare_js(&a.data_pipeline_id, &b.data_pipeline_id))
    });

    let mut dashboards: Vec<AnswerDashboard> = lineage
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Dashboard)
        .map(|node| {
            let reads: Vec<&str> = lineage
                .edges
                .iter()
                .filter(|edge| edge.kind == EdgeKind::Reads && edge.target == node.id)
                .map(|edge| edge.source.as_str())
                .collect();
            let others: Vec<&str> = reads
                .iter()
                .copied()
                .filter(|source| *source != lineage.focus_node_id)
                .collect();
            let (named, untold) = name_tables(&others, &tables);
            AnswerDashboard {
                name: node.name.clone(),
                tool: match &node.detail {
                    NodeDetail::Dashboard { tool, .. } => tool.clone(),
                    _ => None,
                },
                reads_the_table: reads.contains(&lineage.focus_node_id.as_str()),
                tables: named,
                untold_table_count: untold,
            }
        })
        .collect();
    // JavaScript's sort is stable: dashboards of one name keep the drawing's order.
    dashboards.sort_by(|a, b| compare_js(&a.name, &b.name));

    let untold_loader_count = loaders.len().saturating_sub(limits.loaders);
    let untold_dashboards = dashboards.len().saturating_sub(limits.dashboards);
    LineageAnswer {
        data_asset_id: focus
            .filter(|_| !is_pipeline_focus)
            .and_then(LineageNode::data_asset_id)
            .map(str::to_string),
        data_pipeline_id: focus
            .filter(|_| is_pipeline_focus)
            .and_then(LineageNode::data_pipeline_id)
            .map(str::to_string),
        name: focus.map(|node| node.name.clone()).unwrap_or_default(),
        database: focus
            .filter(|_| !is_pipeline_focus)
            .and_then(|node| match &node.detail {
                NodeDetail::Table { database, .. } => {
                    database.clone().filter(|name| !name.is_empty())
                }
                _ => None,
            }),
        depth: lineage.depth,
        own: focus
            .filter(|_| !is_pipeline_focus)
            .and_then(|node| tables.get(&node.id))
            .cloned(),
        upstream: side_of(Side::Upstream),
        downstream: side_of(Side::Downstream),
        loaders: loaders.into_iter().take(limits.loaders).collect(),
        untold_loader_count,
        dashboards: dashboards.into_iter().take(limits.dashboards).collect(),
        untold_dashboard_count: i64::try_from(untold_dashboards).unwrap_or(i64::MAX)
            + lineage.hidden_dashboard_count,
        is_truncated: lineage.is_truncated,
    }
}

/// "fresh", "late by 3 hours", "dropped from its database": how a table is now.
fn describe_freshness(table: &AnswerTable) -> String {
    if table.is_dropped {
        return "dropped from its database".to_string();
    }
    match table.freshness.as_str() {
        "Late" => format!(
            "late by {}",
            describe_duration(table.late_by_seconds as f64)
        ),
        "Fresh" => "fresh".to_string(),
        "Not Applicable" => "a view".to_string(),
        "Not Watched" => {
            "freshness not known, as its database is not watched or was not read since".to_string()
        }
        _ => "freshness not known yet".to_string(),
    }
}

/// Everything that is wrong with a table, and how fresh it is: "late by 3 hours; 1 open alert;
/// ..." (`describeLineageTableState`).
pub fn describe_table_state(table: &AnswerTable, now: DateTime<Utc>) -> String {
    let mut parts = vec![describe_freshness(table)];
    if table.open_alert_count > 0 {
        let count = usize::try_from(table.open_alert_count).unwrap_or(usize::MAX);
        parts.push(plural(count, "open alert", "open alerts"));
    }
    for name in &table.failed_pipelines {
        parts.push(format!(
            "the pipeline {name} that builds it failed its last run"
        ));
    }
    for loader in &table.failed_loaders {
        let error = without_full_stop(loader.last_error_message.as_deref().unwrap_or_default());
        let error = if error.is_empty() {
            String::new()
        } else {
            format!(": {error}")
        };
        parts.push(format!(
            "the pipeline {} that loads it failed its last run{}{error}",
            loader.name,
            ago_of(loader.last_run_started_at, now)
        ));
    }
    if table.untold_failure_count > 0 {
        parts.push(if table.untold_failure_count == 1 {
            "1 more pipeline into it failed its last run".to_string()
        } else {
            format!(
                "{} more pipelines into it failed their last run",
                table.untold_failure_count
            )
        });
    }
    parts.join("; ")
}

/// "the last run failed 5 hours ago", "running, started 3 minutes ago".
fn describe_loader_run(loader: &AnswerLoader, now: DateTime<Utc>) -> String {
    let ago = ago_of(loader.last_run_started_at, now);
    let Some(state) = loader.last_run_state.as_deref() else {
        return "no run seen yet".to_string();
    };
    if is_running_run_state(Some(state)) {
        return if ago.is_empty() {
            "running".to_string()
        } else {
            format!("running, started{ago}")
        };
    }
    let word = match state {
        "FAIL" => "failed".to_string(),
        "ABORT" => "aborted".to_string(),
        other => other.to_lowercase(),
    };
    format!("last run {word}{ago}")
}

/// A table's database, when it is not the database of what the answer is about.
fn other_database_of<'a>(table: &'a AnswerTable, database: Option<&str>) -> Option<&'a str> {
    table
        .database
        .as_deref()
        .filter(|own| !own.is_empty() && Some(*own) != database)
}

/// A table's name, with its database when that is another.
pub(super) fn name_of(table: &AnswerTable, database: Option<&str>) -> String {
    match other_database_of(table, database) {
        Some(other) => format!("{} ({other})", table.table),
        None => table.table.clone(),
    }
}

/// "raw.a, raw.b and 3 more tables".
pub(super) fn list_named_tables(tables: &[String], untold: usize) -> String {
    let more = if untold > 0 {
        format!(" and {}", plural(untold, "more table", "more tables"))
    } else {
        String::new()
    };
    format!("{}{more}", tables.join(", "))
}

pub(super) fn steps_of(table: &AnswerTable, is_upstream: bool) -> String {
    format!(
        "{} {}",
        plural(table.steps, "step", "steps"),
        if is_upstream { "up" } else { "down" }
    )
}

/// One side, in lines: how many tables and how many with a problem, each problem on a line of
/// its own, nearest first, then the rest in one line.
fn describe_side(
    answer: &LineageAnswer,
    side: &AnswerSide,
    is_upstream: bool,
    now: DateTime<Utc>,
) -> Vec<String> {
    let is_pipeline = answer.data_asset_id.is_none();
    let label = match (is_upstream, is_pipeline) {
        (true, true) => "Upstream, what it reads",
        (true, false) => "Upstream, what it is built from",
        (false, true) => "Downstream, what it writes and what is built from that",
        (false, false) => "Downstream, what is built from it",
    };
    if side.table_count == 0 {
        return vec![if is_upstream {
            format!(
                "Upstream: no watched table is seen {}.",
                if is_pipeline {
                    "read by it"
                } else {
                    "feeding it"
                }
            )
        } else {
            format!(
                "Downstream: no watched table is seen {}.",
                if is_pipeline {
                    "written by it"
                } else {
                    "built from it"
                }
            )
        }];
    }
    let database = answer.database.as_deref();
    let mut lines = vec![format!(
        "{label}: {}, {}.",
        plural(side.table_count, "table", "tables"),
        if side.problem_count == 0 {
            "none with a problem".to_string()
        } else {
            format!("{} with a problem", side.problem_count)
        }
    )];
    for table in &side.problems {
        let through = if table.through.is_empty() {
            String::new()
        } else {
            format!(", through {}", table.through.join(", then "))
        };
        lines.push(with_full_stop(&format!(
            "- {}, {}{through}: {}",
            name_of(table, database),
            steps_of(table, is_upstream),
            describe_table_state(table, now)
        )));
    }
    if side.untold_problem_count > 0 {
        lines.push(format!(
            "- and {} more with a problem, further {}.",
            side.untold_problem_count,
            if is_upstream { "up" } else { "down" }
        ));
    }
    if !side.others.is_empty() {
        let others: Vec<String> = side
            .others
            .iter()
            .map(|table| {
                let parts: Vec<String> = [
                    other_database_of(table, database).map(str::to_string),
                    Some(steps_of(table, is_upstream)),
                    Some(describe_freshness(table)),
                ]
                .into_iter()
                .flatten()
                .collect();
                format!("{} ({})", table.table, parts.join(", "))
            })
            .collect();
        let more = if side.untold_other_count > 0 {
            format!(" and {} more", side.untold_other_count)
        } else {
            String::new()
        };
        lines.push(format!(
            "{}: {}{more}.",
            if side.problem_count > 0 {
                "The rest, nearest first"
            } else {
                "Nearest first"
            },
            others.join(", ")
        ));
    }
    lines
}

/// The answer's lines past its first (`describeDataTableLineageSides`): each side, the pipelines
/// that load the upstream tables from outside, the dashboards, and what lies past what is told.
pub fn describe_lineage_sides(answer: &LineageAnswer, now: DateTime<Utc>) -> Vec<String> {
    let mut lines = describe_side(answer, &answer.upstream, true, now);
    if !answer.loaders.is_empty() {
        let loaders: Vec<String> = answer
            .loaders
            .iter()
            .map(|loader| {
                let into = if loader.tables.is_empty() {
                    String::new()
                } else {
                    format!(
                        " into {}",
                        list_named_tables(&loader.tables, loader.untold_table_count)
                    )
                };
                format!(
                    "the pipeline {}{into} ({})",
                    loader.name,
                    describe_loader_run(loader, now)
                )
            })
            .collect();
        let more = if answer.untold_loader_count > 0 {
            format!(" and {} more", answer.untold_loader_count)
        } else {
            String::new()
        };
        lines.push(format!(
            "Loaded from outside what OneUptime watches by: {}{more}.",
            loaders.join(", ")
        ));
    }
    lines.extend(describe_side(answer, &answer.downstream, false, now));
    if !answer.dashboards.is_empty() {
        let dashboards: Vec<String> = answer
            .dashboards
            .iter()
            .map(|dashboard| {
                let mut reads: Vec<String> = Vec::new();
                if dashboard.reads_the_table {
                    reads.push("it".to_string());
                }
                reads.extend(dashboard.tables.iter().cloned());
                let parts: Vec<String> = [
                    dashboard.tool.clone().filter(|tool| !tool.is_empty()),
                    (!reads.is_empty()).then(|| {
                        format!(
                            "reads {}",
                            list_named_tables(&reads, dashboard.untold_table_count)
                        )
                    }),
                ]
                .into_iter()
                .flatten()
                .collect();
                format!("{} ({})", dashboard.name, parts.join(", "))
            })
            .collect();
        let more = if answer.untold_dashboard_count > 0 {
            format!(" and {} more", answer.untold_dashboard_count)
        } else {
            String::new()
        };
        lines.push(format!(
            "Dashboards built on {}: {}{more}.",
            if answer.data_asset_id.is_some() {
                "it or on tables built from it"
            } else {
                "the tables it writes"
            },
            dashboards.join(", ")
        ));
    } else if answer.untold_dashboard_count > 0 {
        let count = usize::try_from(answer.untold_dashboard_count).unwrap_or(usize::MAX);
        lines.push(format!(
            "{} built on these tables, past the most one answer tells.",
            plural(count, "dashboard is", "dashboards are")
        ));
    }
    let further: Vec<String> = [(&answer.upstream, "up"), (&answer.downstream, "down")]
        .into_iter()
        .filter(|(side, _)| side.hidden_count > 0)
        .map(|(side, way)| {
            format!(
                "{}{} further {way}",
                if side.is_hidden_count_at_most {
                    "up to "
                } else {
                    ""
                },
                plural(side.hidden_count, "more table", "more tables")
            )
        })
        .collect();
    if !further.is_empty() {
        let depth = usize::try_from(answer.depth).unwrap_or_default();
        lines.push(format!(
            "More lineage lies past what is told: {} (further than {}, or past the {MAX_DATA_LINEAGE_NEIGHBORS} nearest to one table). {}",
            further.join(" and "),
            plural(depth, "step", "steps"),
            if answer.depth < MAX_DATA_LINEAGE_DEPTH {
                format!("Ask again with a depth of up to {MAX_DATA_LINEAGE_DEPTH} to see further, or about one of these tables.")
            } else {
                "Ask about one of these tables to see past it.".to_string()
            }
        ));
    }
    if answer.is_truncated {
        lines.push("This lineage is larger than one answer reads: what is told is true, and each side has at least the tables it counts.".to_string());
    }
    lines
}

/// The answer in plain lines, for an agent to read or a person in a chat
/// (`formatDataTableLineageAnswer`): the table and how it is, then what it is built from -
/// problems first - and what is built from it.
pub fn format_lineage_answer(answer: &LineageAnswer, now: DateTime<Utc>) -> String {
    let name = match answer.database.as_deref().filter(|name| !name.is_empty()) {
        Some(database) => format!("{} ({database})", answer.name),
        None => answer.name.clone(),
    };
    let state = answer
        .own
        .as_ref()
        .map(|own| format!(": {}", describe_table_state(own, now)))
        .unwrap_or_default();
    let prefix = if answer.data_asset_id.is_some() {
        ""
    } else {
        "The pipeline "
    };
    let depth = usize::try_from(answer.depth).unwrap_or_default();
    let mut lines = vec![format!(
        "{} Its lineage, {} each way:",
        with_full_stop(&format!("{prefix}{name}{state}")),
        plural(depth, "step", "steps")
    )];
    lines.extend(describe_lineage_sides(answer, now));
    lines.join("\n")
}

/// The lineage of the tables a reference means - an id, `schema.table`, or a table's name alone -
/// each told, for its reader (`DataTableLineageAnswerer.answer`): none when no watched table they
/// may read is called that.
pub async fn answer_about_lineage(
    desk: &LineageDesk<'_>,
    reference: &str,
    depth: i64,
    now: DateTime<Utc>,
) -> Result<Vec<LineageAnswer>, DbError> {
    let found = find_tables(desk.pool, desk.scope.project_id, reference)
        .await
        .map_err(db)?;
    // Only the tables of that name its reader may read: one they may not read is not answered,
    // nor counted - not even in how short each answer is kept when a name has several.
    let tables: Vec<Uuid> = if desk.scope.is_whole_project() {
        found
    } else {
        let readable = desk.scope.readable_tables(desk.service, &found).await?;
        found
            .into_iter()
            .filter(|id| readable.contains(id))
            .collect()
    };
    let limits = if tables.len() > 1 {
        DATA_LINEAGE_ANSWER_LIMITS_FOR_SEVERAL
    } else {
        DATA_LINEAGE_ANSWER_LIMITS
    };
    let asked = TableDrawing {
        depth,
        ..TableDrawing::default()
    };
    let mut answers = Vec::new();
    for table in tables {
        if let Some(lineage) = desk.table(table, &asked, now).await? {
            answers.push(build_lineage_answer(&lineage, limits));
        }
    }
    Ok(answers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::lineage::graph::build_table;
    use crate::data_observability::lineage::memory::{hours_ago, now, p, t, MemoryGraph};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn answer_of(
        graph: &MemoryGraph,
        focus: Uuid,
        depth: i64,
    ) -> Result<LineageAnswer, String> {
        let asked = TableDrawing {
            depth,
            ..TableDrawing::default()
        };
        let lineage = build_table(graph, focus, &asked, now())
            .await
            .map_err(|error| error.to_string())?
            .ok_or("no drawing")?;
        Ok(build_lineage_answer(&lineage, DATA_LINEAGE_ANSWER_LIMITS))
    }

    #[test]
    fn durations_are_said_as_people_say_them() {
        for (seconds, said) in [
            (0.0, "1 minute"),
            (89.0, "1 minute"),
            (91.0, "2 minutes"),
            (3_600.0, "1 hour"),
            (5.0 * 3_600.0, "5 hours"),
            (47.0 * 3_600.0, "47 hours"),
            (72.0 * 3_600.0, "3 days"),
        ] {
            assert_eq!(describe_duration(seconds), said);
        }
        assert_eq!(clip(Some("  a\n\tb  "), 200), Some("a b".to_string()));
        assert_eq!(clip(Some("   "), 200), None);
        assert_eq!(clip(Some("abcdef"), 4), Some("abc\u{2026}".to_string()));
        assert_eq!(with_full_stop("done?"), "done?");
        assert_eq!(with_full_stop("done"), "done.");
        assert_eq!(without_full_stop("failed..."), "failed");
    }

    #[tokio::test]
    async fn a_tables_lineage_is_told_problems_first_with_the_tables_between() -> TestResult {
        let mut graph = MemoryGraph::default();
        for index in 1..=5 {
            graph.table(t(index));
        }
        graph.table(t(1)).asset_key = "public.revenue".to_string();
        graph.table(t(2)).asset_key = "public.orders".to_string();
        graph.late_table(t(3)).asset_key = "raw.orders".to_string();
        graph.table(t(4)).asset_key = "public.report".to_string();
        let stale = graph.table(t(5));
        stale.asset_key = "public.archive".to_string();
        stale.is_dropped = true;
        // raw.orders -> public.orders -> public.revenue (the table) -> public.report, archive
        graph.feeds(t(3), t(2));
        graph.feeds(t(2), t(1));
        graph.feeds(t(1), t(4));
        graph.feeds(t(1), t(5));
        graph.open_alerts.insert(t(4), 2);
        let loader = graph.pipeline(p(1));
        loader.job_name = "shopify_sync".to_string();
        loader.last_run_state = Some("FAIL".to_string());
        loader.last_run_started_at = Some(hours_ago(5));
        loader.last_error_message = Some("token expired.".to_string());
        graph.writes(p(1), t(3), hours_ago(5));
        graph.dashboard(
            crate::data_observability::lineage::memory::d(1),
            "Revenue",
            &[t(1), t(4)],
        );
        let answer = answer_of(&graph, t(1), 3).await?;
        assert_eq!(answer.name, "public.revenue");
        assert_eq!(answer.upstream.table_count, 2);
        assert_eq!(answer.upstream.problem_count, 1);
        let raw = &answer.upstream.problems[0];
        assert_eq!((raw.table.as_str(), raw.steps), ("raw.orders", 2));
        assert_eq!(raw.through, vec!["public.orders".to_string()]);
        assert_eq!(raw.failed_loaders.len(), 1);
        assert_eq!(answer.downstream.problem_count, 2);
        assert_eq!(answer.loaders[0].tables, vec!["raw.orders".to_string()]);
        assert!(answer.dashboards[0].reads_the_table);
        assert_eq!(
            answer.dashboards[0].tables,
            vec!["public.report".to_string()]
        );
        let words = format_lineage_answer(&answer, now());
        assert_eq!(
            words,
            [
                "public.revenue (Warehouse): fresh. Its lineage, 3 steps each way:",
                "Upstream, what it is built from: 2 tables, 1 with a problem.",
                "- raw.orders, 2 steps up, through public.orders: late by 22 hours; the pipeline shopify_sync that loads it failed its last run 5 hours ago: token expired.",
                "The rest, nearest first: public.orders (1 step up, fresh).",
                "Loaded from outside what OneUptime watches by: the pipeline shopify_sync into raw.orders (last run failed 5 hours ago).",
                "Downstream, what is built from it: 2 tables, 2 with a problem.",
                "- public.archive, 1 step down: dropped from its database.",
                "- public.report, 1 step down: fresh; 2 open alerts.",
                "Dashboards built on it or on tables built from it: Revenue (Metabase, reads it, public.report).",
            ]
            .join("\n")
        );
        let told = answer.to_json(now());
        assert_eq!(told["self"]["table"], "public.revenue");
        assert_eq!(
            told["upstream"]["problems"][0]["through"],
            json!(["public.orders"])
        );
        assert_eq!(told["answer"], json!(words));
        Ok(())
    }

    #[tokio::test]
    async fn what_lies_past_what_is_told_is_counted_with_how_to_see_it() -> TestResult {
        let mut graph = MemoryGraph::default();
        graph.table(t(1)).asset_key = "public.revenue".to_string();
        graph.table(t(2)).asset_key = "public.orders".to_string();
        graph.table(t(3)).asset_key = "raw.orders".to_string();
        graph.feeds(t(3), t(2));
        graph.feeds(t(2), t(1));
        let answer = answer_of(&graph, t(1), 1).await?;
        assert_eq!(answer.upstream.hidden_count, 1);
        let words = format_lineage_answer(&answer, now());
        assert!(words.ends_with("More lineage lies past what is told: 1 more table further up (further than 1 step, or past the 10 nearest to one table). Ask again with a depth of up to 5 to see further, or about one of these tables."), "{words}");
        assert!(
            words.contains("Downstream: no watched table is seen built from it."),
            "{words}"
        );
        Ok(())
    }

    #[test]
    fn covers_pipeline_focus_legacy_hidden_counts_loader_states_and_formatting() {
        let now_ts = now();
        let started = now_ts - chrono::Duration::hours(2);

        // describe_loader_run across every state branch.
        let mk_loader = |state: Option<&str>, started_at: Option<DateTime<Utc>>| AnswerLoader {
            data_pipeline_id: p(1).to_string(),
            name: "etl".into(),
            last_run_state: state.map(str::to_string),
            last_run_started_at: started_at,
            last_error_message: None,
            tables: vec!["a".into()],
            untold_table_count: 0,
        };
        assert_eq!(
            describe_loader_run(&mk_loader(None, None), now_ts),
            "no run seen yet"
        );
        assert_eq!(
            describe_loader_run(&mk_loader(Some("RUNNING"), None), now_ts),
            "running"
        );
        assert!(
            describe_loader_run(&mk_loader(Some("RUNNING"), Some(started)), now_ts)
                .contains("running, started")
        );
        assert!(
            describe_loader_run(&mk_loader(Some("FAIL"), Some(started)), now_ts).contains("failed")
        );
        assert!(
            describe_loader_run(&mk_loader(Some("ABORT"), Some(started)), now_ts)
                .contains("aborted")
        );
        assert!(
            describe_loader_run(&mk_loader(Some("COMPLETE"), Some(started)), now_ts)
                .contains("complete")
        );
        assert_eq!(
            list_named_tables(&["a".into(), "b".into()], 2),
            "a, b and 2 more tables"
        );
        assert_eq!(list_named_tables(&["a".into()], 1), "a and 1 more table");

        // Legacy TableLineage with hidden_upstream_total = None & hidden_downstream_total = None,
        // pipeline focus, multiple loaders (failed sorts before complete), and untold_failure_count.
        let focus_id = format!("pipeline:{}", p(1));
        let lineage = TableLineage {
            focus_node_id: focus_id.clone(),
            depth: 2,
            is_truncated: false,
            nodes: vec![
                LineageNode {
                    id: focus_id.clone(),
                    kind: NodeKind::Pipeline,
                    side: Side::Focus,
                    depth: 0,
                    name: "billing_sync".into(),
                    detail: NodeDetail::Pipeline {
                        data_pipeline_id: p(1).to_string(),
                        job_namespace: Some("prod".into()),
                        last_run_state: Some("FAIL".into()),
                        last_run_started_at: Some(started),
                        last_error_message: Some("timeout".into()),
                        hidden: Some((2, 3)),
                    },
                },
                LineageNode {
                    id: format!("table:{}", t(1)),
                    kind: NodeKind::Table,
                    side: Side::Upstream,
                    depth: -1,
                    name: "raw.invoices".into(),
                    detail: NodeDetail::Table {
                        data_asset_id: t(1).to_string(),
                        database: Some("OtherDB".into()),
                        asset_kind: Some("Table".into()),
                        freshness: "Fresh",
                        late_by_seconds: 0,
                        is_dropped: false,
                        open_alert_count: 0,
                        hidden_upstream_count: 1,
                        hidden_downstream_count: 0,
                    },
                },
                LineageNode {
                    id: format!("table:{}", t(2)),
                    kind: NodeKind::Table,
                    side: Side::Downstream,
                    depth: 1,
                    name: "pub.invoices".into(),
                    detail: NodeDetail::Table {
                        data_asset_id: t(2).to_string(),
                        database: Some("Warehouse".into()),
                        asset_kind: Some("Table".into()),
                        freshness: "Fresh",
                        late_by_seconds: 0,
                        is_dropped: false,
                        open_alert_count: 0,
                        hidden_upstream_count: 0,
                        hidden_downstream_count: 4,
                    },
                },
                LineageNode {
                    id: format!("pipeline:{}", p(2)),
                    kind: NodeKind::Pipeline,
                    side: Side::Upstream,
                    depth: -2,
                    name: "a_ok_loader".into(),
                    detail: NodeDetail::Pipeline {
                        data_pipeline_id: p(2).to_string(),
                        job_namespace: None,
                        last_run_state: Some("COMPLETE".into()),
                        last_run_started_at: Some(started),
                        last_error_message: None,
                        hidden: None,
                    },
                },
                LineageNode {
                    id: format!("pipeline:{}", p(3)),
                    kind: NodeKind::Pipeline,
                    side: Side::Upstream,
                    depth: -2,
                    name: "z_fail_loader".into(),
                    detail: NodeDetail::Pipeline {
                        data_pipeline_id: p(3).to_string(),
                        job_namespace: None,
                        last_run_state: Some("FAIL".into()),
                        last_run_started_at: Some(started),
                        last_error_message: Some("boom".into()),
                        hidden: None,
                    },
                },
            ],
            edges: vec![
                crate::data_observability::lineage::types::LineageEdge {
                    id: "e1".into(),
                    source: format!("pipeline:{}", p(2)),
                    target: format!("table:{}", t(1)),
                    kind: EdgeKind::Writes,
                    seen_in: vec![
                        crate::data_observability::lineage::types::LineageSource::Pipeline,
                    ],
                    pipelines: Vec::new(),
                    last_seen_at: None,
                    column_mappings: None,
                },
                crate::data_observability::lineage::types::LineageEdge {
                    id: "e2".into(),
                    source: format!("pipeline:{}", p(3)),
                    target: format!("table:{}", t(1)),
                    kind: EdgeKind::Writes,
                    seen_in: vec![
                        crate::data_observability::lineage::types::LineageSource::Pipeline,
                    ],
                    pipelines: Vec::new(),
                    last_seen_at: None,
                    column_mappings: None,
                },
                crate::data_observability::lineage::types::LineageEdge {
                    id: "e3".into(),
                    source: format!("table:{}", t(1)),
                    target: focus_id.clone(),
                    kind: EdgeKind::Reads,
                    seen_in: vec![
                        crate::data_observability::lineage::types::LineageSource::Pipeline,
                    ],
                    pipelines: Vec::new(),
                    last_seen_at: None,
                    column_mappings: None,
                },
                crate::data_observability::lineage::types::LineageEdge {
                    id: "e4".into(),
                    source: focus_id,
                    target: format!("table:{}", t(2)),
                    kind: EdgeKind::Writes,
                    seen_in: vec![
                        crate::data_observability::lineage::types::LineageSource::Pipeline,
                    ],
                    pipelines: Vec::new(),
                    last_seen_at: None,
                    column_mappings: None,
                },
            ],
            hidden_dashboard_count: 0,
            hidden_upstream_total: None,
            hidden_downstream_total: None,
            column_order: None,
            highlight: None,
        };
        let mut ans = build_lineage_answer(&lineage, DATA_LINEAGE_ANSWER_LIMITS);
        assert_eq!(ans.upstream.hidden_count, 3);
        assert!(ans.upstream.is_hidden_count_at_most);
        assert_eq!(ans.downstream.hidden_count, 7);
        assert_eq!(ans.loaders[0].name, "z_fail_loader");
        // Exercise untold_failure_count (1 and 2) in format_lineage_answer.
        if let Some(first_prob) = ans.upstream.problems.first_mut() {
            first_prob.untold_failure_count = 1;
        }
        let words1 = format_lineage_answer(&ans, now_ts);
        assert!(words1.contains("Upstream, what it reads"));
        assert!(words1.contains("Downstream, what it writes"));
        assert!(words1.contains("1 more pipeline into it failed"));
        if let Some(first_prob) = ans.upstream.problems.first_mut() {
            first_prob.untold_failure_count = 2;
        }
        let words2 = format_lineage_answer(&ans, now_ts);
        assert!(words2.contains("2 more pipelines into it failed"));

        // Empty upstream/downstream for pipeline focus.
        let mut empty_pipe = ans;
        let empty_side = || AnswerSide {
            table_count: 0,
            problem_count: 0,
            untold_problem_count: 0,
            untold_other_count: 0,
            problems: Vec::new(),
            others: Vec::new(),
            hidden_count: 0,
            is_hidden_count_at_most: false,
        };
        empty_pipe.upstream = empty_side();
        empty_pipe.downstream = empty_side();
        let words_empty = format_lineage_answer(&empty_pipe, now_ts);
        assert!(words_empty.contains("read by it"));
        assert!(words_empty.contains("written by it"));
    }
}
