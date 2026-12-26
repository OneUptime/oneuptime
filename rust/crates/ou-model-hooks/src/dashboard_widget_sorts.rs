//! The orders that the lists and tables of a dashboard can be shown in (`DashboardWidgetSorts`):
//! the columns of each widget, how the database orders the whole list by each, and the order the
//! widget has when nobody chose one. A dashboard that is saved is checked against it, and the
//! lists of a public dashboard are read by it.

use crate::dashboard::{dashboard_component_entries, with_dashboard_arguments_read};
use crate::js;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt;
use std::sync::LazyLock;

/// Longer than any order a widget can hold (`DASHBOARD_WIDGET_SORT_MAX_LENGTH`).
const MAX_LENGTH: usize = 256;

/// The registry of `DashboardWidgetSorts.ts`: `RustDashboardWidgetSorts.test.ts` writes the file
/// and keeps it the same.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registry {
    /// Tables whose columns are those of their own settings or of their query.
    sorted_by_own_columns: Vec<String>,
    widgets: HashMap<String, SortSpec>,
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    serde_json::from_str(include_str!("dashboard_widget_sorts.json")).unwrap_or_default()
});

/// A database order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum SortOrder {
    /// Ascending.
    #[serde(rename = "ASC")]
    Ascending,
    /// Descending.
    #[serde(rename = "DESC")]
    Descending,
}

impl SortOrder {
    /// The other way.
    pub fn flip(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

/// The column and direction a widget is sorted by, written `status:desc`
/// (`DashboardWidgetSortChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct SortChoice {
    /// The column's key.
    pub column: String,
    /// Whether descending: the worst, the newest or the highest first.
    pub descending: bool,
}

impl SortChoice {
    /// What `written` says, none when it is not a column and a direction
    /// (`parseDashboardWidgetSortChoice`). The column is all that stands before the last colon: the
    /// name of a table's own column may hold one.
    fn parse(written: &str) -> Option<Self> {
        if js::length(written) > MAX_LENGTH {
            return None;
        }
        let (column, direction) = written.rsplit_once(':')?;
        if js::trim(column).is_empty() {
            return None;
        }
        let descending = match js::trim(direction).to_lowercase().as_str() {
            "asc" => false,
            "desc" => true,
            _ => return None,
        };
        Some(Self {
            column: column.to_string(),
            descending,
        })
    }
}

impl TryFrom<String> for SortChoice {
    type Error = &'static str;

    fn try_from(written: String) -> Result<Self, Self::Error> {
        Self::parse(&written).ok_or("not a column and a direction")
    }
}

impl fmt::Display for SortChoice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let direction = if self.descending { "desc" } else { "asc" };
        write!(formatter, "{}:{direction}", self.column)
    }
}

/// A field the database orders a column by: one of the record's own, or a related record's
/// (`currentMonitorStatus.priority`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SortField {
    /// The field.
    pub path: String,
    /// The database order when the column is sorted descending.
    pub when_descending: SortOrder,
    /// Whether rows without a value come last both ways. Without it the database places them.
    #[serde(default)]
    pub nulls_last: bool,
    /// Whether it holds its order whichever way the column runs.
    #[serde(default)]
    pub both_ways: bool,
}

/// A status the database cannot order by what it means, read rank by rank: the conditions of each
/// rank's rows, the worst first, and those of the rows that come last both ways.
#[derive(Debug, Deserialize)]
pub struct SortRanks {
    /// The ranks, the worst first.
    pub ranks: Vec<Map<String, Value>>,
    /// The rest: no status yet, or one this version does not know.
    pub unranked: Vec<Map<String, Value>>,
}

/// A column a widget can be sorted by.
#[derive(Debug, Deserialize)]
pub struct SortColumn {
    /// What an order names it by.
    pub key: String,
    /// The fields the database orders it by, in order.
    #[serde(default)]
    pub fields: Vec<SortField>,
    /// Or the ranks it is read in.
    pub ranks: Option<SortRanks>,
}

/// How rows are ordered that the chosen column does not tell apart.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TieBreak {
    /// The field.
    pub path: String,
    /// Which way.
    pub order: SortOrder,
    /// Whether rows without a value come last.
    #[serde(default)]
    pub nulls_last: bool,
}

/// What a widget can be sorted by (`DashboardWidgetListSortSpec`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SortSpec {
    /// Its columns.
    pub columns: Vec<SortColumn>,
    /// The order it has when nobody chose one.
    pub default_sort: SortChoice,
    /// How rows are ordered that the chosen column does not tell apart.
    pub then_by: Vec<TieBreak>,
}

impl SortSpec {
    /// The column named `key`.
    pub fn column(&self, key: &str) -> Option<&SortColumn> {
        self.columns.iter().find(|column| column.key == key)
    }

    /// The order `written` says, none when it is not one of the widget's
    /// (`readDashboardWidgetSortChoiceForColumns`).
    pub fn choice(&self, written: Option<&Value>) -> Option<SortChoice> {
        SortChoice::parse(written?.as_str()?).filter(|choice| self.column(&choice.column).is_some())
    }

    /// Every order the widget can be saved with, as its arguments write it
    /// (`getDashboardWidgetSortValues`).
    fn written_choices(&self) -> Vec<String> {
        let both_ways =
            |column: &SortColumn| ["asc", "desc"].map(|way| format!("{}:{way}", column.key));
        self.columns.iter().flat_map(both_ways).collect()
    }
}

/// What a widget of the type `component_type` can be sorted by. `None` for one that does not sort,
/// that sorts by its own columns, or that this version does not know.
pub fn sort_spec(component_type: &str) -> Option<&'static SortSpec> {
    REGISTRY.widgets.get(component_type)
}

/// Why the widgets of a layout cannot be saved for their orders, none when they can
/// (`getDashboardWidgetSortsProblem`): a widget without the column would open in its own order, and
/// nobody would be told. A widget that does not sort or is not known is stored as it is sent.
pub(crate) fn widget_sorts_problem(layout: &Map<String, Value>) -> Option<String> {
    let entries = dashboard_component_entries(layout);
    entries.iter().enumerate().find_map(|(place, entry)| {
        let widget = with_dashboard_arguments_read(entry.as_object()?);
        let sort = widget.get("arguments")?.get("sort")?;
        if sort.is_null() || sort == "" {
            return None;
        }
        let component_type = widget.get("componentType")?.as_str()?;
        let must_be = what_it_must_be(component_type, sort)?;
        Some(format!(
            "dashboardViewConfig.components[{place}].arguments.sort must be {must_be}."
        ))
    })
}

/// What the order of a widget must be, when `sort` is none it can have.
fn what_it_must_be(component_type: &str, sort: &Value) -> Option<String> {
    if let Some(spec) = sort_spec(component_type) {
        if spec.choice(Some(sort)).is_some() {
            return None;
        }
        let choices = spec.written_choices();
        let (last, others) = choices.split_last()?;
        return Some(format!(
            "one of {} or {last}, or left out for the widget's own order ({})",
            others.join(", "),
            spec.default_sort
        ));
    }
    let mut tables = REGISTRY.sorted_by_own_columns.iter();
    let has_own_columns = tables.any(|table| table == component_type);
    if !has_own_columns || sort.as_str().and_then(SortChoice::parse).is_some() {
        return None;
    }
    Some(
        "a column and a direction, such as <column>:asc or <column>:desc, or left out for the widget's own order"
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What is said of the widgets of a layout.
    fn problem_of(widgets: &[(&str, Value)]) -> Option<String> {
        let components: Vec<Value> = widgets
            .iter()
            .map(|(component_type, arguments)| {
                json!({ "componentType": component_type, "arguments": arguments })
            })
            .collect();
        problem_in(&json!({ "components": components }))
    }

    fn problem_in(layout: &Value) -> Option<String> {
        widget_sorts_problem(&crate::dashboard::unwrap_dashboard_view_config(layout))
    }

    #[test]
    fn every_order_that_a_widget_has_is_saved() -> TestResult {
        let registry: Registry = serde_json::from_str(include_str!("dashboard_widget_sorts.json"))?;
        for component_type in ["MonitorList", "SecurityEventsList", "TraceTable"] {
            assert!(
                registry.widgets.contains_key(component_type),
                "{component_type}"
            );
        }
        for (component_type, spec) in &registry.widgets {
            assert!(
                spec.column(&spec.default_sort.column).is_some(),
                "{component_type}"
            );
            for sort in spec.written_choices() {
                assert_eq!(
                    problem_of(&[(component_type.as_str(), json!({ "sort": sort }))]),
                    None,
                    "{component_type} {sort}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn an_order_that_a_widget_does_not_have_is_refused_with_those_it_has() {
        assert_eq!(
            problem_of(&[
                ("IncidentList", json!({ "sort": "severity:desc" })),
                ("MonitorList", json!({ "sort": "phase:desc" })),
            ])
            .as_deref(),
            Some("dashboardViewConfig.components[1].arguments.sort must be one of name:asc, name:desc, status:asc, status:desc, type:asc or type:desc, or left out for the widget's own order (name:asc).")
        );
        for sort in [
            json!("status"),
            json!("status:worst"),
            json!("STATUS:desc"),
            json!(":desc"),
            json!(5),
            json!(["status", "desc"]),
            json!({ "column": "status", "direction": "desc" }),
        ] {
            let problem =
                problem_of(&[("MonitorList", json!({ "sort": sort }))]).unwrap_or_default();
            assert!(
                problem
                    .starts_with("dashboardViewConfig.components[0].arguments.sort must be one of"),
                "{sort}: {problem}"
            );
        }
        assert_eq!(
            problem_of(&[("MonitorList", json!({ "sort": "status: DESC " }))]),
            None
        );
    }

    #[test]
    fn a_table_can_be_sorted_by_any_column_of_its_own() {
        for table in ["Table", "DataSourceTable"] {
            for sort in ["col:3f2a:desc", "Total Revenue:asc"] {
                assert_eq!(
                    problem_of(&[(table, json!({ "sort": sort }))]),
                    None,
                    "{table} {sort}"
                );
            }
            let too_long = json!(format!("{}:asc", "x".repeat(MAX_LENGTH)));
            for sort in [json!("revenue"), json!("revenue:down"), json!(12), too_long] {
                assert_eq!(
                    problem_of(&[(table, json!({ "sort": sort }))]).as_deref(),
                    Some("dashboardViewConfig.components[0].arguments.sort must be a column and a direction, such as <column>:asc or <column>:desc, or left out for the widget's own order."),
                    "{table} {sort}"
                );
            }
        }
    }

    #[test]
    fn a_widget_without_an_order_or_that_does_not_sort_is_stored_as_it_is_sent() {
        assert_eq!(
            problem_of(&[
                ("MonitorList", json!({})),
                ("MonitorList", json!({ "sort": null })),
                ("MonitorList", json!({ "sort": "" })),
                ("MonitorList", json!([])),
                ("MonitorList", json!("status:sideways")),
                ("Chart", json!({ "sort": "anything" })),
                ("AWidgetOfTheNextRelease", json!({ "sort": "x:sideways" })),
            ]),
            None
        );
        let no_widgets = json!({ "components": ["text", null, { "componentType": "MonitorList" }, { "arguments": { "sort": "x" } }] });
        assert_eq!(problem_in(&no_widgets), None);
    }

    #[test]
    fn the_orders_are_read_however_a_layout_is_written() -> TestResult {
        let widget = json!({ "componentType": "HostList", "arguments": { "sort": "cpu:desc" } });
        let layout = json!({ "components": [widget] });
        let arguments_as_text = json!({
            "componentType": "HostList",
            "arguments": serde_json::to_string(&widget["arguments"])?,
        });
        for written in [
            layout.clone(),
            json!({ "_type": "DashboardViewConfig", "value": layout }),
            Value::String(serde_json::to_string(&layout)?),
            json!({ "components": [{ "_type": "DashboardComponent", "value": widget }] }),
            json!({ "components": [arguments_as_text] }),
        ] {
            let problem = problem_in(&written).unwrap_or_default();
            assert!(problem.starts_with("dashboardViewConfig.components[0].arguments.sort must be one of name:asc, name:desc, status:asc"), "{written}: {problem}");
        }
        Ok(())
    }
}
