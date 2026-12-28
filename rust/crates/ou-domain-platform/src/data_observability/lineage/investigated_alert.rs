//! The lineage of a data alert that is investigated, in words (Node's `describeDataAlertLineage`,
//! `DataAlertColumnLineage.ts` and `DataLineageColumnTrail.ts`, at `9d77202ce4e`): the tables
//! around its table or its pipeline, those with a problem first; where among them the alert it is
//! a consequence of is, and which tables the alerts it caused are on; and, for an alert from a
//! check on one column, where that column comes from and where it goes.
//!
//! The alert itself is given: whoever reads the investigation's report may see it, a private one
//! too. Every other alert is read as nobody in particular may see it, so a private one is neither
//! placed nor counted.

use crate::data_observability::js::js_trim;
use crate::data_observability::lineage::alert::{
    build_alert_lineage, AlertLineageAnswer, AlertRow, AlertRowReader, PgAlertRows,
};
use crate::data_observability::lineage::answer::{
    build_lineage_answer, clip, describe_lineage_sides, list_named_tables, name_of, name_tables,
    plural, read_answer_tables, steps_of, AnswerTable,
    DATA_LINEAGE_ANSWER_LIMITS_FOR_INVESTIGATION,
};
use crate::data_observability::lineage::columns::compare_js;
use crate::data_observability::lineage::readable::ScopedReader;
use crate::data_observability::lineage::types::{
    EdgeKind, EdgePipeline, LineageNode, NodeDetail, NodeKind, Side, TableLineage,
};
use crate::data_observability::lineage::LineageDesk;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

/// The most tables told on each way of a column; the rest are counted.
const MAX_COLUMN_TABLES_TOLD: usize = 5;
/// The most columns told of one table; the rest are counted.
const MAX_COLUMNS_TOLD_PER_TABLE: usize = 5;
/// The longest name of a column told.
const MAX_COLUMN_NAME_LENGTH: usize = 120;
/// The longest name of a table or a database told on a column's way.
const MAX_TABLE_NAME_LENGTH: usize = 200;

/// The lineage of the investigated alert `own`, in lines, as `desk`'s scope reads it; none for an
/// alert about a whole database.
pub(crate) async fn read_in_words(
    desk: &LineageDesk<'_>,
    own: AlertRow,
    now: DateTime<Utc>,
) -> Result<Vec<String>, DbError> {
    if own.data_asset_id.is_none() && own.data_pipeline_id.is_none() {
        return Ok(Vec::new());
    }
    let alert_id = own.alert_id;
    let others = PgAlertRows {
        service: desk.service,
        pool: desk.pool,
        project_id: desk.scope.project_id,
        reader: desk.scope.reader(),
    };
    let alerts = InvestigatedAlert { own, others };
    let base = desk.base();
    let answer = if desk.scope.is_whole_project() {
        build_alert_lineage(&alerts, &base, alert_id, now).await?
    } else {
        let readable = desk.readable();
        let scoped = ScopedReader::new(&base, &readable);
        build_alert_lineage(&alerts, &scoped, alert_id, now).await?
    };
    Ok(answer.map_or_else(Vec::new, |answer| in_words(&answer, now)))
}

/// The alerts that the lineage of the investigated alert is read with: its own row as it is
/// given, and the others.
struct InvestigatedAlert<R> {
    own: AlertRow,
    others: R,
}

#[async_trait]
impl<R: AlertRowReader> AlertRowReader for InvestigatedAlert<R> {
    async fn read_alert(&self, _alert_id: Uuid) -> Result<Option<AlertRow>, DbError> {
        Ok(Some(self.own.clone()))
    }

    async fn read_subject(&self, alert_id: Uuid) -> Result<Option<AlertRow>, DbError> {
        self.others.read_subject(alert_id).await
    }

    async fn read_consequences(
        &self,
        alert_id: Uuid,
        limit: usize,
    ) -> Result<(Vec<AlertRow>, usize), DbError> {
        self.others.read_consequences(alert_id, limit).await
    }

    /// A check that cannot be read leaves out the column alone: the lineage is told as that of a
    /// check on the whole table.
    async fn read_check_column(&self, alert_id: Uuid) -> Result<Option<String>, DbError> {
        let column = self.others.read_check_column(alert_id).await;
        Ok(column.unwrap_or_else(|error| {
            tracing::error!(
                %alert_id,
                "AI: could not read the column that the check of a data alert reads; investigating it without: {error}"
            );
            None
        }))
    }
}

fn in_words(answer: &AlertLineageAnswer, now: DateTime<Utc>) -> Vec<String> {
    let mut lines = describe_lineage(answer, now);
    lines.extend(describe_column(answer));
    lines
}

/// The lineage around the alert's table or pipeline, and where in it the alert it is a consequence
/// of and the alerts it caused are (`describeDataAlertLineage`).
fn describe_lineage(alert: &AlertLineageAnswer, now: DateTime<Utc>) -> Vec<String> {
    let Some(lineage) = &alert.lineage else {
        return Vec::new();
    };
    let answer = build_lineage_answer(lineage, DATA_LINEAGE_ANSWER_LIMITS_FOR_INVESTIGATION);
    let what = if answer.data_asset_id.is_some() {
        "Its lineage (the tables it is built from, and the tables built from it)"
    } else {
        "The pipeline's lineage (the tables it reads, and the tables it writes and what is built from them)"
    };
    let depth = usize::try_from(answer.depth).unwrap_or_default();
    let mut lines = vec![format!(
        "- {what}, {} each way:",
        plural(depth, "step", "steps")
    )];
    let sides = describe_lineage_sides(&answer, now);
    lines.extend(sides.iter().map(|line| format!("  {line}")));

    let places = Places::of(lineage, answer.database.as_deref());
    let cause = places.of_the_cause();
    if alert.is_cause_drawn && !cause.is_empty() {
        lines.push(format!(
            "- The alert this one is a consequence of is on {}: start there.",
            cause.join("; ")
        ));
    }
    if alert.consequence_count > 0 {
        let consequences = places.of_the_consequences();
        let mut line = format!(
            "- {} raised as a consequence of this one",
            plural(alert.consequence_count, "alert was", "alerts were")
        );
        if !consequences.is_empty() {
            line.push_str(", on: ");
            line.push_str(&consequences.join("; "));
        }
        if alert.drawn_consequence_count < alert.consequence_count {
            line.push_str(if consequences.is_empty() {
                ","
            } else {
                ". The rest are"
            });
            line.push_str(" further down than this lineage reaches");
        }
        line.push('.');
        lines.push(line);
    }
    lines
}

/// Where the cards and arrows that a drawing picks out are.
struct Places<'a> {
    lineage: &'a TableLineage,
    cards: HashMap<&'a str, &'a LineageNode>,
    /// Every table drawn, whether the lineage's words name it or count it: a cause or a
    /// consequence is placed wherever it is.
    tables: HashMap<String, AnswerTable>,
    /// The database of the alert's own table: a table of another is named with it.
    database: Option<&'a str>,
}

impl<'a> Places<'a> {
    fn of(lineage: &'a TableLineage, database: Option<&'a str>) -> Self {
        Self {
            lineage,
            cards: cards_of(lineage),
            tables: read_answer_tables(lineage),
            database,
        }
    }

    /// Where the alert it is a consequence of is.
    fn of_the_cause(&self) -> Vec<String> {
        let Some(highlight) = &self.lineage.highlight else {
            return Vec::new();
        };
        let mut places = self.on_cards(&highlight.cause_node_ids);
        places.extend(self.on_arrows(&highlight.cause_data_pipeline_ids, true));
        places
    }

    /// Where the alerts it caused are: those on tables first.
    fn of_the_consequences(&self) -> Vec<String> {
        let Some(highlight) = &self.lineage.highlight else {
            return Vec::new();
        };
        let mut places = self.on_cards(&highlight.consequence_node_ids);
        places.extend(self.on_arrows(&highlight.consequence_data_pipeline_ids, false));
        places
    }

    /// Each table with its steps and the tables between, and each pipeline drawn as a card with
    /// the tables it loads.
    fn on_cards(&self, ids: &[String]) -> Vec<String> {
        let place = |id: &String| {
            let card = self.cards.get(id.as_str())?;
            if card.kind == NodeKind::Pipeline {
                let loads: Vec<&str> = self
                    .lineage
                    .edges
                    .iter()
                    .filter(|edge| edge.kind == EdgeKind::Writes && edge.source == card.id)
                    .map(|edge| edge.target.as_str())
                    .collect();
                return Some(self.pipeline(&card.name, "loads", &loads));
            }
            let table = self.tables.get(id)?;
            let mut where_it_is = format!(
                "{}, {}",
                name_of(table, self.database),
                steps_of(table, card.side == Side::Upstream)
            );
            if !table.through.is_empty() {
                where_it_is.push_str(", through ");
                where_it_is.push_str(&table.through.join(", then "));
            }
            Some(where_it_is)
        };
        ids.iter().filter_map(place).collect()
    }

    /// Those of `ids` that move data between two tables, so they are picked out on their arrows
    /// and not as cards: each with the tables it builds along them - up, into the alert's own
    /// table or one that it is built from; down, into one built from it.
    fn on_arrows(&self, ids: &[String], is_upstream: bool) -> Vec<String> {
        let Some(highlight) = &self.lineage.highlight else {
            return Vec::new();
        };
        let mut built: Vec<(&EdgePipeline, Vec<&str>)> = Vec::new();
        for edge in &self.lineage.edges {
            let Some(target) = self.cards.get(edge.target.as_str()) else {
                continue;
            };
            let leads_up = target.side != Side::Downstream;
            if leads_up != is_upstream || !highlight.edge_ids.contains(&edge.id) {
                continue;
            }
            for pipeline in &edge.pipelines {
                if !ids.contains(&pipeline.data_pipeline_id) {
                    continue;
                }
                let known = built
                    .iter_mut()
                    .find(|(known, _)| known.data_pipeline_id == pipeline.data_pipeline_id);
                match known {
                    Some((_, tables)) => tables.push(&edge.target),
                    None => built.push((pipeline, vec![edge.target.as_str()])),
                }
            }
        }
        built
            .iter()
            .map(|(pipeline, tables)| self.pipeline(&pipeline.name, "builds", tables))
            .collect()
    }

    /// "the pipeline dbt_build, which builds analytics.daily_revenue".
    fn pipeline(&self, name: &str, does: &str, tables: &[&str]) -> String {
        let (named, untold) = name_tables(tables, &self.tables);
        if named.is_empty() {
            return format!("the pipeline {name}");
        }
        let tables = list_named_tables(&named, untold);
        format!("the pipeline {name}, which {does} {tables}")
    }
}

/// A drawing's cards, by id.
fn cards_of(lineage: &TableLineage) -> HashMap<&str, &LineageNode> {
    let cards = lineage.nodes.iter();
    cards.map(|card| (card.id.as_str(), card)).collect()
}

/// Where the column that the alert's check reads comes from and where it goes, as the sources of
/// its lineage name it (`describeDataAlertColumn`); none for an alert from no check on a column.
fn describe_column(alert: &AlertLineageAnswer) -> Vec<String> {
    let Some(lineage) = &alert.lineage else {
        return Vec::new();
    };
    let column = js_trim(alert.column.as_deref().unwrap_or_default());
    if column.is_empty() {
        return Vec::new();
    }
    let cards = cards_of(lineage);
    let own = cards.get(lineage.focus_node_id.as_str()).copied();
    let own_database = own.and_then(database_of);
    let trail = follow_column(lineage, column);
    let (mut upstream, mut downstream) = (Vec::new(), Vec::new());
    for (id, columns) in &trail.columns {
        let Some(table) = cards
            .get(id)
            .filter(|table| table.id != lineage.focus_node_id)
        else {
            continue;
        };
        let stop = (*table, columns.as_slice());
        if table.side == Side::Upstream {
            upstream.push(stop);
        } else {
            downstream.push(stop);
        }
    }
    let named = short(column, MAX_COLUMN_NAME_LENGTH);
    if upstream.is_empty() && downstream.is_empty() {
        let unnamed = if trail.may_go_further {
            ", and some arrows into or out of its table do not say which columns they carry"
        } else {
            ""
        };
        return vec![format!("- The check behind this alert reads the column {named}: no lineage source names the columns it is built from or the columns built from it{unnamed}.")];
    }
    let mut lines = vec![format!("- The check behind this alert reads the column {named}. Followed up and down its lineage, as the lineage's sources name its columns:")];
    lines.extend(describe_way(upstream, true, own_database));
    lines.extend(describe_way(downstream, false, own_database));
    if trail.may_go_further {
        lines.push("  Some arrows on its way do not say which columns they carry, so it may come from or go further than this.".to_string());
    }
    lines
}

/// A table on a column's way, and the columns there that it is.
type ColumnStop<'a> = (&'a LineageNode, &'a [&'a str]);

/// One way of a column, nearest first; none when no table on it is named.
fn describe_way(
    mut stops: Vec<ColumnStop<'_>>,
    is_upstream: bool,
    own_database: Option<&str>,
) -> Option<String> {
    stops.sort_by(|(a, _), (b, _)| {
        let steps = |card: &LineageNode| card.depth.unsigned_abs();
        steps(a)
            .cmp(&steps(b))
            .then_with(|| compare_js(&a.name, &b.name))
            .then_with(|| compare_js(&a.id, &b.id))
    });
    let (leads, way) = if is_upstream {
        ("Where it comes from", "up")
    } else {
        ("Where it goes", "down")
    };
    let mut told: Vec<String> = stops
        .iter()
        .take(MAX_COLUMN_TABLES_TOLD)
        .map(|stop| describe_stop(stop, way, own_database))
        .collect();
    let untold = stops.len() - told.len();
    if untold > 0 {
        let more = plural(untold, "more table", "more tables");
        told.push(format!("and {more} further {way}"));
    }
    (!told.is_empty()).then(|| format!("  {leads}: {}.", told.join("; ")))
}

/// "customer_id of staging.orders, 1 step up".
fn describe_stop(
    (table, columns): &ColumnStop<'_>,
    way: &str,
    own_database: Option<&str>,
) -> String {
    let mut named: Vec<String> = columns
        .iter()
        .take(MAX_COLUMNS_TOLD_PER_TABLE)
        .map(|column| short(column, MAX_COLUMN_NAME_LENGTH))
        .collect();
    let untold = columns.len() - named.len();
    if untold > 0 {
        named.push(plural(untold, "more column", "more columns"));
    }
    let last = named.pop().unwrap_or_default();
    let named = if named.is_empty() {
        last
    } else {
        format!("{} and {last}", named.join(", "))
    };
    let elsewhere = database_of(table)
        .filter(|database| Some(*database) != own_database)
        .map(|database| format!(", in {}", short(database, MAX_TABLE_NAME_LENGTH)))
        .unwrap_or_default();
    let steps = usize::try_from(table.depth.unsigned_abs()).unwrap_or(usize::MAX);
    format!(
        "{named} of {}{elsewhere}, {} {way}",
        short(&table.name, MAX_TABLE_NAME_LENGTH),
        plural(steps, "step", "steps")
    )
}

/// A name that a source may give at length, cut to `length`.
fn short(name: &str, length: usize) -> String {
    clip(Some(name), length).unwrap_or_default()
}

/// The database a table is in.
fn database_of(table: &LineageNode) -> Option<&str> {
    match &table.detail {
        NodeDetail::Table { database, .. } => database.as_deref().filter(|name| !name.is_empty()),
        _ => None,
    }
}

/// One column followed up and down a drawing (`LineageColumnTrail`).
struct ColumnTrail<'a> {
    /// By card on its way: the columns there that it is, as the arrows name them.
    columns: HashMap<&'a str, Vec<&'a str>>,
    /// An arrow into or out of a card on its way does not say which columns it carries.
    may_go_further: bool,
}

/// Where a column of the drawing's own table comes from and where it goes
/// (`followLineageColumn`). Each way is followed on its own - a column that feeds the table is not
/// followed down into the other tables it feeds - and each table's column once, so a cycle ends.
fn follow_column<'a>(lineage: &'a TableLineage, column: &'a str) -> ColumnTrail<'a> {
    let own = (lineage.focus_node_id.as_str(), column);
    let mut trail = ColumnTrail {
        columns: HashMap::new(),
        may_go_further: false,
    };
    let mut named = HashSet::from([(own.0, column_key(column))]);
    for is_upstream in [true, false] {
        let arrows = ColumnArrows::of(lineage, is_upstream);
        let mut followed = HashSet::from([(own.0, column_key(column))]);
        let mut queue = VecDeque::from([own]);
        while let Some((card, name)) = queue.pop_front() {
            trail.may_go_further |= arrows.without_columns.contains(card);
            let next = arrows.next.get(&(card, column_key(name)));
            for &(far, there) in next.into_iter().flatten() {
                let key = (far, column_key(there));
                if named.insert(key.clone()) {
                    trail.columns.entry(far).or_default().push(there);
                }
                if followed.insert(key) {
                    queue.push_back((far, there));
                }
            }
        }
    }
    trail
}

/// The arrows between the tables of a drawing, as a column is followed along them one way.
struct ColumnArrows<'a> {
    /// By card and the key of a column there: the columns next to it, each with its card.
    next: HashMap<(&'a str, String), Vec<(&'a str, &'a str)>>,
    /// The cards with an arrow whose sources name no columns.
    without_columns: HashSet<&'a str>,
}

impl<'a> ColumnArrows<'a> {
    fn of(lineage: &'a TableLineage, is_upstream: bool) -> Self {
        let mut arrows = Self {
            next: HashMap::new(),
            without_columns: HashSet::new(),
        };
        let edges = lineage.edges.iter();
        for edge in edges.filter(|edge| edge.kind == EdgeKind::Feeds) {
            let (near, far) = if is_upstream {
                (edge.target.as_str(), edge.source.as_str())
            } else {
                (edge.source.as_str(), edge.target.as_str())
            };
            let mappings = edge.column_mappings.as_deref().unwrap_or_default();
            if mappings.is_empty() {
                arrows.without_columns.insert(near);
            }
            for mapping in mappings {
                let (here, there) = if is_upstream {
                    (&mapping.downstream_column, &mapping.upstream_column)
                } else {
                    (&mapping.upstream_column, &mapping.downstream_column)
                };
                let from_here = arrows.next.entry((near, column_key(here)));
                from_here.or_default().push((far, there.as_str()));
            }
        }
        arrows
    }
}

/// Columns are matched whatever their case: two sources may write one column's name differently.
fn column_key(name: &str) -> String {
    js_trim(name).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::lineage::memory::{
        hours_ago, now, p, t, uuid, ColumnRow, MemoryAlerts, MemoryGraph,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const EACH_WAY: &str = "- Its lineage (the tables it is built from, and the tables built from it), 3 steps each way:";

    fn a(index: u32) -> Uuid {
        uuid(4, index)
    }

    fn table(graph: &mut MemoryGraph, index: u32, name: &str) {
        graph.table(t(index)).asset_key = name.to_string();
    }

    fn late_table(graph: &mut MemoryGraph, index: u32, name: &str) {
        graph.late_table(t(index)).asset_key = name.to_string();
    }

    fn pipeline(graph: &mut MemoryGraph, index: u32, name: &str) {
        graph.pipeline(p(index)).job_name = name.to_string();
    }

    /// raw.orders, loaded by fivetran_orders, which failed -> staging.orders -[dbt_build]->
    /// analytics.daily_revenue -> marts.revenue -> marts.kpis.
    fn warehouse() -> MemoryGraph {
        let mut graph = MemoryGraph::default();
        late_table(&mut graph, 1, "analytics.daily_revenue");
        table(&mut graph, 2, "staging.orders");
        late_table(&mut graph, 3, "raw.orders");
        table(&mut graph, 5, "marts.revenue");
        table(&mut graph, 6, "marts.kpis");
        let build = graph.pipeline(p(1));
        build.job_name = "dbt_build".to_string();
        build.last_run_state = Some("FAIL".to_string());
        let load = graph.pipeline(p(2));
        load.job_name = "fivetran_orders".to_string();
        load.last_run_state = Some("FAIL".to_string());
        load.last_run_started_at = Some(hours_ago(5));
        load.last_error_message = Some("Connection refused".to_string());
        graph.runs(p(1), &[t(2)], &[t(1)], hours_ago(1));
        graph.feeds(t(3), t(2));
        graph.writes(p(2), t(3), hours_ago(1));
        graph.feeds(t(1), t(5));
        graph.feeds(t(5), t(6));
        graph
    }

    /// The warehouse with the columns its sources name: raw.orders.cust_id ->
    /// staging.orders.customer_id -> analytics.daily_revenue.customer_id ->
    /// marts.revenue.buyer_id -> marts.kpis.buyers, and the amounts beside them.
    fn warehouse_with_columns() -> MemoryGraph {
        let mut graph = warehouse();
        let ids = [("cust_id", "customer_id"), ("amount", "amount")];
        graph.columns(t(3), t(2), &ids, None);
        let ids = [("customer_id", "customer_id"), ("amount", "revenue")];
        graph.columns(t(2), t(1), &ids, None);
        let ids = [("customer_id", "buyer_id"), ("revenue", "revenue")];
        graph.columns(t(1), t(5), &ids, None);
        graph.columns(t(5), t(6), &[("buyer_id", "buyers")], None);
        graph
    }

    /// The lineage of `alert` as its investigation reads it: its own row is given.
    async fn read(
        graph: &MemoryGraph,
        alerts: MemoryAlerts,
        alert: Uuid,
    ) -> Result<AlertLineageAnswer, Box<dyn std::error::Error>> {
        let own = alerts.rows.iter().find(|row| row.alert_id == alert);
        let own = own.cloned().ok_or("there is no such alert")?;
        let alerts = InvestigatedAlert {
            own,
            others: alerts,
        };
        let answer = build_alert_lineage(&alerts, graph, alert, now()).await?;
        Ok(answer.ok_or("the alert has no lineage")?)
    }

    async fn lineage_of(
        graph: &MemoryGraph,
        alerts: MemoryAlerts,
        alert: Uuid,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        Ok(describe_lineage(&read(graph, alerts, alert).await?, now()))
    }

    /// What is told of `column`, which the check of an alert on the table `index` reads.
    async fn column_of(
        graph: &MemoryGraph,
        index: u32,
        column: &str,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(1), index, None);
        alerts.columns.insert(a(1), column.to_string());
        Ok(describe_column(&read(graph, alerts, a(1)).await?))
    }

    fn last(lines: &[String]) -> &str {
        lines.last().map_or("", String::as_str)
    }

    #[tokio::test]
    async fn the_lineage_is_told_with_where_the_cause_and_the_alerts_it_caused_are() -> TestResult {
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(0), 3, None);
        alerts.on_table(a(1), 1, Some(a(0)));
        alerts.on_table(a(2), 5, Some(a(1)));
        alerts.on_table(a(3), 6, Some(a(1)));
        let lines = lineage_of(&warehouse(), alerts, a(1)).await?;
        assert_eq!(
            lines,
            [
                EACH_WAY,
                "  Upstream, what it is built from: 2 tables, 1 with a problem.",
                "  - raw.orders, 2 steps up, through staging.orders: late by 22 hours; the pipeline fivetran_orders that loads it failed its last run 5 hours ago: Connection refused.",
                "  The rest, nearest first: staging.orders (1 step up, fresh).",
                "  Loaded from outside what OneUptime watches by: the pipeline fivetran_orders into raw.orders (last run failed 5 hours ago).",
                "  Downstream, what is built from it: 2 tables, none with a problem.",
                "  Nearest first: marts.revenue (1 step down, fresh), marts.kpis (2 steps down, fresh).",
                "- The alert this one is a consequence of is on raw.orders, 2 steps up, through staging.orders: start there.",
                "- 2 alerts were raised as a consequence of this one, on: marts.revenue, 1 step down; marts.kpis, 2 steps down, through marts.revenue.",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_private_alert_is_neither_placed_nor_counted_and_the_investigated_one_is_told(
    ) -> TestResult {
        let around = |hidden: &[Uuid]| {
            let mut alerts = MemoryAlerts::default();
            alerts.on_table(a(0), 3, None);
            alerts.on_table(a(1), 1, Some(a(0)));
            alerts.on_table(a(2), 5, Some(a(1)));
            alerts.on_table(a(3), 6, Some(a(1)));
            alerts.hidden.extend(hidden);
            alerts
        };
        // One of the alerts it caused.
        let lines = lineage_of(&warehouse(), around(&[a(3)]), a(1)).await?;
        assert_eq!(
            last(&lines),
            "- 1 alert was raised as a consequence of this one, on: marts.revenue, 1 step down."
        );
        // Its cause: the lineage is told all the same.
        let answer = read(&warehouse(), around(&[a(0)]), a(1)).await?;
        assert!(answer.has_cause && !answer.is_cause_drawn);
        let lines = describe_lineage(&answer, now());
        assert_eq!(lines[0], EACH_WAY);
        assert!(
            !lines.concat().contains("consequence of is on"),
            "{lines:?}"
        );
        // Itself: whoever reads the report may see it, but nobody in particular may see what a
        // private alert caused.
        let lines = lineage_of(&warehouse(), around(&[a(1)]), a(1)).await?;
        assert_eq!(lines[0], EACH_WAY);
        let told = lines.concat();
        assert!(told.contains("consequence of is on raw.orders"), "{told}");
        assert!(!told.contains("raised as a consequence"), "{told}");
        Ok(())
    }

    #[tokio::test]
    async fn a_cause_on_a_pipeline_is_told_with_what_the_pipeline_loads_or_builds() -> TestResult {
        for (cause, place) in [
            (2, "fivetran_orders, which loads raw.orders"),
            (1, "dbt_build, which builds analytics.daily_revenue"),
        ] {
            let mut alerts = MemoryAlerts::default();
            alerts.on_pipeline(a(0), cause, None);
            alerts.on_table(a(1), 1, Some(a(0)));
            let lines = lineage_of(&warehouse(), alerts, a(1)).await?;
            let told = format!(
                "- The alert this one is a consequence of is on the pipeline {place}: start there."
            );
            assert_eq!(last(&lines), told);
        }

        // One that loads many tables is told with a few of them, those with a problem first.
        let mut graph = MemoryGraph::default();
        table(&mut graph, 0, "public.orders");
        pipeline(&mut graph, 1, "fivetran_all");
        for index in 1..=8 {
            let name = format!("raw.t{index}");
            if index == 8 {
                late_table(&mut graph, index, &name);
            } else {
                table(&mut graph, index, &name);
            }
            graph.feeds(t(index), t(0));
            graph.writes(p(1), t(index), hours_ago(1));
        }
        let mut alerts = MemoryAlerts::default();
        alerts.on_pipeline(a(0), 1, None);
        alerts.on_table(a(1), 0, Some(a(0)));
        assert_eq!(
            last(&lineage_of(&graph, alerts, a(1)).await?),
            "- The alert this one is a consequence of is on the pipeline fivetran_all, which loads raw.t8, raw.t1, raw.t2, raw.t3, raw.t4 and 3 more tables: start there."
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_it_caused_on_a_pipeline_between_two_tables_is_placed_on_that_pipeline(
    ) -> TestResult {
        let mut graph = warehouse();
        pipeline(&mut graph, 3, "dbt_marts");
        graph.runs(p(3), &[t(1)], &[t(5)], hours_ago(1));
        let on_the_pipeline = || {
            let mut alerts = MemoryAlerts::default();
            alerts.on_table(a(1), 1, None);
            alerts.on_pipeline(a(2), 3, Some(a(1)));
            alerts
        };
        assert_eq!(
            last(&lineage_of(&graph, on_the_pipeline(), a(1)).await?),
            "- 1 alert was raised as a consequence of this one, on: the pipeline dbt_marts, which builds marts.revenue."
        );
        // With one on a table too: the tables first, then the pipelines.
        let mut alerts = on_the_pipeline();
        alerts.on_table(a(3), 6, Some(a(1)));
        assert_eq!(
            last(&lineage_of(&graph, alerts, a(1)).await?),
            "- 2 alerts were raised as a consequence of this one, on: marts.kpis, 2 steps down, through marts.revenue; the pipeline dbt_marts, which builds marts.revenue."
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_pipeline_that_goes_on_down_is_told_as_the_cause_and_again_only_for_an_alert_on_it(
    ) -> TestResult {
        // dbt_build builds analytics.daily_revenue, and marts.revenue from it.
        let mut graph = warehouse();
        graph.runs(p(1), &[t(1)], &[t(5)], hours_ago(1));
        let caused_on_a_table = || {
            let mut alerts = MemoryAlerts::default();
            alerts.on_pipeline(a(0), 1, None);
            alerts.on_table(a(1), 1, Some(a(0)));
            alerts.on_table(a(3), 6, Some(a(1)));
            alerts
        };
        let lines = lineage_of(&graph, caused_on_a_table(), a(1)).await?;
        let cause = "- The alert this one is a consequence of is on the pipeline dbt_build, which builds analytics.daily_revenue: start there.";
        assert!(lines.iter().any(|line| line == cause), "{lines:?}");
        assert_eq!(
            last(&lines),
            "- 1 alert was raised as a consequence of this one, on: marts.kpis, 2 steps down, through marts.revenue."
        );
        // Another alert on that pipeline, which this one caused.
        let mut alerts = caused_on_a_table();
        alerts.on_pipeline(a(4), 1, Some(a(1)));
        let lines = lineage_of(&graph, alerts, a(1)).await?;
        assert!(lines.iter().any(|line| line == cause), "{lines:?}");
        assert_eq!(
            last(&lines),
            "- 2 alerts were raised as a consequence of this one, on: marts.kpis, 2 steps down, through marts.revenue; the pipeline dbt_build, which builds marts.revenue."
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_it_caused_past_the_lineage_is_counted_and_past_the_few_told_is_placed(
    ) -> TestResult {
        let mut graph = MemoryGraph::default();
        for index in 0..=7 {
            table(&mut graph, index, &format!("chain.t{index}"));
        }
        for index in 1..=7 {
            graph.feeds(t(index - 1), t(index));
        }
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(0), 0, None);
        alerts.on_table(a(1), 7, Some(a(0)));
        assert_eq!(
            last(&lineage_of(&graph, alerts, a(0)).await?),
            "- 1 alert was raised as a consequence of this one, further down than this lineage reaches."
        );
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(0), 0, None);
        alerts.on_table(a(1), 7, Some(a(0)));
        alerts.on_table(a(2), 1, Some(a(0)));
        assert_eq!(
            last(&lineage_of(&graph, alerts, a(0)).await?),
            "- 2 alerts were raised as a consequence of this one, on: chain.t1, 1 step down. The rest are further down than this lineage reaches."
        );

        // Six tables a step down, and one two steps down through the first.
        let mut graph = MemoryGraph::default();
        table(&mut graph, 0, "public.orders");
        for index in 1..=6 {
            table(&mut graph, 10 + index, &format!("a.d{index}"));
            graph.feeds(t(0), t(10 + index));
        }
        table(&mut graph, 20, "z.far");
        graph.feeds(t(11), t(20));
        let mut alerts = MemoryAlerts::default();
        alerts.on_table(a(0), 0, None);
        alerts.on_table(a(1), 20, Some(a(0)));
        let lines = lineage_of(&graph, alerts, a(0)).await?;
        let nearest = "  Nearest first: a.d1 (1 step down, fresh), a.d2 (1 step down, fresh), a.d3 (1 step down, fresh), a.d4 (1 step down, fresh), a.d5 (1 step down, fresh) and 2 more.";
        assert!(lines.iter().any(|line| line == nearest), "{lines:?}");
        assert_eq!(
            last(&lines),
            "- 1 alert was raised as a consequence of this one, on: z.far, 2 steps down, through a.d1."
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_on_a_pipeline_is_told_what_it_reads_and_writes_and_one_on_a_database_nothing(
    ) -> TestResult {
        let graph = warehouse_with_columns();
        let mut alerts = MemoryAlerts::default();
        alerts.on_pipeline(a(1), 1, None);
        // The check of a pipeline's alert reads no column of a table.
        alerts.columns.insert(a(1), "customer_id".to_string());
        let lines = in_words(&read(&graph, alerts, a(1)).await?, now());
        assert_eq!(lines[0], "- The pipeline's lineage (the tables it reads, and the tables it writes and what is built from them), 1 step each way:");
        for told in [
            "  Upstream, what it reads: 1 table, none with a problem.",
            "  Downstream, what it writes and what is built from that: 1 table, 1 with a problem.",
            "  - analytics.daily_revenue (Warehouse), 1 step down: late by 22 hours.",
        ] {
            assert!(
                lines.iter().any(|line| line == told),
                "{told} is not in {lines:?}"
            );
        }
        assert!(!lines.concat().contains("The check behind"), "{lines:?}");
        let mut alerts = MemoryAlerts::default();
        alerts.on_store(a(2), None);
        let answer = read(&graph, alerts, a(2)).await?;
        assert_eq!(in_words(&answer, now()), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn a_column_is_followed_both_ways_table_by_table_whatever_its_case() -> TestResult {
        let graph = warehouse_with_columns();
        let followed = |column: &str| {
            format!("- The check behind this alert reads the column {column}. Followed up and down its lineage, as the lineage's sources name its columns:")
        };
        for column in ["customer_id", "CUSTOMER_ID"] {
            assert_eq!(
                column_of(&graph, 1, column).await?,
                [
                    followed(column).as_str(),
                    "  Where it comes from: customer_id of staging.orders, 1 step up; cust_id of raw.orders, 2 steps up.",
                    "  Where it goes: buyer_id of marts.revenue, 1 step down; buyers of marts.kpis, 2 steps down.",
                ]
            );
        }
        // Another of the table's columns has its own way.
        assert_eq!(
            column_of(&graph, 1, "revenue").await?,
            [
                followed("revenue").as_str(),
                "  Where it comes from: amount of staging.orders, 1 step up; amount of raw.orders, 2 steps up.",
                "  Where it goes: revenue of marts.revenue, 1 step down.",
            ]
        );
        // A table in another database is named with it.
        let mut graph = graph;
        let raw = graph.tables.get_mut(&t(3)).ok_or("no raw.orders")?;
        raw.database = Some("Lake".to_string());
        assert_eq!(
            column_of(&graph, 1, "customer_id").await?[1],
            "  Where it comes from: customer_id of staging.orders, 1 step up; cust_id of raw.orders, in Lake, 2 steps up."
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_column_may_go_further_where_an_arrow_on_its_way_names_none() -> TestResult {
        let mut graph = warehouse_with_columns();
        graph.column_rows.retain(|row| row.pair.downstream != t(6));
        assert_eq!(
            column_of(&graph, 1, "customer_id").await?[1..],
            [
                "  Where it comes from: customer_id of staging.orders, 1 step up; cust_id of raw.orders, 2 steps up.",
                "  Where it goes: buyer_id of marts.revenue, 1 step down.",
                "  Some arrows on its way do not say which columns they carry, so it may come from or go further than this.",
            ]
        );
        // What the table feeds is named, without the column: it goes nowhere that is told.
        let mut graph = warehouse_with_columns();
        let goes_down = |row: &ColumnRow| [t(1), t(5)].contains(&row.pair.upstream);
        graph.column_rows.retain(|row| !goes_down(row));
        graph.columns(t(1), t(5), &[("revenue", "revenue")], None);
        graph.columns(t(5), t(6), &[("revenue", "total")], None);
        assert_eq!(
            column_of(&graph, 1, "customer_id").await?[1..],
            ["  Where it comes from: customer_id of staging.orders, 1 step up; cust_id of raw.orders, 2 steps up."]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_column_that_no_source_names_is_told_in_one_line() -> TestResult {
        let mut graph = warehouse_with_columns();
        let of = "- The check behind this alert reads the column";
        let unnamed =
            "no lineage source names the columns it is built from or the columns built from it";
        // Every arrow next to its table names its columns, none of them this one.
        assert_eq!(
            column_of(&graph, 1, "status").await?,
            [format!("{of} status: {unnamed}.")]
        );
        // An arrow into its table names none: it may come along that one.
        graph.column_rows.retain(|row| row.pair.downstream != t(1));
        assert_eq!(
            column_of(&graph, 1, "status").await?,
            [format!("{of} status: {unnamed}, and some arrows into or out of its table do not say which columns they carry.")]
        );
        // A table that nothing is built from and that is built from nothing.
        let mut graph = MemoryGraph::default();
        table(&mut graph, 0, "public.lonely");
        assert_eq!(
            column_of(&graph, 0, "customer_id").await?,
            [format!("{of} customer_id: {unnamed}.")]
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_from_no_check_on_a_column_or_an_unread_one_is_told_its_lineage_alone(
    ) -> TestResult {
        for is_away in [false, true] {
            let graph = warehouse_with_columns();
            let mut alerts = MemoryAlerts::default();
            alerts.on_table(a(1), 1, None);
            if is_away {
                alerts.columns.insert(a(1), "customer_id".to_string());
                alerts.are_checks_away = true;
            }
            let lines = in_words(&read(&graph, alerts, a(1)).await?, now());
            assert_eq!(lines[0], EACH_WAY);
            assert!(!lines.concat().contains("The check behind"), "{lines:?}");
            // Its lineage is read without its arrows' columns.
            assert!(graph.column_reads.lock().is_empty());
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_nearest_tables_and_a_few_columns_are_told_and_the_rest_counted() -> TestResult {
        let mut graph = MemoryGraph::default();
        table(&mut graph, 0, "public.orders");
        // Seven tables a step up, each with the column under a name of its own.
        for index in 1..=7 {
            table(&mut graph, 10 + index, &format!("raw.u{index}"));
            graph.feeds(t(10 + index), t(0));
            let id = format!("id_{index}");
            graph.columns(t(10 + index), t(0), &[(id.as_str(), "customer_id")], None);
        }
        // One table a step down is built from it seven times over.
        table(&mut graph, 30, "marts.wide");
        graph.feeds(t(0), t(30));
        let copies = ["c1", "c2", "c3", "c4", "c5", "c6", "c7"].map(|copy| ("customer_id", copy));
        graph.columns(t(0), t(30), &copies, None);
        assert_eq!(
            column_of(&graph, 0, "customer_id").await?[1..],
            [
                "  Where it comes from: id_1 of raw.u1, 1 step up; id_2 of raw.u2, 1 step up; id_3 of raw.u3, 1 step up; id_4 of raw.u4, 1 step up; id_5 of raw.u5, 1 step up; and 2 more tables further up.",
                "  Where it goes: c1, c2, c3, c4, c5 and 2 more columns of marts.wide, 1 step down.",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_long_name_on_a_columns_way_is_cut_short() -> TestResult {
        let mut graph = MemoryGraph::default();
        table(&mut graph, 0, "public.orders");
        table(&mut graph, 1, &format!("raw.{}", "t".repeat(400)));
        graph.feeds(t(1), t(0));
        let long = "c".repeat(240);
        graph.columns(t(1), t(0), &[(long.as_str(), "customer_id")], None);
        let (column, table) = ("c".repeat(119), "t".repeat(195));
        assert_eq!(
            column_of(&graph, 0, "customer_id").await?[1..],
            [format!(
                "  Where it comes from: {column}\u{2026} of raw.{table}\u{2026}, 1 step up."
            )]
        );
        Ok(())
    }

    /// A column that comes back to its own table along a circle of tables ends there.
    #[tokio::test]
    async fn a_column_that_goes_round_in_a_circle_is_followed_once() -> TestResult {
        let mut graph = MemoryGraph::default();
        table(&mut graph, 0, "public.orders");
        table(&mut graph, 1, "public.totals");
        for (from, to) in [(0, 1), (1, 0)] {
            graph.feeds(t(from), t(to));
            graph.columns(t(from), t(to), &[("id", "id")], None);
        }
        let lines = column_of(&graph, 0, "id").await?;
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[1].contains("id of public.totals, 1 step"),
            "{lines:?}"
        );
        Ok(())
    }
}
