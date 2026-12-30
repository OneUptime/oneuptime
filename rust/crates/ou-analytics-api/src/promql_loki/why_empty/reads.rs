//! What is read of a project's metrics to tell why a query found none of them: which points there
//! are under a name, which labels they have, and what a selector's matchers keep of them.

use std::collections::BTreeSet;

use ou_db_ch::{is_mutable_metric_name, QuerySettings, Statement};
use serde_json::{json, Map, Value};

use super::wording::written_matcher;
use super::{Asker, HOUR_MS};
use crate::kept_lists::{list_budget, whole_list, FoundList, LOOKUP, PROJECT_LIST};
use crate::promql_loki::label_matchers::SelectorTest;
use crate::promql_loki::matcher_sql::append_label_matchers;
use crate::promql_loki::metric_catalog::{
    found_in_time, held_metrics, stored_metrics, unlisted_metrics,
};
use crate::promql_loki::metric_names::{
    attributes_to_promql_labels, resolve_unlisted_name, MetricRequest, SeriesKind,
};
use crate::promql_loki::metric_rows::{has_series, labels_of_points};
use crate::promql_loki::metric_sql::{append_names, Measurements, ReadWindow};
use crate::promql_loki::promql_eval::{requests_by_name, PromEvalError};
use crate::promql_loki::promql_parser::VectorSelector;

/// The points of a metric that are of one type.
#[derive(Debug)]
pub(super) struct Points {
    pub(super) name: String,
    pub(super) point_type: String,
    /// The attributes that any of them has.
    attributes: Vec<String>,
}

impl Points {
    fn of(row: &Value) -> Option<Self> {
        let text = |column: &str| row.get(column).and_then(Value::as_str);
        let attributes = row.get("attributeNames").and_then(Value::as_array);
        Some(Self {
            name: text("name")?.to_string(),
            point_type: text("pointType").unwrap_or_default().to_string(),
            attributes: attributes
                .into_iter()
                .flatten()
                .filter_map(|name| Some(name.as_str()?.to_string()))
                .collect(),
        })
    }

    /// The labels their series of `kind` have.
    fn labels(&self, kind: SeriesKind) -> Vec<String> {
        let attributes: Map<String, Value> = self
            .attributes
            .iter()
            .map(|name| (name.clone(), json!("a value")))
            .collect();
        let mut labels = labels_of_points(&self.point_type, kind, &attributes);
        labels.extend(attributes_to_promql_labels(&attributes).into_keys());
        labels
    }
}

/// What a name in a query is of.
#[derive(Debug, Default)]
pub(super) struct Named {
    /// The points with a series of that name.
    pub(super) points: Vec<Points>,
    /// The labels of these series.
    pub(super) labels: BTreeSet<String>,
    /// Points of a metric with that name that have no such series: a histogram has none under its
    /// plain name.
    pub(super) otherwise: Vec<Points>,
    /// Whether all points of the metrics that were looked for were read.
    pub(super) is_complete: bool,
    /// Whether a metric nobody knows of may have that name too: the list of them was not read to
    /// its end.
    pub(super) may_be_another: bool,
}

impl Named {
    fn is_none(&self) -> bool {
        self.points.is_empty() && self.otherwise.is_empty()
    }

    /// The metrics whose points have a series of that name.
    pub(super) fn stored_names(&self) -> Vec<String> {
        names_of(self.points.iter().map(|points| &points.name))
    }
}

pub(super) fn names_of<'n>(names: impl Iterator<Item = &'n String>) -> Vec<String> {
    let names: BTreeSet<&String> = names.collect();
    names.into_iter().cloned().collect()
}

/// The points of some metrics in one of the two tables they are in, and what its columns are
/// called.
struct Table {
    /// The table, and which of its rows are theirs.
    rows: Statement,
    point_type: &'static str,
    attributes: &'static str,
    attribute_names: &'static str,
    /// What may be read of it.
    budget: QuerySettings,
}

impl Asker<'_> {
    /// What `metric` names among the points of `window`, found as a selector finds it.
    pub(super) async fn named(
        &self,
        metric: &str,
        window: ReadWindow,
    ) -> Result<Named, PromEvalError> {
        let stored = stored_metrics(self.source.store, self.source.project_id).await?;
        let (requests, is_listed) = requests_by_name(metric, &stored);
        let named = self.named_by(&requests, window).await?;
        if is_listed || !named.is_none() {
            return Ok(named);
        }
        // The catalogue does not list every metric, and not each as OpenTelemetry writes names.
        let held = found_in_time(held_metrics(&self.source, window, &stored).await, true)?;
        let found = resolve_unlisted_name(metric, &unlisted_metrics(&held.entries));
        if found.is_empty() {
            return Ok(Named {
                may_be_another: !held.is_complete,
                ..named
            });
        }
        self.named_by(&found, window).await
    }

    /// The points in `window` of the metrics that `requests` are for.
    pub(super) async fn named_by(
        &self,
        requests: &[MetricRequest],
        window: ReadWindow,
    ) -> Result<Named, PromEvalError> {
        let names = names_of(requests.iter().map(|request| &request.stored_name));
        let found = self.points(&names, window).await?;
        let mut named = Named {
            is_complete: found.is_complete,
            ..Named::default()
        };
        for points in found.entries {
            let kinds: Vec<SeriesKind> = requests
                .iter()
                .filter(|request| request.stored_name == points.name)
                .map(|request| request.kind)
                .filter(|kind| has_series(&points.point_type, *kind))
                .collect();
            if kinds.is_empty() {
                named.otherwise.push(points);
                continue;
            }
            for kind in kinds {
                named.labels.extend(points.labels(kind));
            }
            named.points.push(points);
        }
        Ok(named)
    }

    /// Where the points of `names` in `window` are, each table with a budget of `lookups` to read
    /// them within.
    fn tables(&self, names: &[String], window: ReadWindow, lookups: u64) -> Vec<Table> {
        let (rewritten, kept): (Vec<String>, Vec<String>) = names
            .iter()
            .cloned()
            .partition(|name| is_mutable_metric_name(name));
        let mut tables = Vec::with_capacity(2);
        if !kept.is_empty() {
            let mut rows = Statement::new();
            self.source.append_points(&mut rows, window);
            append_names(&mut rows, " AND name IN ", &kept);
            tables.push(Table {
                rows,
                point_type: "metricPointType",
                attributes: "attributes",
                attribute_names: "attributeKeys",
                budget: list_budget(lookups),
            });
        }
        if !rewritten.is_empty() {
            let mut rows = Statement::new();
            let measurements = Measurements::Of(&rewritten);
            self.source
                .append_latest_points(&mut rows, window, measurements);
            rows.push_sql(" AND isNotNull(latestValue)");
            tables.push(Table {
                rows,
                point_type: "latestPointType",
                attributes: "latestAttributes",
                attribute_names: "mapKeys(latestAttributes)",
                budget: whole_list(),
            });
        }
        tables
    }

    /// What `entry_of` makes of each row that `statement_of` reads of the `tables`.
    async fn read<T>(
        &self,
        tables: &[Table],
        statement_of: impl Fn(&Table) -> Statement,
        entry_of: impl Fn(&Value) -> Option<T>,
    ) -> Result<FoundList<T>, PromEvalError> {
        let client = self.source.store.client;
        let mut found = FoundList {
            entries: Vec::new(),
            is_complete: true,
        };
        for table in tables {
            let rows = client
                .query_statement_within_budget(&statement_of(table), &table.budget)
                .await?;
            found = found.and(FoundList::of(&rows, usize::MAX, &entry_of));
        }
        Ok(found)
    }

    /// The points of `names` in `window`, by their types. Where there are more than are read,
    /// those of its last hour are read as well: whoever sends the metric is among them, as points
    /// are sorted by who sent them first.
    pub(super) async fn points(
        &self,
        names: &[String],
        window: ReadWindow,
    ) -> Result<FoundList<Points>, PromEvalError> {
        let found = self.points_within(names, window).await?;
        let hour_ago = window.end_ms.saturating_sub(HOUR_MS);
        if found.is_complete || hour_ago <= window.start_ms {
            return Ok(found);
        }
        let last_hour = ReadWindow {
            start_ms: hour_ago,
            ..window
        };
        Ok(found.and(self.points_within(names, last_hour).await?))
    }

    /// The points of `names` in `window` that a lookup reaches, by their types.
    async fn points_within(
        &self,
        names: &[String],
        window: ReadWindow,
    ) -> Result<FoundList<Points>, PromEvalError> {
        let statement_of = |table: &Table| {
            let mut points = Statement::from_sql(format!(
                "SELECT name, {} AS pointType, groupUniqArrayArray({}) AS attributeNames FROM ",
                table.point_type, table.attribute_names
            ));
            points.append(&table.rows);
            points.push_sql(" GROUP BY name, pointType ORDER BY name, pointType");
            points
        };
        let tables = self.tables(names, window, LOOKUP);
        self.read(&tables, statement_of, Points::of).await
    }

    /// Something if `test` keeps any point of `names` in `window`.
    pub(super) async fn has_picked(
        &self,
        names: &[String],
        test: &SelectorTest,
        window: ReadWindow,
    ) -> Result<FoundList<()>, PromEvalError> {
        let statement_of = |table: &Table| {
            let mut picked = Statement::from_sql("SELECT 1 AS picked FROM ");
            picked.append(&table.rows);
            append_label_matchers(&mut picked, test, table.attributes);
            picked.push_sql(" LIMIT 1");
            picked
        };
        let tables = self.tables(names, window, PROJECT_LIST);
        self.read(&tables, statement_of, |_| Some(())).await
    }

    /// Those of a selector's matchers that keep no point of `names` in `window`, as they were
    /// written: all of them where each keeps some, but none does together with the others.
    pub(super) async fn refusing_matchers(
        &self,
        names: &[String],
        selector: &VectorSelector,
        window: ReadWindow,
    ) -> Result<Vec<String>, PromEvalError> {
        let mut matchers: Vec<(String, SelectorTest)> = Vec::new();
        for matcher in &selector.matchers {
            let alone = VectorSelector {
                metric_name: None,
                matchers: vec![matcher.clone()],
                offset_ms: 0,
            };
            let test = SelectorTest::of(&alone).map_err(PromEvalError::BadData)?;
            if test.of_labels().next().is_some() {
                matchers.push((written_matcher(matcher), test));
            }
        }
        let written = |matchers: &[(String, SelectorTest)]| -> Vec<String> {
            matchers
                .iter()
                .map(|(written, _)| written.clone())
                .collect()
        };
        if matchers.len() < 2 {
            return Ok(written(&matchers));
        }
        let statement_of = |table: &Table| {
            let mut kept = Statement::from_sql("SELECT [");
            for (place, (_, test)) in matchers.iter().enumerate() {
                kept.push_sql(if place == 0 { "max(1" } else { ", max(1" });
                append_label_matchers(&mut kept, test, table.attributes);
                kept.push_sql(")");
            }
            kept.push_sql("] AS kept FROM ");
            kept.append(&table.rows);
            kept
        };
        let kept_of = |row: &Value| {
            let kept = row.get("kept")?.as_array()?;
            Some(kept.iter().map(|kept| kept.as_u64() == Some(1)).collect())
        };
        let tables = self.tables(names, window, PROJECT_LIST);
        let kept: FoundList<Vec<bool>> = self.read(&tables, statement_of, kept_of).await?;
        if !kept.is_complete {
            return Ok(written(&matchers));
        }
        let is_kept = |place: usize| {
            kept.entries
                .iter()
                .any(|kept| kept.get(place) == Some(&true))
        };
        let refusing: Vec<String> = matchers
            .iter()
            .enumerate()
            .filter(|(place, _)| !is_kept(*place))
            .map(|(_, (written, _))| written.clone())
            .collect();
        Ok(if refusing.is_empty() {
            written(&matchers)
        } else {
            refusing
        })
    }
}
