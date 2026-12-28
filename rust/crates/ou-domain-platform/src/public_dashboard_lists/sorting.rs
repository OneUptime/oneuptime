//! How the lists of a public dashboard are ordered: the reads that the registry of the widgets'
//! orders makes of a column and a direction.

use super::*;
use ou_model_hooks::dashboard_widget_sorts::SortSpec;
pub use ou_model_hooks::dashboard_widget_sorts::{SortChoice, SortOrder};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// One field of a list's database order: a field of the record, or a related record's
/// (`"currentMonitorStatus.priority"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortTerm {
    /// The field.
    pub path: String,
    /// Which way.
    pub order: SortOrder,
    /// Whether rows without a value come last on a descending order (`{ nulls: "LAST" }`).
    /// Postgres puts them last on an ascending one already.
    pub nulls_last: bool,
}

pub(super) const ASC: SortOrder = SortOrder::Ascending;
pub(super) const DESC: SortOrder = SortOrder::Descending;

/// `STORAGE_ARRAY_HARDWARE_WIDGET_KINDS`.
pub(super) const STORAGE_ARRAY_HARDWARE_WIDGET_KINDS: &[&str] =
    &["Hardware", "Drive", "Controller"];
/// `STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES`.
pub(super) const STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES: &[&str] =
    &["critical", "failed", "missing", "unhealthy"];
/// `STORAGE_ARRAY_WARNING_COMPONENT_STATUSES`.
pub(super) const STORAGE_ARRAY_WARNING_COMPONENT_STATUSES: &[&str] =
    &["degraded", "unknown", "unrecognized", "not ready"];
/// `STORAGE_ARRAY_HARDWARE_UNHEALTHY_FILTER`.
pub(super) const STORAGE_ARRAY_HARDWARE_UNHEALTHY_FILTER: &str = "unhealthy";

pub(super) fn storage_array_unhealthy_statuses() -> Vec<&'static str> {
    STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES
        .iter()
        .chain(STORAGE_ARRAY_WARNING_COMPONENT_STATUSES)
        .copied()
        .collect()
}

/// `getDashboardWidgetEffectiveSort`: the choice when the widget has its column, else the
/// order the widget always had.
pub(super) fn effective_sort(spec: &SortSpec, choice: Option<SortChoice>) -> SortChoice {
    choice
        .filter(|choice| spec.column(&choice.column).is_some())
        .unwrap_or_else(|| spec.default_sort.clone())
}

/// `buildSort`: the first place a field takes in the order is the one that counts, and only a
/// descending order that keeps empty values last says so.
pub(super) fn build_sort(entries: Vec<(&str, SortOrder, bool)>) -> Vec<SortTerm> {
    let mut placed: HashSet<&str> = HashSet::new();
    let mut sort = Vec::new();
    for (path, order, nulls_last) in entries {
        if !placed.insert(path) {
            continue;
        }
        sort.push(SortTerm {
            path: path.to_string(),
            order,
            nulls_last: nulls_last && order == DESC,
        });
    }
    sort
}

pub(super) fn tie_break_entries(spec: &SortSpec) -> Vec<(&str, SortOrder, bool)> {
    spec.then_by
        .iter()
        .map(|t| (t.path.as_str(), t.order, t.nulls_last))
        .collect()
}

/// `getDashboardWidgetListSort`: a column's fields, each its way, then the tie-break.
pub(super) fn list_sort(spec: &SortSpec, choice: &SortChoice) -> Vec<SortTerm> {
    let mut entries = Vec::new();
    if let Some(column) = spec.column(&choice.column) {
        for field in &column.fields {
            let order = if choice.descending || field.both_ways {
                field.when_descending
            } else {
                field.when_descending.flip()
            };
            entries.push((field.path.as_str(), order, field.nulls_last));
        }
    }
    entries.extend(tie_break_entries(spec));
    build_sort(entries)
}

/// `getDashboardWidgetListSortSelect` merged into `select` (`withDashboardWidgetListSortSelect`):
/// the related records' fields the widget's orders read.
pub(super) fn with_sort_select(
    spec: &SortSpec,
    mut select: Map<String, Value>,
) -> Map<String, Value> {
    let paths = spec
        .columns
        .iter()
        .flat_map(|column| column.fields.iter().map(|f| f.path.as_str()))
        .chain(spec.then_by.iter().map(|t| t.path.as_str()));
    for path in paths {
        let parts: Vec<&str> = path.split('.').collect();
        let [relation, related_field] = parts.as_slice() else {
            continue;
        };
        let entry = select
            .entry(relation.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(relation_select) = entry.as_object_mut() {
            relation_select.insert(related_field.to_string(), Value::Bool(true));
        }
    }
    select
}

/// One read of a list: the query and the database order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadStep {
    /// The rows it reads.
    pub query: Map<String, Value>,
    /// Their order.
    pub sort: Vec<SortTerm>,
}

pub(super) enum Combined {
    Condition(Value),
    Drop,
    Cannot,
}

pub(super) fn is_plain(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

/// `combineCondition`: a rank's condition on a field, read with the widget's own on the same
/// field as one condition both must hold.
pub(super) fn combine_condition(widget: Option<&Value>, rank: &Value) -> Combined {
    let Some(widget) = widget else {
        return Combined::Condition(rank.clone());
    };
    let rank_type = typed(rank).map(|(tag, _)| tag);
    let rank_values = |tag: &str| -> Vec<Value> {
        match typed(rank) {
            Some((t, map)) if t == tag => map
                .get("value")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    };
    if is_plain(widget) {
        if is_plain(rank) {
            return if widget == rank {
                Combined::Condition(widget.clone())
            } else {
                Combined::Drop
            };
        }
        return match rank_type {
            Some("Includes") => {
                if rank_values("Includes").contains(widget) {
                    Combined::Condition(widget.clone())
                } else {
                    Combined::Drop
                }
            }
            Some("IncludesNone") => {
                if rank_values("IncludesNone").contains(widget) {
                    Combined::Drop
                } else {
                    Combined::Condition(widget.clone())
                }
            }
            Some("IsNull") => Combined::Drop,
            Some("NotNull") => Combined::Condition(widget.clone()),
            _ => Combined::Cannot,
        };
    }
    if let Some(widget_values) = included_values(widget) {
        if is_plain(rank) {
            return if widget_values.contains(rank) {
                Combined::Condition(rank.clone())
            } else {
                Combined::Drop
            };
        }
        let as_includes = |values: Vec<Value>| json!({ "_type": "Includes", "value": values });
        return match rank_type {
            Some("Includes") => {
                let ranked = rank_values("Includes");
                let both: Vec<Value> = widget_values
                    .iter()
                    .filter(|v| ranked.contains(v))
                    .cloned()
                    .collect();
                if both.is_empty() {
                    Combined::Drop
                } else {
                    Combined::Condition(as_includes(both))
                }
            }
            Some("IncludesNone") => {
                let excluded = rank_values("IncludesNone");
                let rest: Vec<Value> = widget_values
                    .iter()
                    .filter(|v| !excluded.contains(v))
                    .cloned()
                    .collect();
                if rest.is_empty() {
                    Combined::Drop
                } else {
                    Combined::Condition(as_includes(rest))
                }
            }
            Some("IsNull") => Combined::Drop,
            Some("NotNull") => Combined::Condition(as_includes(widget_values.clone())),
            _ => Combined::Cannot,
        };
    }
    Combined::Cannot
}

pub(super) enum RankQuery {
    Query(Map<String, Value>),
    Empty,
    Cannot,
}

/// `getRankQuery`: the widget's query with one rank's conditions added.
pub(super) fn rank_query(query: &Map<String, Value>, rank: &Map<String, Value>) -> RankQuery {
    let mut ranked = query.clone();
    for (field, condition) in rank {
        match combine_condition(query.get(field), condition) {
            Combined::Cannot => return RankQuery::Cannot,
            Combined::Drop => return RankQuery::Empty,
            Combined::Condition(value) => {
                ranked.insert(field.clone(), value);
            }
        }
    }
    RankQuery::Query(ranked)
}

/// `getDashboardWidgetListReadSteps`: one read for a column the database orders, one per rank
/// (worst first, or best first ascending) for a status read rank by rank.
pub(super) fn list_read_steps(
    spec: &SortSpec,
    choice: &SortChoice,
    query: &Map<String, Value>,
) -> Vec<ReadStep> {
    let effective = effective_sort(spec, Some(choice.clone()));
    let Some(ranks) = spec
        .column(&effective.column)
        .and_then(|c| c.ranks.as_ref())
    else {
        return vec![ReadStep {
            query: query.clone(),
            sort: list_sort(spec, &effective),
        }];
    };
    let tie_break = build_sort(tie_break_entries(spec));
    let mut ordered: Vec<&Map<String, Value>> = ranks.ranks.iter().collect();
    if !effective.descending {
        ordered.reverse();
    }
    ordered.extend(ranks.unranked.iter());
    let mut steps = Vec::new();
    for rank in ordered {
        match rank_query(query, rank) {
            RankQuery::Cannot => {
                // The widget narrows this field in a way the ranks cannot be read within: read
                // the list in one go, in its tie-break order.
                return vec![ReadStep {
                    query: query.clone(),
                    sort: tie_break,
                }];
            }
            RankQuery::Empty => {}
            RankQuery::Query(ranked) => steps.push(ReadStep {
                query: ranked,
                sort: tie_break.clone(),
            }),
        }
    }
    steps
}
