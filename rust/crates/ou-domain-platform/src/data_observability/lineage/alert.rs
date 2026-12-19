//! A data alert's lineage: where in the chain its problem started, and what it reached (Node's
//! `DataAlertLineage.ts`, at `9d77202ce4e`).
//!
//! The alert's lineage is drawn around what it is about - its table, as the table's Lineage tab
//! draws it, or its pipeline, as the pipeline's page does - and the way up to its cause and down
//! to each alert it caused is picked out. The ways are found first, a step at a time through the
//! lineage edges, the fewest steps to each, as far as a cause is ever looked for; their tables
//! are then pinned, so the drawing draws them whatever else it leaves out, and walks as many steps
//! each way as the furthest needs. A way the drawing could not hold whole is not picked out.
//!
//! Every alert is read as its reader may see it: someone who may not see the alert, or the alert
//! it is a consequence of, gets no answer at all, and an alert it caused that they may not see is
//! neither counted nor picked out. An alert from a check on one column is drawn with the columns
//! each arrow carries, and says which column the check reads.

use crate::data_observability::check_rules::is_column_check_type;
use crate::data_observability::js::js_trim;
use crate::data_observability::lineage::columns::compare_js;
use crate::data_observability::lineage::graph::{
    build_pipeline, build_table, read_pipeline_tables, Ordered, Pins, PipelineTables, TableDrawing,
};
use crate::data_observability::lineage::reader::{
    Direction, LineageReader, MAX_DATA_LINEAGE_EDGE_ROWS,
};
use crate::data_observability::lineage::types::{
    pipeline_node_id, table_node_id, LineageHighlight, NodeDetail, NodeKind, TableLineage,
    DEFAULT_DATA_LINEAGE_DEPTH, DEFAULT_DATA_PIPELINE_LINEAGE_DEPTH, MAX_DATA_LINEAGE_DEPTH,
};
use crate::data_observability::read_scope::{db, query, row, table};
use crate::security_event_alerting::{unresolved_state_ids, SecurityRecordKind};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::record_privacy::{service_narrowing, ServiceRequest, ALERT};
use ou_db_pg::{CountBy, DbError, FindBy, InteractionProps, PgService};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most alerts it caused that the drawing looks for ways to.
pub const MAX_DATA_ALERT_LINEAGE_CONSEQUENCES: usize = 50;
/// The most tables a search for the ways reads before it stops.
pub const MAX_DATA_ALERT_WAY_TABLES: usize = 2_000;

/// One data alert, as its lineage reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertRow {
    /// The alert.
    pub alert_id: Uuid,
    /// The table it is about.
    pub data_asset_id: Option<Uuid>,
    /// The pipeline it is about.
    pub data_pipeline_id: Option<Uuid>,
    /// The database it is about.
    pub data_store_id: Option<Uuid>,
    /// The alert it is a consequence of.
    pub cause_alert_id: Option<Uuid>,
}

/// Where a data alert's lineage reads its alerts: the database as its reader may see it, or a
/// test's (`DataAlertRowReader`).
#[async_trait]
pub trait AlertRowReader: Send + Sync {
    /// The alert's own row; none when it is no data alert, or its reader may not see it or the
    /// alert it is a consequence of.
    async fn read_alert(&self, alert_id: Uuid) -> Result<Option<AlertRow>, DbError>;
    /// What an alert its reader may see is about.
    async fn read_subject(&self, alert_id: Uuid) -> Result<Option<AlertRow>, DbError>;
    /// The alerts it caused that its reader may see, the first ones, and how many there are.
    async fn read_consequences(
        &self,
        alert_id: Uuid,
        limit: usize,
    ) -> Result<(Vec<AlertRow>, usize), DbError>;
    /// The column the check behind the alert reads: none for an alert from no check, or from a
    /// check on the whole table.
    async fn read_check_column(&self, alert_id: Uuid) -> Result<Option<String>, DbError>;
}

/// Where a way ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WayEnd {
    /// At a table: the cause's, or a consequence's.
    Table,
    /// At a pipeline that writes the last table from outside: drawn as a card.
    Writer,
    /// At a pipeline that moves data along the arrows into (or out of) the last table.
    Arrow,
}

/// The fewest steps from the drawing's own card to a table or pipeline (`DataLineageWay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way {
    /// The tables along it in order, the first a step from the drawing's own card.
    pub data_asset_ids: Vec<Uuid>,
    /// Where it ends.
    pub end: WayEnd,
    /// A pipeline's way: the pipeline.
    pub data_pipeline_id: Option<Uuid>,
    /// An arrow's: the table at its other end, drawn so one arrow is.
    pub via_data_asset_id: Option<Uuid>,
}

impl Way {
    fn steps(&self) -> usize {
        self.data_asset_ids.len() + usize::from(self.via_data_asset_id.is_some())
    }
}

/// The tables and pipelines ways are sought to, one way.
#[derive(Debug, Clone, Default)]
pub struct WayTargets {
    /// Tables.
    pub data_asset_ids: HashSet<Uuid>,
    /// Pipelines.
    pub data_pipeline_ids: HashSet<Uuid>,
}

/// A data alert's lineage, as its route answers (`DataAlertLineageAnswer`).
#[derive(Debug, Clone, PartialEq)]
pub struct AlertLineageAnswer {
    /// None for an alert about a whole database.
    pub lineage: Option<TableLineage>,
    /// A consequence of an alert upstream.
    pub has_cause: bool,
    /// Whether the way to that alert is drawn.
    pub is_cause_drawn: bool,
    /// The alerts it caused.
    pub consequence_count: usize,
    /// How many of them the drawing reaches.
    pub drawn_consequence_count: usize,
    /// The column its check reads.
    pub column: Option<String>,
    /// Whether the alert itself was open when its drawing was read.
    pub is_alert_open: Option<bool>,
    /// With a column: the columns of the table drawn, in its own order.
    pub column_order: Option<Vec<String>>,
}

impl AlertLineageAnswer {
    /// The answer as its route hands it back.
    pub fn to_json(&self) -> Value {
        let mut answer = json!({
            "lineage": self.lineage.as_ref().map(TableLineage::to_json),
            "hasCause": self.has_cause,
            "isCauseDrawn": self.is_cause_drawn,
            "consequenceCount": self.consequence_count,
            "drawnConsequenceCount": self.drawn_consequence_count,
            "column": self.column,
        });
        if let Some(fields) = answer.as_object_mut() {
            if let Some(is_open) = self.is_alert_open {
                fields.insert("isAlertOpen".to_string(), json!(is_open));
            }
            if let Some(order) = &self.column_order {
                fields.insert("columnOrder".to_string(), json!(order));
            }
        }
        answer
    }

    /// Whether the drawing's own card is a table's that counts open alerts.
    fn counts_own_table_alerts(&self) -> bool {
        self.lineage.as_ref().is_some_and(|lineage| {
            lineage.node(&lineage.focus_node_id).is_some_and(|own| {
                own.kind == NodeKind::Table
                    && matches!(own.detail, NodeDetail::Table { open_alert_count, .. } if open_alert_count > 0)
            })
        })
    }
}

/// A way's key: the card where it ends.
fn target_key_of(row: &AlertRow) -> Option<String> {
    row.data_asset_id
        .map(|id| table_node_id(&id.to_string()))
        .or_else(|| {
            row.data_pipeline_id
                .map(|id| pipeline_node_id(&id.to_string()))
        })
}

/// The fewest steps from the tables a drawing sets out from to each table and pipeline sought,
/// one way, as far as a cause is ever looked for (`findWays`): a step at a time through the
/// lineage edges, every table met once. A pipeline is met on an edge it moves data along - the
/// way ends on that arrow - or, upstream, writing a table from outside: the way ends on its card.
/// Stops once every one is met, or past the most tables.
pub async fn find_ways(
    reader: &dyn LineageReader,
    direction: Direction,
    start: &[Uuid],
    start_step: i64,
    targets: &WayTargets,
) -> Result<Vec<(String, Way)>, DbError> {
    let mut ways: Vec<(String, Way)> = Vec::new();
    let wanted = targets.data_asset_ids.len() + targets.data_pipeline_ids.len();
    if wanted == 0 || start.is_empty() {
        return Ok(ways);
    }
    let is_upstream = direction == Direction::Upstream;
    // Each table met, and the table a step nearer it was met from: none for where the ways set
    // out.
    let mut previous: HashMap<Uuid, Option<Uuid>> = HashMap::new();
    let way_to = |previous: &HashMap<Uuid, Option<Uuid>>, id: Uuid| -> Vec<Uuid> {
        let mut tables = vec![id];
        let mut at = previous.get(&id).copied().flatten();
        while let Some(table) = at {
            tables.push(table);
            at = previous.get(&table).copied().flatten();
        }
        tables.reverse();
        // The table itself is the drawing's own card, not a step along the way.
        if start_step == 0 {
            tables.remove(0);
        }
        tables
    };
    let has = |ways: &[(String, Way)], key: &str| ways.iter().any(|(kept, _)| kept == key);
    for id in start {
        previous.insert(*id, None);
        let key = table_node_id(&id.to_string());
        if start_step > 0 && targets.data_asset_ids.contains(id) && !has(&ways, &key) {
            ways.push((
                key,
                Way {
                    data_asset_ids: vec![*id],
                    end: WayEnd::Table,
                    data_pipeline_id: None,
                    via_data_asset_id: None,
                },
            ));
        }
    }
    let mut pipelines: Vec<Uuid> = targets.data_pipeline_ids.iter().copied().collect();
    pipelines.sort();
    let mut frontier: Vec<Uuid> = start.to_vec();
    let mut step = start_step;
    while !frontier.is_empty()
        && step < MAX_DATA_LINEAGE_DEPTH
        && ways.len() < wanted
        && previous.len() < MAX_DATA_ALERT_WAY_TABLES
    {
        let in_frontier: HashSet<Uuid> = frontier.iter().copied().collect();
        let rows = reader
            .read_edges(direction, &frontier, MAX_DATA_LINEAGE_EDGE_ROWS)
            .await?;
        let mut next = Vec::new();
        // By pipeline sought: an arrow it moves data along, else a table it writes from outside.
        let mut arrows: HashMap<Uuid, (Uuid, Uuid)> = HashMap::new();
        let mut writers: HashMap<Uuid, Uuid> = HashMap::new();
        for row in rows {
            let (near, far) = if is_upstream {
                (
                    Some(row.downstream_data_asset_id),
                    row.upstream_data_asset_id,
                )
            } else {
                (
                    row.upstream_data_asset_id,
                    Some(row.downstream_data_asset_id),
                )
            };
            let Some(near) = near.filter(|near| in_frontier.contains(near)) else {
                continue;
            };
            if let Some(pipeline) = row
                .data_pipeline_id
                .filter(|pipeline| targets.data_pipeline_ids.contains(pipeline))
            {
                match far {
                    Some(far) if far != near => {
                        arrows.entry(pipeline).or_insert((near, far));
                    }
                    None => {
                        writers.entry(pipeline).or_insert(near);
                    }
                    Some(_) => {}
                }
            }
            let Some(far) = far.filter(|far| *far != near && !previous.contains_key(far)) else {
                continue;
            };
            previous.insert(far, Some(near));
            next.push(far);
            let key = table_node_id(&far.to_string());
            if targets.data_asset_ids.contains(&far) && !has(&ways, &key) {
                let tables = way_to(&previous, far);
                ways.push((
                    key,
                    Way {
                        data_asset_ids: tables,
                        end: WayEnd::Table,
                        data_pipeline_id: None,
                        via_data_asset_id: None,
                    },
                ));
            }
        }
        for pipeline in &pipelines {
            let key = pipeline_node_id(&pipeline.to_string());
            if has(&ways, &key) {
                continue;
            }
            if let Some((near, far)) = arrows.get(pipeline) {
                let tables = way_to(&previous, *near);
                ways.push((
                    key,
                    Way {
                        data_asset_ids: tables,
                        end: WayEnd::Arrow,
                        data_pipeline_id: Some(*pipeline),
                        via_data_asset_id: Some(*far),
                    },
                ));
                continue;
            }
            if let Some(written) = writers.get(pipeline) {
                let tables = way_to(&previous, *written);
                ways.push((
                    key,
                    Way {
                        data_asset_ids: tables,
                        end: WayEnd::Writer,
                        data_pipeline_id: Some(*pipeline),
                        via_data_asset_id: None,
                    },
                ));
            }
        }
        frontier = next;
        step += 1;
    }
    Ok(ways)
}

/// A way sought, and which way it goes.
struct Sought {
    key: String,
    way: Way,
    is_upstream: bool,
    is_cause: bool,
}

/// What a drawing picked out, and which ways it drew whole.
struct Picked {
    highlight: Option<LineageHighlight>,
    causes: HashSet<String>,
    consequences: HashSet<String>,
}

fn sorted(set: HashSet<String>) -> Vec<String> {
    let mut items: Vec<String> = set.into_iter().collect();
    items.sort_by(|a, b| compare_js(a, b));
    items
}

/// What the drawing picks out (`highlight`): each way whose every card and arrow it drew, with
/// where it ends. A way it could not hold whole is left out: half a way leads nowhere.
fn highlight(lineage: &TableLineage, sought: &[Sought]) -> Picked {
    let drawn: HashSet<&str> = lineage.nodes.iter().map(|node| node.id.as_str()).collect();
    let arrow_by_ends: HashMap<String, &crate::data_observability::lineage::types::LineageEdge> =
        lineage
            .edges
            .iter()
            .map(|edge| (format!("{}>{}", edge.source, edge.target), edge))
            .collect();
    let mut node_ids: Vec<String> = vec![lineage.focus_node_id.clone()];
    let mut edge_ids: HashSet<String> = HashSet::new();
    let mut cause_nodes: HashSet<String> = HashSet::new();
    let mut consequence_nodes: HashSet<String> = HashSet::new();
    let mut pipelines: HashSet<String> = HashSet::new();
    let mut cause_pipelines: HashSet<String> = HashSet::new();
    let mut consequence_pipelines: HashSet<String> = HashSet::new();
    let mut causes: HashSet<String> = HashSet::new();
    let mut consequences: HashSet<String> = HashSet::new();
    for entry in sought {
        let mut cards: Vec<String> = vec![lineage.focus_node_id.clone()];
        cards.extend(
            entry
                .way
                .data_asset_ids
                .iter()
                .map(|id| table_node_id(&id.to_string())),
        );
        let mut arrows: Vec<String> = Vec::new();
        let is_whole = cards.windows(2).all(|pair| {
            let (near, far) = (&pair[0], &pair[1]);
            let ends = if entry.is_upstream {
                format!("{far}>{near}")
            } else {
                format!("{near}>{far}")
            };
            match arrow_by_ends.get(&ends) {
                Some(arrow) if drawn.contains(far.as_str()) => {
                    arrows.push(arrow.id.clone());
                    true
                }
                _ => false,
            }
        });
        if !is_whole {
            continue;
        }
        let last = cards.last().cloned().unwrap_or_default();
        let mut end: Option<String> = None;
        // An arrow's way: the table at each picked-out arrow's other end.
        let mut arrow_ends: Vec<String> = Vec::new();
        let pipeline = entry
            .way
            .data_pipeline_id
            .map(|id| id.to_string())
            .unwrap_or_default();
        match entry.way.end {
            WayEnd::Table => end = Some(last.clone()),
            WayEnd::Writer => {
                let card = pipeline_node_id(&pipeline);
                let Some(arrow) = arrow_by_ends
                    .get(&format!("{card}>{last}"))
                    .filter(|_| drawn.contains(card.as_str()))
                else {
                    continue;
                };
                arrows.push(arrow.id.clone());
                end = Some(card);
            }
            WayEnd::Arrow => {
                // Every drawn arrow into (or out of) the last table that the pipeline moves data
                // along.
                let carrying: Vec<_> = lineage
                    .edges
                    .iter()
                    .filter(|edge| {
                        let touches = if entry.is_upstream {
                            edge.target == last
                        } else {
                            edge.source == last
                        };
                        touches
                            && edge
                                .pipelines
                                .iter()
                                .any(|moving| moving.data_pipeline_id == pipeline)
                    })
                    .collect();
                if carrying.is_empty() {
                    continue;
                }
                for edge in carrying {
                    arrows.push(edge.id.clone());
                    arrow_ends.push(if entry.is_upstream {
                        edge.source.clone()
                    } else {
                        edge.target.clone()
                    });
                }
                pipelines.insert(pipeline.clone());
                // The cause's pipeline: its arrows say Cause; an alert it caused's say
                // Consequence.
                if entry.is_cause {
                    cause_pipelines.insert(pipeline.clone());
                } else {
                    consequence_pipelines.insert(pipeline.clone());
                }
            }
        }
        for card in cards.iter().chain(end.iter()).chain(arrow_ends.iter()) {
            if !node_ids.contains(card) {
                node_ids.push(card.clone());
            }
        }
        if let Some(end) = end {
            if entry.is_cause {
                cause_nodes.insert(end);
            } else {
                consequence_nodes.insert(end);
            }
        }
        edge_ids.extend(arrows);
        if entry.is_cause {
            causes.insert(entry.key.clone());
        } else {
            consequences.insert(entry.key.clone());
        }
    }
    if causes.is_empty() && consequences.is_empty() {
        return Picked {
            highlight: None,
            causes,
            consequences,
        };
    }
    Picked {
        highlight: Some(LineageHighlight {
            node_ids,
            edge_ids: sorted(edge_ids),
            cause_node_ids: sorted(cause_nodes),
            consequence_node_ids: sorted(consequence_nodes),
            data_pipeline_ids: sorted(pipelines),
            cause_data_pipeline_ids: sorted(cause_pipelines),
            consequence_data_pipeline_ids: sorted(consequence_pipelines),
        }),
        causes,
        consequences,
    }
}

/// The answer, from any readers (`DataAlertLineageReader.build`): none when the alert is no data
/// alert of the project's that its reader may see.
pub async fn build_alert_lineage(
    alerts: &dyn AlertRowReader,
    reader: &dyn LineageReader,
    alert_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<AlertLineageAnswer>, DbError> {
    let Some(own) = alerts.read_alert(alert_id).await? else {
        return Ok(None);
    };
    let (consequences, total) = alerts
        .read_consequences(alert_id, MAX_DATA_ALERT_LINEAGE_CONSEQUENCES)
        .await?;
    let mut answer = AlertLineageAnswer {
        lineage: None,
        has_cause: own.cause_alert_id.is_some(),
        is_cause_drawn: false,
        consequence_count: total,
        drawn_consequence_count: 0,
        column: None,
        is_alert_open: None,
        column_order: None,
    };
    // An alert about a whole database: no table or pipeline to draw.
    let focus_table = own.data_asset_id;
    let focus_pipeline = own.data_pipeline_id.filter(|_| focus_table.is_none());
    let focus_key = match (focus_table, focus_pipeline) {
        (Some(table), _) => table_node_id(&table.to_string()),
        (None, Some(pipeline)) => pipeline_node_id(&pipeline.to_string()),
        (None, None) => return Ok(Some(answer)),
    };
    // A check on one column of its table: the drawing carries its arrows' columns, to follow that
    // one.
    let column = if focus_table.is_some() {
        alerts.read_check_column(alert_id).await?
    } else {
        None
    };
    // Read only when it was the alert's cause: its reader may see it, so may see what it is about.
    let cause = match own.cause_alert_id {
        Some(cause) => alerts.read_subject(cause).await?,
        None => None,
    };
    let cause_key = cause.as_ref().and_then(target_key_of);
    let mut upstream_targets = WayTargets::default();
    let mut downstream_targets = WayTargets::default();
    let add_target = |targets: &mut WayTargets, row: &AlertRow| {
        if target_key_of(row).as_deref() == Some(focus_key.as_str()) {
            return;
        }
        if let Some(table) = row.data_asset_id {
            targets.data_asset_ids.insert(table);
        } else if let Some(pipeline) = row.data_pipeline_id {
            targets.data_pipeline_ids.insert(pipeline);
        }
    };
    if let Some(cause) = &cause {
        add_target(&mut upstream_targets, cause);
    }
    for row in &consequences {
        add_target(&mut downstream_targets, row);
    }
    // Where the ways set out from: the table itself, or the tables the pipeline reads and writes.
    let any_target = !upstream_targets.data_asset_ids.is_empty()
        || !upstream_targets.data_pipeline_ids.is_empty()
        || !downstream_targets.data_asset_ids.is_empty()
        || !downstream_targets.data_pipeline_ids.is_empty();
    let pipeline_tables: Option<PipelineTables> = match focus_pipeline {
        Some(pipeline) if any_target => Some(read_pipeline_tables(reader, pipeline).await?),
        _ => None,
    };
    let start_of = |is_upstream: bool| -> (Vec<Uuid>, i64) {
        if let Some(table) = focus_table {
            return (vec![table], 0);
        }
        let tables: Option<&Ordered<Uuid, Option<DateTime<Utc>>>> =
            pipeline_tables.as_ref().map(|tables| {
                if is_upstream {
                    &tables.read
                } else {
                    &tables.written
                }
            });
        (
            tables
                .map(|tables| tables.keys().copied().collect())
                .unwrap_or_default(),
            1,
        )
    };
    let (up_start, up_step) = start_of(true);
    let upstream_ways = find_ways(
        reader,
        Direction::Upstream,
        &up_start,
        up_step,
        &upstream_targets,
    )
    .await?;
    let (down_start, down_step) = start_of(false);
    let downstream_ways = find_ways(
        reader,
        Direction::Downstream,
        &down_start,
        down_step,
        &downstream_targets,
    )
    .await?;
    let mut sought: Vec<Sought> = Vec::new();
    for (key, way) in upstream_ways {
        sought.push(Sought {
            key,
            way,
            is_upstream: true,
            is_cause: true,
        });
    }
    for (key, way) in downstream_ways {
        sought.push(Sought {
            key,
            way,
            is_upstream: false,
            is_cause: false,
        });
    }
    let default_depth = if focus_table.is_some() {
        DEFAULT_DATA_LINEAGE_DEPTH
    } else {
        DEFAULT_DATA_PIPELINE_LINEAGE_DEPTH
    };
    let (mut upstream_depth, mut downstream_depth) = (default_depth, default_depth);
    let mut pins = Pins::default();
    for entry in &sought {
        let steps = i64::try_from(entry.way.steps())
            .unwrap_or(i64::MAX)
            .min(MAX_DATA_LINEAGE_DEPTH);
        if entry.is_upstream {
            upstream_depth = upstream_depth.max(steps);
        } else {
            downstream_depth = downstream_depth.max(steps);
        }
        pins.data_asset_ids
            .extend(entry.way.data_asset_ids.iter().copied());
        pins.data_asset_ids.extend(entry.way.via_data_asset_id);
        if entry.way.end == WayEnd::Writer {
            pins.data_pipeline_ids.extend(entry.way.data_pipeline_id);
        }
    }
    let asked = TableDrawing {
        depth: default_depth,
        upstream_depth: Some(upstream_depth),
        downstream_depth: Some(downstream_depth),
        pins,
        // Capped as a table's drawing is: the arrows nearest the table first.
        with_columns: column.is_some() && focus_table.is_some(),
    };
    let lineage = match (focus_table, focus_pipeline) {
        (Some(table), _) => build_table(reader, table, &asked, now).await?,
        (None, Some(pipeline)) => {
            // Read once: the ways set out from them.
            let drawing = TableDrawing {
                with_columns: false,
                ..asked
            };
            build_pipeline(reader, pipeline, &drawing, pipeline_tables, now).await?
        }
        (None, None) => None,
    };
    let Some(mut lineage) = lineage else {
        return Ok(Some(answer));
    };
    let picked = highlight(&lineage, &sought);
    lineage.highlight = picked.highlight;
    answer.lineage = Some(lineage);
    answer.column = column.clone();
    // The table's own order of its columns, for the picker to offer the check's first.
    if let (Some(_), Some(table)) = (&column, focus_table) {
        if reader.reads_column_order() {
            let order = reader.read_column_order(table).await?;
            if !order.is_empty() {
                answer.column_order = Some(order);
            }
        }
    }
    answer.is_cause_drawn = cause_key.is_some_and(|key| picked.causes.contains(&key));
    answer.drawn_consequence_count = consequences
        .iter()
        .filter(|row| target_key_of(row).is_some_and(|key| picked.consequences.contains(&key)))
        .count();
    Ok(Some(answer))
}

/// The project's own data alerts, as `reader` may see them (`getDatabaseAlertReader`): their own
/// clause on every read; for nobody in particular, or a read as root, the alerts that are not
/// private.
#[derive(Debug)]
pub struct PgAlertRows<'a> {
    /// Reads the data alerts with their privacy.
    pub service: &'a PgService,
    /// Reads the checks and alerts behind them.
    pub pool: &'a PgPool,
    /// The project.
    pub project_id: Uuid,
    /// Who reads.
    pub reader: &'a InteractionProps,
}

impl PgAlertRows<'_> {
    fn privacy_reader(&self) -> InteractionProps {
        if self.reader.is_root {
            InteractionProps::public()
        } else {
            self.reader.clone()
        }
    }

    async fn rows(
        &self,
        conditions: serde_json::Map<String, Value>,
        narrowed_by: Vec<ou_db_pg::ScopePredicate>,
        limit: u32,
    ) -> Result<Vec<AlertRow>, DbError> {
        let mut conditions = conditions;
        conditions.insert("projectId".to_string(), json!(self.project_id.to_string()));
        let mut find = FindBy::new(conditions, InteractionProps::root());
        find.select = Some(query([
            ("alertId", json!(true)),
            ("dataAssetId", json!(true)),
            ("dataPipelineId", json!(true)),
            ("dataStoreId", json!(true)),
            ("causeAlertId", json!(true)),
        ]));
        find.sort = Some(query([("createdAt", json!("ASC"))]));
        find.limit = limit;
        find.narrowed_by = narrowed_by;
        let found = self.service.find_with(table("DataAlert")?, find).await?;
        Ok(found
            .rows
            .iter()
            .filter_map(|found| {
                Some(AlertRow {
                    alert_id: row::id(found, "alertId")?,
                    data_asset_id: row::id(found, "dataAssetId"),
                    data_pipeline_id: row::id(found, "dataPipelineId"),
                    data_store_id: row::id(found, "dataStoreId"),
                    cause_alert_id: row::id(found, "causeAlertId"),
                })
            })
            .collect())
    }
}

#[async_trait]
impl AlertRowReader for PgAlertRows<'_> {
    async fn read_alert(&self, alert_id: Uuid) -> Result<Option<AlertRow>, DbError> {
        // The alert and, when it has one, its cause: both theirs to see.
        let narrowed = service_narrowing("DataAlert", &self.privacy_reader(), ServiceRequest::Find);
        let rows = self
            .rows(
                query([("alertId", json!(alert_id.to_string()))]),
                narrowed,
                1,
            )
            .await?;
        Ok(rows.into_iter().next())
    }

    async fn read_subject(&self, alert_id: Uuid) -> Result<Option<AlertRow>, DbError> {
        let narrowed = ALERT
            .related_filter("alertId", &self.privacy_reader())
            .into_iter()
            .collect();
        let rows = self
            .rows(
                query([("alertId", json!(alert_id.to_string()))]),
                narrowed,
                1,
            )
            .await?;
        Ok(rows.into_iter().next())
    }

    async fn read_consequences(
        &self,
        alert_id: Uuid,
        limit: usize,
    ) -> Result<(Vec<AlertRow>, usize), DbError> {
        let narrowed = service_narrowing("DataAlert", &self.privacy_reader(), ServiceRequest::Find);
        let limit = u32::try_from(limit).unwrap_or(u32::MAX);
        let rows = self
            .rows(
                query([("causeAlertId", json!(alert_id.to_string()))]),
                narrowed.clone(),
                limit,
            )
            .await?;
        if rows.len() < limit as usize {
            let total = rows.len();
            return Ok((rows, total));
        }
        // As many as there are: past the first ones, only counted.
        let mut count = CountBy::new(
            query([
                ("projectId", json!(self.project_id.to_string())),
                ("causeAlertId", json!(alert_id.to_string())),
            ]),
            InteractionProps::root(),
        );
        count.narrowed_by = narrowed;
        let total = self
            .service
            .count_with(table("DataAlert")?, count, None, false)
            .await?;
        Ok((rows, usize::try_from(total.count).unwrap_or(usize::MAX)))
    }

    async fn read_check_column(&self, alert_id: Uuid) -> Result<Option<String>, DbError> {
        let check: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT c."checkType", c."columnName" FROM "Alert" a
               INNER JOIN "DataCheck" c ON c."monitorId" = a."monitorId" AND c."projectId" = a."projectId"
                 AND c."deletedAt" IS NULL
               WHERE a."projectId" = $1 AND a."_id" = $2 AND a."deletedAt" IS NULL
               ORDER BY c."createdAt" ASC LIMIT 1"#,
        )
        .bind(self.project_id)
        .bind(alert_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        Ok(check.and_then(|(check_type, column)| {
            let column = js_trim(column.as_deref().unwrap_or_default()).to_string();
            let check_type = check_type.unwrap_or_default();
            (!column.is_empty() && (is_column_check_type(&check_type) || check_type == "dbt Test"))
                .then_some(column)
        }))
    }
}

/// Whether the alert is in a state that is not resolved (`readIsAlertOpen`): none when the alert is
/// not there to say. Read as OneUptime: asked only of an alert its reader was found to see.
pub async fn read_is_alert_open(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Option<bool>, DbError> {
    let found: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "currentAlertStateId" FROM "Alert"
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(state) = found else {
        return Ok(None);
    };
    let Some(state) = state else {
        return Ok(Some(false));
    };
    let unresolved = unresolved_state_ids(service, SecurityRecordKind::Alert, project_id)
        .await
        .map_err(DbError::Database)?;
    Ok(Some(unresolved.contains(&state.to_string())))
}

/// The alert's lineage, for its reader (`DataAlertLineageReader.read`).
pub async fn read_alert_lineage(
    desk: &crate::data_observability::lineage::LineageDesk<'_>,
    alert_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<AlertLineageAnswer>, DbError> {
    let alerts = PgAlertRows {
        service: desk.service,
        pool: desk.pool,
        project_id: desk.scope.project_id,
        reader: desk.scope.reader(),
    };
    let base = desk.base();
    let answer = if desk.scope.is_whole_project() {
        build_alert_lineage(&alerts, &base, alert_id, now).await?
    } else {
        // Only the tables and pipelines its reader may read: an alert whose own table they may
        // not read draws nothing, and no way to a cause or a consequence goes through one.
        let readable = desk.readable();
        let scoped =
            crate::data_observability::lineage::readable::ScopedReader::new(&base, &readable);
        build_alert_lineage(&alerts, &scoped, alert_id, now).await?
    };
    let Some(mut answer) = answer else {
        return Ok(None);
    };
    // The alert's own card counts the open alerts on its table - the alert itself among them
    // while it is open. Whether it is open goes with the drawing, asked only when that card counts
    // any.
    if answer.counts_own_table_alerts() {
        let is_open =
            read_is_alert_open(desk.service, desk.pool, desk.scope.project_id, alert_id).await?;
        if let Some(is_open) = is_open {
            answer.is_alert_open = Some(is_open);
        }
    }
    Ok(Some(answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::lineage::memory::{hours_ago, now, p, t, uuid, MemoryGraph};
    use parking_lot::Mutex;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn a(index: u32) -> Uuid {
        uuid(4, index)
    }

    fn tn(index: u32) -> String {
        table_node_id(&t(index).to_string())
    }

    fn pn(index: u32) -> String {
        pipeline_node_id(&p(index).to_string())
    }

    /// Data alerts in memory, some the reader may not see, every read written down.
    #[derive(Default)]
    struct MemoryAlerts {
        rows: Vec<AlertRow>,
        hidden: HashSet<Uuid>,
        columns: HashMap<Uuid, String>,
        reads: Mutex<Vec<String>>,
    }

    impl MemoryAlerts {
        fn on_table(&mut self, id: Uuid, table: u32, cause: Option<Uuid>) {
            self.rows.push(AlertRow {
                alert_id: id,
                data_asset_id: Some(t(table)),
                data_pipeline_id: None,
                data_store_id: Some(uuid(5, 1)),
                cause_alert_id: cause,
            });
        }

        fn on_pipeline(&mut self, id: Uuid, pipeline: u32, cause: Option<Uuid>) {
            self.rows.push(AlertRow {
                alert_id: id,
                data_asset_id: None,
                data_pipeline_id: Some(p(pipeline)),
                data_store_id: None,
                cause_alert_id: cause,
            });
        }

        fn on_store(&mut self, id: Uuid, cause: Option<Uuid>) {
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
                .filter(|row| row.cause_alert_id == Some(alert_id) && self.is_seen(row.alert_id))
                .cloned()
                .collect();
            let total = rows.len();
            Ok((rows.into_iter().take(limit).collect(), total))
        }

        async fn read_check_column(&self, alert_id: Uuid) -> Result<Option<String>, DbError> {
            Ok(self.columns.get(&alert_id).cloned())
        }
    }

    async fn answer_for(
        graph: &MemoryGraph,
        alerts: &MemoryAlerts,
    ) -> Result<Option<AlertLineageAnswer>, DbError> {
        build_alert_lineage(alerts, graph, a(0), now()).await
    }

    fn highlight_of(answer: &AlertLineageAnswer) -> LineageHighlight {
        answer
            .lineage
            .as_ref()
            .and_then(|lineage| lineage.highlight.clone())
            .unwrap_or_default()
    }

    fn edge_id(answer: &AlertLineageAnswer, source: &str, target: &str) -> String {
        answer
            .lineage
            .as_ref()
            .and_then(|lineage| {
                lineage
                    .edges
                    .iter()
                    .find(|edge| edge.source == source && edge.target == target)
            })
            .map(|edge| edge.id.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn no_answer_for_an_alert_its_reader_may_not_see_or_whose_cause_they_may_not(
    ) -> TestResult {
        let mut graph = MemoryGraph::default();
        graph.table(t(0));
        let mut alerts = MemoryAlerts::default();
        assert_eq!(answer_for(&graph, &alerts).await?, None);
        alerts.on_table(a(1), 0, None);
        alerts.on_table(a(0), 0, Some(a(1)));
        alerts.hidden.insert(a(1));
        assert_eq!(answer_for(&graph, &alerts).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_about_a_whole_database_is_told_and_nothing_drawn() -> TestResult {
        let graph = MemoryGraph::default();
        let mut alerts = MemoryAlerts::default();
        alerts.on_store(a(1), None);
        alerts.on_store(a(0), Some(a(1)));
        alerts.on_store(a(2), Some(a(0)));
        let answer = answer_for(&graph, &alerts).await?.ok_or("no answer")?;
        assert_eq!(
            answer.to_json(),
            json!({
                "lineage": null,
                "hasCause": true,
                "isCauseDrawn": false,
                "consequenceCount": 1,
                "drawnConsequenceCount": 0,
                "column": null,
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_way_up_to_its_cause_is_picked_out_and_the_causes_card_marked() -> TestResult {
        let mut graph = MemoryGraph::default();
        for index in 0..4 {
            graph.table(t(index));
        }
        graph.feeds(t(2), t(1));
        graph.feeds(t(1), t(0));
        // Off the way: drawn, not picked out.
        graph.feeds(t(3), t(0));
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(1), 2, None);
        alerts.on_table(a(0), 0, Some(a(1)));
        let answer = answer_for(&graph, &alerts).await?.ok_or("no answer")?;
        assert!(answer.has_cause && answer.is_cause_drawn);
        let mut edges = vec![
            edge_id(&answer, &tn(1), &tn(0)),
            edge_id(&answer, &tn(2), &tn(1)),
        ];
        edges.sort();
        assert_eq!(
            highlight_of(&answer),
            LineageHighlight {
                node_ids: vec![tn(0), tn(1), tn(2)],
                edge_ids: edges,
                cause_node_ids: vec![tn(2)],
                ..LineageHighlight::default()
            }
        );
        let lineage = answer.lineage.as_ref().ok_or("no drawing")?;
        assert!(lineage.node(&tn(3)).is_some());
        assert_eq!(lineage.depth, DEFAULT_DATA_LINEAGE_DEPTH);
        assert_eq!(
            *alerts.reads.lock(),
            vec![
                format!("alert:{}", a(0)),
                format!("consequences:{}", a(0)),
                format!("subject:{}", a(1)),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_cause_further_up_than_usual_draws_that_side_as_far_as_it_is() -> TestResult {
        let mut graph = MemoryGraph::default();
        for index in 0..10 {
            graph.table(t(index));
        }
        for index in 1..=5 {
            graph.feeds(t(index), t(index - 1));
        }
        for (up, down) in [(0, 6), (6, 7), (7, 8), (8, 9)] {
            graph.feeds(t(up), t(down));
        }
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(1), 5, None);
        alerts.on_table(a(0), 0, Some(a(1)));
        let answer = answer_for(&graph, &alerts).await?.ok_or("no answer")?;
        assert!(answer.is_cause_drawn);
        let lineage = answer.lineage.as_ref().ok_or("no drawing")?;
        assert_eq!(lineage.depth, 5);
        assert_eq!(lineage.node(&tn(5)).map(|node| node.depth), Some(-5));
        assert_eq!(
            highlight_of(&answer).node_ids,
            (0..=5).map(tn).collect::<Vec<_>>()
        );
        // The other side keeps a drawing's usual steps.
        assert_eq!(lineage.node(&tn(8)).map(|node| node.depth), Some(3));
        assert!(lineage.node(&tn(9)).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn each_alert_it_caused_is_picked_out_and_one_its_reader_may_not_see_is_not_counted(
    ) -> TestResult {
        let mut graph = MemoryGraph::default();
        for index in 0..4 {
            graph.table(t(index));
        }
        graph.feeds(t(0), t(1));
        graph.feeds(t(1), t(2));
        graph.feeds(t(0), t(3));
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(0), 0, None);
        alerts.on_table(a(1), 2, Some(a(0)));
        alerts.on_table(a(2), 3, Some(a(0)));
        alerts.hidden.insert(a(2));
        let answer = answer_for(&graph, &alerts).await?.ok_or("no answer")?;
        assert_eq!(answer.consequence_count, 1);
        assert_eq!(answer.drawn_consequence_count, 1);
        let highlight = highlight_of(&answer);
        assert_eq!(highlight.node_ids, vec![tn(0), tn(1), tn(2)]);
        assert_eq!(highlight.consequence_node_ids, vec![tn(2)]);
        assert!(highlight.cause_node_ids.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_cause_on_a_pipeline_is_its_card_or_the_arrows_it_moves_data_along() -> TestResult {
        // Loading a table from outside: its card, and the arrow out of it.
        let mut graph = MemoryGraph::default();
        graph.table(t(0));
        graph.table(t(1));
        graph.feeds(t(1), t(0));
        graph.pipeline(p(1));
        graph.writes(p(1), t(1), hours_ago(1));
        let mut alerts = MemoryAlerts::default();
        alerts.on_pipeline(a(1), 1, None);
        alerts.on_table(a(0), 0, Some(a(1)));
        let answer = answer_for(&graph, &alerts).await?.ok_or("no answer")?;
        assert!(answer.is_cause_drawn);
        let highlight = highlight_of(&answer);
        assert_eq!(highlight.cause_node_ids, vec![pn(1)]);
        assert_eq!(highlight.node_ids, vec![tn(0), tn(1), pn(1)]);
        assert!(highlight
            .edge_ids
            .contains(&edge_id(&answer, &pn(1), &tn(1))));

        // Moving data into the table: every arrow it moves data along, named as the cause.
        let mut graph = MemoryGraph::default();
        graph.table(t(0));
        graph.table(t(1));
        graph.pipeline(p(1));
        graph.runs(p(1), &[t(1)], &[t(0)], hours_ago(1));
        let answer = answer_for(&graph, &alerts).await?.ok_or("no answer")?;
        assert!(answer.is_cause_drawn);
        let highlight = highlight_of(&answer);
        assert!(highlight.cause_node_ids.is_empty());
        assert_eq!(highlight.data_pipeline_ids, vec![p(1).to_string()]);
        assert_eq!(highlight.cause_data_pipeline_ids, vec![p(1).to_string()]);
        assert_eq!(highlight.edge_ids, vec![edge_id(&answer, &tn(1), &tn(0))]);
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_on_a_pipeline_draws_the_way_down_to_the_tables_it_left_late() -> TestResult {
        let mut graph = MemoryGraph::default();
        for index in 0..4 {
            graph.table(t(index));
        }
        graph.pipeline(p(1));
        graph.runs(p(1), &[t(0)], &[t(1)], hours_ago(1));
        graph.feeds(t(1), t(2));
        graph.feeds(t(2), t(3));
        let mut alerts = MemoryAlerts::default();
        alerts.on_pipeline(a(0), 1, None);
        alerts.on_table(a(1), 3, Some(a(0)));
        let answer = answer_for(&graph, &alerts).await?.ok_or("no answer")?;
        let lineage = answer.lineage.as_ref().ok_or("no drawing")?;
        assert_eq!(lineage.focus_node_id, pn(1));
        assert_eq!(lineage.node(&tn(3)).map(|node| node.depth), Some(3));
        assert_eq!(answer.drawn_consequence_count, 1);
        assert_eq!(
            highlight_of(&answer).node_ids,
            vec![pn(1), tn(1), tn(2), tn(3)]
        );
        // Its rows were read once: the ways set out from them.
        assert_eq!(graph.pipeline_edge_reads.lock().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_from_a_check_on_one_column_is_drawn_with_its_columns() -> TestResult {
        let mut graph = MemoryGraph::default();
        graph.table(t(0));
        graph.table(t(1));
        graph.feeds(t(1), t(0));
        graph.columns(t(1), t(0), &[("customer", "customer_id")], None);
        graph
            .column_orders
            .insert(t(0), vec!["id".to_string(), "customer_id".to_string()]);
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(0), 0, None);
        alerts.columns.insert(a(0), "customer_id".to_string());
        let answer = answer_for(&graph, &alerts).await?.ok_or("no answer")?;
        assert_eq!(answer.column.as_deref(), Some("customer_id"));
        assert_eq!(
            answer.column_order,
            Some(vec!["id".to_string(), "customer_id".to_string()])
        );
        let lineage = answer.lineage.as_ref().ok_or("no drawing")?;
        assert!(lineage
            .edges
            .iter()
            .any(|edge| edge.column_mappings.is_some()));
        Ok(())
    }
}
