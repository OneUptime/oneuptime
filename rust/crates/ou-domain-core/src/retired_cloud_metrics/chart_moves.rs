//! Dashboard charts and SLOs moved off the metrics their clouds deprecate (#9980, Node's
//! `Utils/Metrics/RetiredCloudMetricChartMoves`), as monitors are ([`super::moves`]).
//!
//! A dashboard's widgets and an SLO hold a query of Cosmos DB's ServerSideLatency or Pub/Sub's
//! `send_message_operation_count` in shapes of their own. Each is read into a
//! [`RetiredCloudMetricRead`] and moved by the monitors' one rule:
//!
//! - a Chart's queries (`metricQueryConfig`, `metricQueryConfigs`), the threshold lines drawn
//!   on each and its formulas; a Value's and a Gauge's query, its warning and critical
//!   thresholds and a gauge's range; a Table's metric columns, their thresholds and unit, its
//!   formula columns, the widget's filter and group-by, and its older queries; the numbers a
//!   Value's and a column's value mappings are about;
//! - an SLO's metric (`metricQueryConfig`): its name, and a histogram's good value 60 times
//!   what it was. Its filters are text: one that names a response code keeps it where it is,
//!   and a Cosmos DB account's latency is chosen by what the account its filter names
//!   reported.
//!
//! A dashboard is read as every board reads it (`StoredDashboardViewConfig`): in whatever
//! shape it was stored, and moved on the config handed in. Pure: the caller writes and tells
//! ([`super::job`]).

use super::moves::{
    filter_data_path, formulas_of, get_retired_cloud_metric, move_retired_cloud_metric_reads,
    read_query_config, EvidenceOf, FormulaSlot, RetiredCloudMetricOutcome, RetiredCloudMetricQuery,
    RetiredCloudMetricRead, ThresholdSlot,
};
use super::slo_search::parse_slo_metric_search;
use super::slots::{Path, Slot};
use crate::telemetry_search::SearchValueOperator;
use ou_model_hooks::dashboard::{
    dashboard_component_entries, unwrap_dashboard_view_config, with_dashboard_arguments_read,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};

/// The dashboard component types that read metrics, as stored (in lower case).
const CHART: &str = "chart";
const VALUE: &str = "value";
const GAUGE: &str = "gauge";
const TABLE: &str = "table";
const TABLE_METRIC_COLUMN: &str = "metric";
const TABLE_FORMULA_COLUMN: &str = "formula";

/// A stored dashboard's entries, in order, as every board reads them (`readEntries`): each
/// widget with its arguments written as JSON text read as the object they say; junk entries as
/// they are.
fn read_entries(config: &Map<String, Value>) -> Vec<Value> {
    dashboard_component_entries(config)
        .into_iter()
        .map(|entry| match entry {
            Value::Object(widget) => Value::Object(with_dashboard_arguments_read(&widget)),
            other => other,
        })
        .collect()
}

/// A widget's type, trimmed and in lower case (`getComponentType`).
fn component_type(root: &Value, component: &Path) -> String {
    component
        .field(root, "componentType")
        .and_then(Value::as_str)
        .map(|kind| js::trim(kind).to_lowercase())
        .unwrap_or_default()
}

/// The thresholds `keys` name on `holder`, each a threshold of the metric's (`thresholdsOn`):
/// none when `holder` is no object.
fn thresholds_on(root: &Value, holder: &Path, keys: &[&str]) -> Vec<ThresholdSlot> {
    if holder.record(root).is_none() {
        return Vec::new();
    }
    keys.iter()
        .map(|key| ThresholdSlot::of(Slot::new(holder.clone(), key)))
        .collect()
}

/// A query's own threshold lines, as a chart draws them (`queryThresholds`).
fn query_thresholds(root: &Value, query: &Path) -> Vec<ThresholdSlot> {
    thresholds_on(root, query, &["warningThreshold", "criticalThreshold"])
}

/// The numbers the value mappings of a widget, or of a table's column, are about (#22006):
/// compared with the metric's values as thresholds are (`valueMappingThresholds`). A mapping's
/// word is no number, and stays.
fn value_mapping_thresholds(root: &Value, holder: &Path) -> Vec<ThresholdSlot> {
    holder
        .key("valueMappings")
        .records_of(root, "mappings")
        .iter()
        .flat_map(|mapping| thresholds_on(root, mapping, &["value", "from", "to"]))
        .collect()
}

/// The query configs of a widget's `keys`, in order, each a query of its own (`queriesOf`).
fn queries_of(root: &Value, args: &Path, keys: &[&str]) -> Vec<Path> {
    let mut queries = Vec::new();
    for key in keys {
        let at = args.key(key);
        let candidates = match at.get(root) {
            Some(Value::Array(items)) => (0..items.len()).map(|index| at.index(index)).collect(),
            Some(_) => vec![at],
            None => Vec::new(),
        };
        queries.extend(
            candidates
                .into_iter()
                .filter(|query| filter_data_path(root, query).is_some()),
        );
    }
    queries
}

/// `readQueries`.
fn read_queries(
    root: &Value,
    args: &Path,
    keys: &[&str],
    thresholds: impl Fn(&Path) -> Vec<ThresholdSlot>,
    formulas: &[FormulaSlot],
) -> Vec<RetiredCloudMetricRead> {
    queries_of(root, args, keys)
        .iter()
        .filter_map(|query| read_query_config(root, query, thresholds(query), formulas.to_vec()))
        .collect()
}

/// A chart's queries, as a table may still hold them too (`readChartQueries`).
fn read_chart_queries(root: &Value, args: &Path) -> Vec<RetiredCloudMetricRead> {
    let formulas = formulas_of(root, &args.records_of(root, "metricFormulaConfigs"));
    read_queries(
        root,
        args,
        &["metricQueryConfig", "metricQueryConfigs"],
        |query| query_thresholds(root, query),
        &formulas,
    )
}

/// A table's metric columns, with its formula columns and the widget's filter and group-by
/// (`readTableColumns`).
fn read_table_columns(root: &Value, args: &Path) -> Vec<RetiredCloudMetricRead> {
    let columns = args.records_of(root, "columns");
    let kind_of = |column: &Path| {
        let kind = column.field(root, "kind");
        let kind = if js::is_falsy(kind) {
            String::new()
        } else {
            kind.map(js::to_string).unwrap_or_default()
        };
        js::trim(&kind).to_lowercase()
    };
    let variable_of = |column: &Path| {
        column
            .field(root, "variable")
            .and_then(Value::as_str)
            .filter(|variable| !variable.is_empty())
            .map(str::to_string)
    };
    let formulas: Vec<FormulaSlot> = columns
        .iter()
        .filter(|column| kind_of(column) == TABLE_FORMULA_COLUMN)
        .map(|column| FormulaSlot {
            slot: Slot::new(column.clone(), "formula"),
            alias: variable_of(column),
        })
        .collect();
    // The widget's group-by, either shape: every column is split by it.
    let mut split_by: Vec<Value> = match args.field(root, "groupByAttributes") {
        Some(Value::Array(groups)) => groups
            .iter()
            .map(|group| group.get("key").cloned().unwrap_or(Value::Null))
            .collect(),
        _ => Vec::new(),
    };
    if let Some(Value::Array(keys)) = args.field(root, "groupByAttributeKeys") {
        split_by.extend(keys.iter().cloned());
    }
    let attributes = args
        .field(root, "attributeFilters")
        .cloned()
        .unwrap_or(Value::Null);
    let mut reads = Vec::new();
    for column in &columns {
        let name = column.field(root, "metricName");
        let Some(metric) = get_retired_cloud_metric(name) else {
            continue;
        };
        if kind_of(column) != TABLE_METRIC_COLUMN {
            continue;
        }
        let mut thresholds =
            thresholds_on(root, &column.key("thresholds"), &["warning", "critical"]);
        thresholds.extend(value_mapping_thresholds(root, column));
        reads.push(RetiredCloudMetricRead {
            metric,
            metric_variable: variable_of(column),
            metric_name: name.and_then(Value::as_str).unwrap_or_default().to_string(),
            name: Slot::new(column.clone(), "metricName"),
            attributes: attributes.clone(),
            split_by: split_by.clone(),
            aggregation: column.field(root, "aggregation").cloned(),
            legend_unit: Some(Slot::new(column.clone(), "unit")),
            thresholds,
            formulas: formulas.clone(),
            filter_words: Vec::new(),
        });
    }
    reads
}

/// Each read of a deprecated metric of one dashboard widget (`readComponent`).
fn read_component(root: &Value, component: &Path) -> Vec<RetiredCloudMetricRead> {
    let args = component.key("arguments");
    if args.record(root).is_none() {
        return Vec::new();
    }
    let with_args = |query: &Path, keys: &[&str]| {
        let mut thresholds = query_thresholds(root, query);
        thresholds.extend(thresholds_on(root, &args, keys));
        thresholds
    };
    match component_type(root, component).as_str() {
        CHART => read_chart_queries(root, &args),
        VALUE => read_queries(
            root,
            &args,
            &["metricQueryConfig"],
            |query| {
                let mut thresholds = with_args(query, &["warningThreshold", "criticalThreshold"]);
                thresholds.extend(value_mapping_thresholds(root, &args));
                thresholds
            },
            &[],
        ),
        GAUGE => read_queries(
            root,
            &args,
            &["metricQueryConfig"],
            |query| {
                with_args(
                    query,
                    &[
                        "warningThreshold",
                        "criticalThreshold",
                        "minValue",
                        "maxValue",
                    ],
                )
            },
            &[],
        ),
        TABLE => {
            let mut reads = read_table_columns(root, &args);
            reads.extend(read_chart_queries(root, &args));
            reads
        }
        _ => Vec::new(),
    }
}

/// Every query of a stored dashboard that reads a metric its cloud deprecates, in order
/// (`findRetiredCloudMetricQueriesOfDashboard`), read without changing what was handed in.
pub fn find_retired_cloud_metric_queries_of_dashboard(
    dashboard_view_config: &Value,
) -> Vec<RetiredCloudMetricQuery> {
    let widgets = Value::Array(
        read_entries(&unwrap_dashboard_view_config(dashboard_view_config))
            .into_iter()
            .filter(Value::is_object)
            .collect(),
    );
    let count = widgets.as_array().map_or(0, Vec::len);
    (0..count)
        .flat_map(|index| read_component(&widgets, &Path::root().index(index)))
        .map(|read| read.query())
        .collect()
}

/// Every query of a stored dashboard that reads a metric its cloud deprecates, moved as a
/// monitor's would be (`moveRetiredCloudMetricQueriesOfDashboard`), written on the view config
/// handed in: before a move, its widget list is written on it as every board reads it - a
/// list of widgets, each with its arguments an object - so a move is written on what the
/// caller writes, whichever shape a widget was stored in (`getComponentsToMove`). A config
/// handed in as text is read, and moved on a copy the caller does not keep.
pub fn move_retired_cloud_metric_queries_of_dashboard(
    dashboard_view_config: &mut Value,
    evidence_of: &EvidenceOf<'_>,
) -> RetiredCloudMetricOutcome {
    let mut config = unwrap_dashboard_view_config(dashboard_view_config);
    let entries = read_entries(&config);
    let widgets: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.is_object())
        .map(|(index, _)| index)
        .collect();
    if widgets.is_empty() {
        return RetiredCloudMetricOutcome::default();
    }
    let mut detached: Option<Value> = None;
    let components = match &mut *dashboard_view_config {
        // A bare widget list: it holds the widgets themselves.
        Value::Array(items) => {
            *items = entries;
            Path::root()
        }
        // The config itself: its widget list is written on it.
        Value::Object(handed_in) if *handed_in == config => {
            handed_in.insert("components".to_string(), Value::Array(entries));
            Path::root().key("components")
        }
        // Opened out of an envelope: it now holds the config the widgets are on.
        Value::Object(handed_in) => {
            config.insert("components".to_string(), Value::Array(entries));
            handed_in.insert("value".to_string(), Value::Object(config));
            Path::root().key("value").key("components")
        }
        _ => {
            config.insert("components".to_string(), Value::Array(entries));
            detached = Some(Value::Object(config));
            Path::root().key("components")
        }
    };
    let root = match detached.as_mut() {
        Some(copy) => copy,
        None => dashboard_view_config,
    };
    let reads: Vec<RetiredCloudMetricRead> = widgets
        .iter()
        .flat_map(|index| read_component(root, &components.index(*index)))
        .collect();
    move_retired_cloud_metric_reads(root, &reads, evidence_of)
}

/// An SLO filter's attributes, when it is only `@key:value` terms (`readSloFilterAttributes`):
/// else an attribute filter that is not text, so nothing is guessed of the account it reads.
fn read_slo_filter_attributes(filter: Option<&Value>) -> Value {
    let Some(text) = filter
        .and_then(Value::as_str)
        .filter(|text| !js::trim(text).is_empty())
    else {
        return json!({});
    };
    let not_text = || json!({ "filter": { "text": text } });
    let parsed = parse_slo_metric_search(Some(text));
    let mut attributes = Map::new();
    for term in &parsed.terms {
        if term.predicate.operator != SearchValueOperator::Equals {
            return not_text();
        }
        attributes.insert(
            term.key.clone(),
            Value::String(term.predicate.value.clone()),
        );
    }
    if parsed.has_problem || parsed.terms.iter().any(|term| term.key.is_empty()) {
        return not_text();
    }
    Value::Object(attributes)
}

/// An SLO's metric read (`getSloRead`), of its `metricQueryConfig`.
fn slo_read(config: &Value) -> Option<RetiredCloudMetricRead> {
    let record = config.as_object()?;
    let name = record.get("metricName");
    let metric = get_retired_cloud_metric(name)?;
    let filter_words = [record.get("filter"), record.get("goodFilter")]
        .into_iter()
        .filter_map(|words| words.and_then(Value::as_str))
        .filter(|words| !js::trim(words).is_empty())
        .map(str::to_string)
        .collect();
    Some(RetiredCloudMetricRead {
        metric,
        metric_variable: None,
        metric_name: name.and_then(Value::as_str).unwrap_or_default().to_string(),
        name: Slot::new(Path::root(), "metricName"),
        attributes: read_slo_filter_attributes(record.get("filter")),
        split_by: Vec::new(),
        aggregation: None,
        legend_unit: None,
        thresholds: thresholds_on(config, &Path::root(), &["goodAtOrUnder"]),
        formulas: Vec::new(),
        filter_words,
    })
}

/// An SLO's metric, when it reads one its cloud deprecates
/// (`findRetiredCloudMetricQueryOfSlo`).
pub fn find_retired_cloud_metric_query_of_slo(
    metric_query_config: &Value,
) -> Option<RetiredCloudMetricQuery> {
    slo_read(metric_query_config).map(|read| read.query())
}

/// An SLO's metric, moved as a monitor's query would be when it reads one its cloud
/// deprecates (`moveRetiredCloudMetricQueryOfSlo`), written on the config handed in.
pub fn move_retired_cloud_metric_query_of_slo(
    metric_query_config: &mut Value,
    evidence_of: &EvidenceOf<'_>,
) -> RetiredCloudMetricOutcome {
    let reads: Vec<RetiredCloudMetricRead> = slo_read(metric_query_config).into_iter().collect();
    move_retired_cloud_metric_reads(metric_query_config, &reads, evidence_of)
}

#[cfg(test)]
mod tests {
    use super::super::moves::tests::topic;
    use super::super::moves::{
        CosmosConnectionMode, CosmosLatencyEvidence, FormulaChange, RetiredCloudMetric,
        RetiredCloudMetricKept, RetiredCloudMetricKeptReason, RetiredCloudMetricMove,
        ThresholdChange, PUBSUB_MESSAGES_PUBLISHED_METRIC, PUBSUB_PUBLISH_OPERATIONS_METRIC,
    };
    use super::*;

    const COSMOS_ID: &str = "/subscriptions/3f2b8c1e-5a6d-4e7f-9a0b-1c2d3e4f5a6b/resourceGroups/rg-prod/providers/Microsoft.DocumentDB/databaseAccounts/orders-db";
    const COSMOS_LATENCY: &str = "azure_serversidelatency_average";

    #[derive(Debug, Default)]
    struct Query<'a> {
        metric_name: &'a str,
        variable: Option<&'a str>,
        attributes: Option<Value>,
        group_by: Vec<&'a str>,
        aggregation: Option<&'a str>,
        legend_unit: Option<&'a str>,
        warning: Option<f64>,
        critical: Option<f64>,
    }

    impl Query<'_> {
        fn json(&self) -> Value {
            let mut alias = json!({
                "metricVariable": self.variable.unwrap_or("a"),
                "title": "Published",
            });
            if let Some(unit) = self.legend_unit {
                alias["legendUnit"] = json!(unit);
            }
            let mut query = json!({
                "metricAliasData": alias,
                "metricQueryData": {
                    "filterData": {
                        "metricName": self.metric_name,
                        "attributes": self.attributes.clone().unwrap_or_else(|| json!({})),
                        "aggegationType": self.aggregation.unwrap_or("Avg"),
                    },
                    "groupByAttributeKeys": self.group_by,
                },
            });
            if let Some(warning) = self.warning {
                query["warningThreshold"] = json!(warning);
            }
            if let Some(critical) = self.critical {
                query["criticalThreshold"] = json!(critical);
            }
            query
        }
    }

    fn query(metric_name: &str) -> Value {
        Query {
            metric_name,
            ..Query::default()
        }
        .json()
    }

    fn formula(text: &str) -> Value {
        json!({
            "metricAliasData": { "metricVariable": "f" },
            "metricFormulaData": { "metricFormula": text },
        })
    }

    fn component(component_type: &str, args: Value) -> Value {
        json!({
            "_type": "DashboardComponent",
            "componentId": { "_type": "ObjectID", "value": format!("{component_type}-1") },
            "componentType": component_type,
            "topInDashboardUnits": 0,
            "leftInDashboardUnits": 0,
            "widthInDashboardUnits": 6,
            "heightInDashboardUnits": 3,
            "minWidthInDashboardUnits": 3,
            "minHeightInDashboardUnits": 3,
            "arguments": args,
        })
    }

    fn board(components: Vec<Value>) -> Value {
        json!({
            "_type": "DashboardViewConfig",
            "components": components,
            "heightInDashboardUnits": 12,
        })
    }

    fn args_of(view_config: &Value, index: usize) -> &Value {
        &view_config["components"][index]["arguments"]
    }

    fn metric_name_of(query: &Value) -> &Value {
        &query["metricQueryData"]["filterData"]["metricName"]
    }

    fn move_board(
        view_config: &mut Value,
        evidence: Option<CosmosLatencyEvidence>,
    ) -> RetiredCloudMetricOutcome {
        move_retired_cloud_metric_queries_of_dashboard(view_config, &|_| evidence)
    }

    fn evidence(direct_points: i64, gateway_points: i64) -> Option<CosmosLatencyEvidence> {
        Some(CosmosLatencyEvidence {
            direct_points,
            gateway_points,
            is_gateway_only: false,
        })
    }

    #[test]
    fn a_chart_of_the_publish_operations_draws_the_messages_published_a_minute() {
        let mut view_config = board(vec![component(
            "Chart",
            json!({
                "chartTitle": "Orders published",
                "metricQueryConfigs": [Query {
                    metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                    attributes: Some(topic()),
                    legend_unit: Some("/s"),
                    warning: Some(5.0),
                    critical: Some(12.5),
                    ..Query::default()
                }
                .json()],
                "metricFormulaConfigs": [formula("$a * 100")],
            }),
        )]);
        let outcome = move_board(&mut view_config, None);
        assert!(outcome.kept.is_empty());
        assert_eq!(
            outcome.moved,
            vec![RetiredCloudMetricMove {
                metric: RetiredCloudMetric::PubSubPublishOperations,
                metric_variable: Some("a".to_string()),
                from: PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
                to: PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string(),
                thresholds: vec![
                    ThresholdChange {
                        from: 5.0,
                        to: 300.0
                    },
                    ThresholdChange {
                        from: 12.5,
                        to: 750.0
                    },
                ],
                formulas: vec![FormulaChange {
                    alias: Some("f".to_string()),
                    from: "$a * 100".to_string(),
                    to: "($a / 60) * 100".to_string(),
                }],
                connection_mode: None,
                also_reported: None,
            }]
        );
        let args = args_of(&view_config, 0);
        let moved = &args["metricQueryConfigs"][0];
        assert_eq!(metric_name_of(moved), PUBSUB_MESSAGES_PUBLISHED_METRIC);
        assert_eq!(
            moved["metricQueryData"]["filterData"]["attributes"],
            topic()
        );
        assert_eq!(
            moved["metricQueryData"]["filterData"]["aggegationType"],
            "Avg"
        );
        assert_eq!(
            moved["metricAliasData"],
            json!({ "metricVariable": "a", "title": "Published" })
        );
        assert_eq!(moved["warningThreshold"], 300);
        assert_eq!(moved["criticalThreshold"], 750);
        assert_eq!(
            args["metricFormulaConfigs"][0]["metricFormulaData"]["metricFormula"],
            "($a / 60) * 100"
        );
        assert_eq!(args["chartTitle"], "Orders published");
    }

    #[test]
    fn an_older_chart_s_single_query_moves_too_and_a_query_of_another_metric_stays() {
        let mut view_config = board(vec![component(
            "Chart",
            json!({
                "metricQueryConfig": query(PUBSUB_PUBLISH_OPERATIONS_METRIC),
                "metricQueryConfigs": [Query {
                    metric_name: "pubsub.googleapis.com/topic/byte_cost",
                    variable: Some("b"),
                    ..Query::default()
                }
                .json()],
            }),
        )]);
        assert_eq!(move_board(&mut view_config, None).moved.len(), 1);
        let args = args_of(&view_config, 0);
        assert_eq!(
            metric_name_of(&args["metricQueryConfig"]),
            PUBSUB_MESSAGES_PUBLISHED_METRIC
        );
        assert_eq!(
            metric_name_of(&args["metricQueryConfigs"][0]),
            "pubsub.googleapis.com/topic/byte_cost"
        );
    }

    #[test]
    fn a_chart_split_by_response_code_or_class_a_count_or_an_unreadable_formula_stays() {
        let mut one_class = topic();
        one_class["response_class"] = json!("success");
        for (mut view_config, reason) in [
            (
                board(vec![component(
                    "Chart",
                    json!({ "metricQueryConfigs": [Query {
                        metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                        group_by: vec!["response_code"],
                        ..Query::default()
                    }.json()] }),
                )]),
                RetiredCloudMetricKeptReason::ResponseCode,
            ),
            (
                board(vec![component(
                    "Chart",
                    json!({ "metricQueryConfigs": [Query {
                        metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                        attributes: Some(one_class.clone()),
                        ..Query::default()
                    }.json()] }),
                )]),
                RetiredCloudMetricKeptReason::ResponseCode,
            ),
            (
                board(vec![component(
                    "Chart",
                    json!({ "metricQueryConfigs": [Query {
                        metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                        aggregation: Some("Count"),
                        ..Query::default()
                    }.json()] }),
                )]),
                RetiredCloudMetricKeptReason::PointCount,
            ),
            (
                board(vec![component(
                    "Chart",
                    json!({
                        "metricQueryConfigs": [query(PUBSUB_PUBLISH_OPERATIONS_METRIC)],
                        "metricFormulaConfigs": [formula("$a * (100")],
                    }),
                )]),
                RetiredCloudMetricKeptReason::Formula,
            ),
        ] {
            let before = view_config.clone();
            let outcome = move_board(&mut view_config, None);
            assert!(outcome.moved.is_empty());
            assert_eq!(
                outcome.kept,
                vec![RetiredCloudMetricKept {
                    metric: RetiredCloudMetric::PubSubPublishOperations,
                    metric_variable: Some("a".to_string()),
                    metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
                    reason,
                    replacements: vec![PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string()],
                }]
            );
            assert_eq!(view_config, before);
        }
    }

    #[test]
    fn a_chart_moved_once_moves_nothing_again() {
        let mut view_config = board(vec![component(
            "Chart",
            json!({ "metricQueryConfigs": [Query {
                metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                warning: Some(5.0),
                ..Query::default()
            }.json()] }),
        )]);
        move_board(&mut view_config, None);
        let after = view_config.clone();
        assert_eq!(
            move_board(&mut view_config, None),
            RetiredCloudMetricOutcome::default()
        );
        assert_eq!(view_config, after);
    }

    #[test]
    fn a_value_s_thresholds_and_a_gauge_s_range_are_60_times_what_they_were() {
        let mut value = board(vec![component(
            "Value",
            json!({
                "title": "Published",
                "metricQueryConfig": query(PUBSUB_PUBLISH_OPERATIONS_METRIC),
                "warningThreshold": 2,
                "criticalThreshold": 0.5,
            }),
        )]);
        assert_eq!(
            move_board(&mut value, None).moved[0].thresholds,
            vec![
                ThresholdChange {
                    from: 2.0,
                    to: 120.0
                },
                ThresholdChange {
                    from: 0.5,
                    to: 30.0
                },
            ]
        );
        let args = args_of(&value, 0);
        assert_eq!(
            (
                &args["warningThreshold"],
                &args["criticalThreshold"],
                &args["title"]
            ),
            (&json!(120), &json!(30), &json!("Published"))
        );

        let mut gauge = board(vec![component(
            "Gauge",
            json!({
                "gaugeTitle": "Published",
                "metricQueryConfig": query(PUBSUB_PUBLISH_OPERATIONS_METRIC),
                "minValue": 0,
                "maxValue": 50,
                "warningThreshold": 30,
            }),
        )]);
        move_board(&mut gauge, None);
        let args = args_of(&gauge, 0);
        assert_eq!(args["minValue"], 0);
        assert_eq!(args["maxValue"], 3000);
        assert_eq!(args["warningThreshold"], 1800);
        assert_eq!(args.get("criticalThreshold"), None);
    }

    #[test]
    fn the_numbers_a_value_s_mappings_are_about_move_with_its_thresholds_and_its_words_stay() {
        let mut value = board(vec![component(
            "Value",
            json!({
                "metricQueryConfig": query(PUBSUB_PUBLISH_OPERATIONS_METRIC),
                "valueMappings": {
                    "mappings": [
                        { "match": "Value", "value": "2", "text": "Two" },
                        { "match": "Range", "from": 0, "to": 1.5, "color": "#16a34a" },
                        { "match": "Range", "from": 4, "text": "Busy" },
                        { "match": "Value", "value": "failed", "text": "Failed" },
                        { "match": "NoData", "text": "Quiet" },
                    ],
                    "isValueShown": true,
                },
            }),
        )]);
        move_board(&mut value, None);
        assert_eq!(
            args_of(&value, 0)["valueMappings"],
            json!({
                "mappings": [
                    { "match": "Value", "value": "120", "text": "Two" },
                    { "match": "Range", "from": 0, "to": 90, "color": "#16a34a" },
                    { "match": "Range", "from": 240, "text": "Busy" },
                    { "match": "Value", "value": "failed", "text": "Failed" },
                    { "match": "NoData", "text": "Quiet" },
                ],
                "isValueShown": true,
            })
        );
    }

    fn table(extra: Value) -> Value {
        let mut args = json!({
            "tableTitle": "Topics",
            "groupByAttributes": [{ "key": "resource.topic_id", "header": "Topic" }],
            "columns": [
                {
                    "id": "c1",
                    "variable": "a",
                    "header": "Published",
                    "kind": "Metric",
                    "metricName": PUBSUB_PUBLISH_OPERATIONS_METRIC,
                    "aggregation": "Avg",
                    "unit": "1/s",
                    "thresholds": { "warning": 2, "critical": 4, "direction": "HigherIsWorse" },
                    "valueMappings": { "mappings": [{ "match": "Range", "from": 5, "to": 6 }] },
                },
                { "id": "c2", "variable": "b", "header": "Share", "kind": "Formula", "formula": "a / 2" },
            ],
        });
        if let (Some(args), Some(extra)) = (args.as_object_mut(), extra.as_object()) {
            args.extend(extra.clone());
        }
        board(vec![component("Table", args)])
    }

    #[test]
    fn a_table_s_metric_column_reads_the_count_a_minute_and_its_formula_column_divides_it() {
        let mut view_config = table(json!({}));
        let outcome = move_board(&mut view_config, None);
        assert!(outcome.kept.is_empty());
        let columns = &args_of(&view_config, 0)["columns"];
        assert_eq!(
            columns[0],
            json!({
                "id": "c1",
                "variable": "a",
                "header": "Published",
                "kind": "Metric",
                "metricName": PUBSUB_MESSAGES_PUBLISHED_METRIC,
                "aggregation": "Avg",
                "thresholds": { "warning": 120, "critical": 240, "direction": "HigherIsWorse" },
                "valueMappings": { "mappings": [{ "match": "Range", "from": 300, "to": 360 }] },
            })
        );
        assert_eq!(columns[1]["formula"], "(a / 60) / 2");
    }

    #[test]
    fn a_table_split_or_filtered_by_response_code_stays_and_one_that_counts_points_too() {
        let reason = |extra: Value| {
            move_board(&mut table(extra), None)
                .kept
                .first()
                .map(|kept| kept.reason)
        };
        assert_eq!(
            reason(json!({ "groupByAttributes": [{ "key": "response_code" }] })),
            Some(RetiredCloudMetricKeptReason::ResponseCode)
        );
        assert_eq!(
            reason(json!({ "groupByAttributeKeys": ["Response_Class"] })),
            Some(RetiredCloudMetricKeptReason::ResponseCode)
        );
        assert_eq!(
            reason(json!({ "attributeFilters": { "response_code": "success" } })),
            Some(RetiredCloudMetricKeptReason::ResponseCode)
        );
        let mut counted = table(json!({}));
        counted["components"][0]["arguments"]["columns"][0]["aggregation"] = json!("Count");
        assert_eq!(
            move_board(&mut counted, None).kept[0].reason,
            RetiredCloudMetricKeptReason::PointCount
        );
    }

    #[test]
    fn a_table_s_queries_are_found_with_the_widget_s_filter() {
        assert_eq!(
            find_retired_cloud_metric_queries_of_dashboard(&table(
                json!({ "attributeFilters": topic() })
            )),
            vec![RetiredCloudMetricQuery {
                metric: RetiredCloudMetric::PubSubPublishOperations,
                metric_variable: Some("a".to_string()),
                metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
                attributes: topic(),
            }]
        );
    }

    fn cosmos_chart() -> Value {
        board(vec![component(
            "Chart",
            json!({ "metricQueryConfigs": [Query {
                metric_name: COSMOS_LATENCY,
                attributes: Some(json!({ "azuremonitor.resource_id": COSMOS_ID })),
                warning: Some(40.0),
                ..Query::default()
            }.json()] }),
        )])
    }

    #[test]
    fn a_cosmos_db_chart_reads_the_latency_the_account_reports_its_thresholds_as_they_were() {
        let mut view_config = cosmos_chart();
        let asked = std::cell::RefCell::new(Vec::new());
        let outcome = move_retired_cloud_metric_queries_of_dashboard(&mut view_config, &|query| {
            asked.borrow_mut().push(query.clone());
            evidence(0, 30)
        });
        assert_eq!(
            asked.into_inner(),
            vec![RetiredCloudMetricQuery {
                metric: RetiredCloudMetric::CosmosServerSideLatency,
                metric_variable: Some("a".to_string()),
                metric_name: COSMOS_LATENCY.to_string(),
                attributes: json!({ "azuremonitor.resource_id": COSMOS_ID }),
            }]
        );
        assert_eq!(
            outcome.moved[0].connection_mode,
            Some(CosmosConnectionMode::Gateway)
        );
        let moved = &args_of(&view_config, 0)["metricQueryConfigs"][0];
        assert_eq!(
            metric_name_of(moved),
            "azure_serversidelatencygateway_average"
        );
        assert_eq!(moved["warningThreshold"], 40.0);
    }

    #[test]
    fn a_cosmos_db_chart_of_an_account_that_reported_neither_stays_and_moves_later() {
        let mut view_config = cosmos_chart();
        assert_eq!(
            move_board(&mut view_config, None).kept[0].reason,
            RetiredCloudMetricKeptReason::ConnectionModeUnknown
        );
        assert_eq!(
            move_board(&mut view_config, evidence(3, 0)).moved[0].to,
            "azure_serversidelatencydirect_average"
        );
    }

    #[test]
    fn widgets_of_other_kinds_and_a_board_of_none_are_left_alone() {
        let mut view_config = board(vec![
            component("Text", json!({ "text": PUBSUB_PUBLISH_OPERATIONS_METRIC })),
            component("LogChart", json!({ "title": COSMOS_LATENCY })),
            component("Chart", json!({})),
            json!({ "componentType": "Chart" }),
        ]);
        let before = view_config.clone();
        assert!(find_retired_cloud_metric_queries_of_dashboard(&view_config).is_empty());
        assert_eq!(
            move_board(&mut view_config, None),
            RetiredCloudMetricOutcome::default()
        );
        // Its widgets were read as they were stored: written back as they were.
        assert_eq!(view_config, before);
        for nothing in [Value::Null, json!("text"), json!([]), json!({})] {
            assert!(find_retired_cloud_metric_queries_of_dashboard(&nothing).is_empty());
        }
    }

    #[test]
    fn every_widget_of_a_board_is_moved_each_by_its_own_rule() {
        let mut view_config = board(vec![
            component(
                "Chart",
                json!({ "metricQueryConfigs": [query(PUBSUB_PUBLISH_OPERATIONS_METRIC)] }),
            ),
            component(
                "value",
                json!({ "metricQueryConfig": query(COSMOS_LATENCY) }),
            ),
        ]);
        let moved: Vec<String> = move_board(&mut view_config, evidence(1, 0))
            .moved
            .into_iter()
            .map(|moved| moved.to)
            .collect();
        assert_eq!(
            moved,
            vec![
                PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string(),
                "azure_serversidelatencydirect_average".to_string(),
            ]
        );
    }

    fn publish_chart() -> Value {
        component(
            "Chart",
            json!({ "metricQueryConfigs": [query(PUBSUB_PUBLISH_OPERATIONS_METRIC)] }),
        )
    }

    #[test]
    fn a_dashboard_in_the_envelopes_the_api_reference_documented_is_moved_on_what_was_handed_in() {
        let stored =
            json!({ "components": [{ "_type": "DashboardComponent", "value": publish_chart() }] });
        for value in [stored.clone(), json!(stored.to_string())] {
            let mut view_config = json!({ "_type": "DashboardViewConfig", "value": value });
            let before = view_config.clone();
            assert_eq!(
                find_retired_cloud_metric_queries_of_dashboard(&view_config).len(),
                1
            );
            // Finding changes nothing.
            assert_eq!(view_config, before);
            assert_eq!(move_board(&mut view_config, None).moved.len(), 1);
            assert_eq!(view_config["_type"], "DashboardViewConfig");
            assert_eq!(
                metric_name_of(
                    &view_config["value"]["components"][0]["arguments"]["metricQueryConfigs"][0]
                ),
                PUBSUB_MESSAGES_PUBLISHED_METRIC
            );
        }
    }

    #[test]
    fn a_widget_or_its_arguments_written_as_json_text_are_moved_as_the_objects_they_say() {
        let mut text_arguments = publish_chart();
        text_arguments["arguments"] = json!(publish_chart()["arguments"].to_string());
        let mut view_config = json!({
            "_type": "DashboardViewConfig",
            "components": [publish_chart().to_string(), text_arguments],
        });
        let before = view_config.clone();
        assert_eq!(
            find_retired_cloud_metric_queries_of_dashboard(&view_config).len(),
            2
        );
        assert_eq!(view_config, before);
        assert_eq!(move_board(&mut view_config, None).moved.len(), 2);
        for index in 0..2 {
            assert_eq!(
                metric_name_of(&args_of(&view_config, index)["metricQueryConfigs"][0]),
                PUBSUB_MESSAGES_PUBLISHED_METRIC
            );
        }
    }

    #[test]
    fn a_bare_widget_list_holds_the_widgets_moved_and_a_config_of_text_is_moved_on_a_copy() {
        let mut list = json!([publish_chart()]);
        assert_eq!(move_board(&mut list, None).moved.len(), 1);
        assert_eq!(
            metric_name_of(&list[0]["arguments"]["metricQueryConfigs"][0]),
            PUBSUB_MESSAGES_PUBLISHED_METRIC
        );
        let mut text = json!(board(vec![publish_chart()]).to_string());
        let before = text.clone();
        assert_eq!(move_board(&mut text, None).moved.len(), 1);
        assert_eq!(text, before);
    }

    fn move_slo(
        config: &mut Value,
        evidence: Option<CosmosLatencyEvidence>,
    ) -> RetiredCloudMetricOutcome {
        move_retired_cloud_metric_query_of_slo(config, &|_| evidence)
    }

    #[test]
    fn an_slo_of_the_publish_operations_counts_the_messages_published() {
        let mut counter = json!({
            "metricName": PUBSUB_PUBLISH_OPERATIONS_METRIC,
            "kind": "Counter",
            "goodFilter": "@resource.topic_id:orders",
        });
        assert_eq!(
            move_slo(&mut counter, None).moved[0].to,
            PUBSUB_MESSAGES_PUBLISHED_METRIC
        );
        assert_eq!(
            counter,
            json!({
                "metricName": PUBSUB_MESSAGES_PUBLISHED_METRIC,
                "kind": "Counter",
                "goodFilter": "@resource.topic_id:orders",
            })
        );
        // A histogram's good value is 60 times what it was.
        let mut histogram = json!({
            "metricName": PUBSUB_PUBLISH_OPERATIONS_METRIC,
            "kind": "Histogram",
            "goodAtOrUnder": 2,
        });
        assert_eq!(
            move_slo(&mut histogram, None).moved[0].thresholds,
            vec![ThresholdChange {
                from: 2.0,
                to: 120.0
            }]
        );
        assert_eq!(histogram["goodAtOrUnder"], 120);
    }

    #[test]
    fn an_slo_whose_filter_names_a_response_code_stays() {
        for (key, filter) in [
            ("filter", "@response_code:success"),
            ("goodFilter", "-@response_class:error"),
        ] {
            let mut config =
                json!({ "metricName": PUBSUB_PUBLISH_OPERATIONS_METRIC, "kind": "Counter" });
            config[key] = json!(filter);
            let before = config.clone();
            assert_eq!(
                move_slo(&mut config, None).kept[0].reason,
                RetiredCloudMetricKeptReason::ResponseCode
            );
            assert_eq!(config, before);
        }
        // A word that only holds the label's name is not the label.
        let mut config = json!({
            "metricName": PUBSUB_PUBLISH_OPERATIONS_METRIC,
            "kind": "Counter",
            "filter": "@topic:response_codes_v2",
        });
        assert_eq!(move_slo(&mut config, None).moved.len(), 1);
    }

    #[test]
    fn a_cosmos_db_slo_is_moved_by_what_the_account_its_filter_names_reported() {
        assert_eq!(
            find_retired_cloud_metric_query_of_slo(&json!({
                "metricName": COSMOS_LATENCY,
                "kind": "Histogram",
                "goodAtOrUnder": 20,
                "filter": format!("@azuremonitor.resource_id:\"{COSMOS_ID}\""),
            })),
            Some(RetiredCloudMetricQuery {
                metric: RetiredCloudMetric::CosmosServerSideLatency,
                metric_variable: None,
                metric_name: COSMOS_LATENCY.to_string(),
                attributes: json!({ "azuremonitor.resource_id": COSMOS_ID }),
            })
        );
        let mut config =
            json!({ "metricName": COSMOS_LATENCY, "kind": "Histogram", "goodAtOrUnder": 20 });
        assert_eq!(
            move_slo(&mut config, evidence(8, 1)).moved[0]
                .also_reported
                .as_deref(),
            Some("azure_serversidelatencygateway_average")
        );
        // Milliseconds both: its good value stays.
        assert_eq!(
            config,
            json!({ "metricName": "azure_serversidelatencydirect_average", "kind": "Histogram", "goodAtOrUnder": 20 })
        );
    }

    #[test]
    fn an_slo_filter_of_anything_but_equal_terms_names_no_account() {
        let filter = format!("-@azuremonitor.resource_id:\"{COSMOS_ID}\"");
        assert_eq!(
            find_retired_cloud_metric_query_of_slo(&json!({
                "metricName": COSMOS_LATENCY,
                "kind": "Counter",
                "filter": filter,
            }))
            .map(|query| query.attributes),
            Some(json!({ "filter": { "text": filter } }))
        );
        // Free text, or no filter at all.
        assert_eq!(
            read_slo_filter_attributes(Some(&json!("checkout"))),
            json!({ "filter": { "text": "checkout" } })
        );
        assert_eq!(read_slo_filter_attributes(None), json!({}));
        assert_eq!(read_slo_filter_attributes(Some(&json!("  "))), json!({}));
        assert_eq!(read_slo_filter_attributes(Some(&json!(5))), json!({}));
    }

    #[test]
    fn an_slo_of_any_other_metric_or_of_none_is_nothing() {
        for mut config in [
            json!({ "metricName": "http.server.request.duration", "kind": "Histogram" }),
            json!({}),
            Value::Null,
            json!("text"),
        ] {
            assert_eq!(find_retired_cloud_metric_query_of_slo(&config), None);
            assert_eq!(
                move_slo(&mut config, None),
                RetiredCloudMetricOutcome::default()
            );
        }
    }
}
