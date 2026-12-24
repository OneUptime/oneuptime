//! What Node wrote of the metrics in the reasons of its own tests
//! (`MonitorCriteriaEvaluator*.test.ts`, `OpenStackAlertRecovery.test.ts`): each case is a monitor,
//! its criteria, the check with the rows behind it, and the text.
//!
//! The checks hold what the server's always do, also where a test of Node left it out: the units of
//! the platforms' catalogues, and what a monitor narrows its queries to. Attributes are in their
//! alphabetical order. A share of less than 0.005% keeps its digits, which Node wrote as "0.00%".

use super::list::joined;
use super::*;
use crate::criteria_types::compared::{BreachingSample, FormulaPart};
use crate::metric_eval::MetricForecast;
use serde::Deserialize;
use std::error::Error;
use std::sync::Arc;
use url::Url;

const NODE_CASES: &str = include_str!("../../tests/fixtures/node_root_causes.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeCase {
    test: String,
    monitor_type: String,
    /// Node wrote no links for a monitor without a project.
    project_id: Option<Uuid>,
    step: Map<String, Value>,
    criteria: Map<String, Value>,
    check: Value,
    #[serde(default)]
    conditions: Vec<bool>,
    series: Vec<MetSeriesOfNode>,
    #[serde(default)]
    rows: Vec<RowsOfQuery>,
    /// The attributes the monitor narrowed its queries by.
    #[serde(default)]
    applied: Map<String, Value>,
    /// Of a test that is about the text alone: what was compared.
    compared: Option<ComparedByNode>,
    text: String,
}

#[derive(Deserialize)]
struct MetSeriesOfNode {
    fingerprint: String,
    labels: Map<String, Value>,
    #[serde(default)]
    attributes: Option<Map<String, Value>>,
    conditions: Vec<bool>,
}

/// The resources of the rows of a query: their attributes, their lowest and their highest value.
#[derive(Deserialize)]
struct RowsOfQuery {
    metric: String,
    alias: Option<String>,
    rows: Vec<(Map<String, Value>, f64, f64)>,
}

/// `MetricCriteriaContext`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComparedByNode {
    metric_name: String,
    alias: String,
    display_name: Option<String>,
    unit: Option<String>,
    is_formula: bool,
    formula_expression: Option<String>,
    filter_attributes: Map<String, Value>,
    group_by: Vec<String>,
    #[serde(default)]
    components: Vec<PartOfNode>,
    data_lag_ms: Option<f64>,
    forecast: Option<ForecastOfNode>,
    samples: usize,
    breaching: Vec<SampleOfNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartOfNode {
    alias: String,
    name: String,
    unit: Option<String>,
    is_formula: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForecastOfNode {
    direction: String,
    threshold: f64,
    horizon_in_hours: f64,
    window_ms: i64,
    sample_count: usize,
    // None of a series that has too few values for a forecast.
    current_value: Option<f64>,
    projected_value: Option<f64>,
    slope_per_day: Option<f64>,
    reaches_threshold_in_ms: Option<f64>,
}

#[derive(Deserialize)]
struct SampleOfNode {
    at: DateTime<Utc>,
    value: f64,
    labels: Vec<(String, String)>,
    parts: Vec<Option<f64>>,
}

impl From<ComparedByNode> for ComparedMetric {
    fn from(node: ComparedByNode) -> Self {
        let parts = node.components.into_iter().enumerate();
        let breaching = node.breaching.into_iter();
        Self {
            name: node.metric_name,
            alias: node.alias,
            title: node.display_name,
            unit: node.unit,
            is_formula: node.is_formula,
            formula: node.formula_expression,
            attributes: node.filter_attributes,
            grouped_by: node.group_by,
            parts: parts
                .map(|(slot, part)| FormulaPart {
                    alias: part.alias,
                    name: part.name,
                    unit: part.unit,
                    is_formula: part.is_formula,
                    slot,
                    attributes: Map::new(),
                })
                .collect(),
            lag_ms: node.data_lag_ms,
            threshold: node.forecast.as_ref().map(|forecast| forecast.threshold),
            forecast: node.forecast.and_then(|forecast| {
                Some(MetricForecast {
                    now: forecast.current_value?,
                    projected: forecast.projected_value?,
                    change_per_day: forecast.slope_per_day?,
                    reaches_threshold_in_ms: forecast.reaches_threshold_in_ms,
                    samples: forecast.sample_count,
                    window_ms: forecast.window_ms,
                    horizon_hours: forecast.horizon_in_hours,
                    is_above: forecast.direction == "above",
                })
            }),
            samples: node.samples,
            breaching: breaching
                .map(|sample| BreachingSample {
                    time_ms: sample.at.timestamp_millis(),
                    value: sample.value,
                    labels: sample.labels,
                    parts: sample.parts,
                })
                .collect(),
            ..Self::default()
        }
    }
}

/// What the database would say of the rows behind the query.
fn found_by(case: &NodeCase, query: Option<usize>) -> Found {
    let mut found = Found::default();
    found.scope.applied_attributes = case.applied.clone();
    let Some((platform, query)) = Platform::of(&case.monitor_type).zip(query) else {
        return found;
    };
    let queries = items(case.check.pointer("/metricViewConfig/queryConfigs"));
    let text_of = |pointer: &str| queries.get(query)?.pointer(pointer)?.as_str();
    let alias = text_of("/metricAliasData/metricVariable");
    let metric = text_of("/metricQueryData/filterData/metricName");
    let of_query = case.rows.iter().find(|rows| match &rows.alias {
        Some(of) => Some(of.as_str()) == alias,
        None => Some(rows.metric.as_str()) == metric,
    });
    let rows = of_query.map_or(&[][..], |rows| rows.rows.as_slice());
    let measured = rows.iter().map(|(attributes, lowest, highest)| Measured {
        resource: Identity::read(platform, attributes),
        lowest: *lowest,
        highest: *highest,
    });
    found.resources = measured.collect();
    let series = items(case.check.get("seriesBreakdown")).iter();
    let of_series = series.filter_map(|one| {
        let results = items(one.get("aggregatedResults"));
        let newest = items(results.get(query)?.get("data")).last()?;
        let attributes = newest.get("attributes")?.as_object()?;
        let fingerprint = one.get("fingerprint")?.as_str()?.to_string();
        Some((fingerprint, Identity::read(platform, attributes)))
    });
    found.of_series = of_series.collect();
    found
}

fn written(pool: &PgPool, case: &mut NodeCase) -> Result<String, Box<dyn Error>> {
    let given = case.compared.take().map(ComparedMetric::from);
    let project_id = case.project_id.unwrap_or_default();
    let criteria = Arc::new(case.criteria.clone());
    let series: Vec<PerSeriesMatch> = case
        .series
        .iter()
        .map(|one| PerSeriesMatch {
            criteria_id: String::new(),
            criteria: criteria.clone(),
            fingerprint: one.fingerprint.clone(),
            labels: one.labels.clone(),
            attributes: one.attributes.clone(),
            context: None,
            root_cause: String::new(),
            conditions_met: one.conditions.clone(),
        })
        .collect();
    let series: Vec<&PerSeriesMatch> = series.iter().collect();
    let met = Met {
        criteria: &case.criteria,
        conditions: &case.conditions,
        series: &series,
    };
    let monitor = MonitorOfCheck {
        project_id,
        monitor_type: &case.monitor_type,
        step: &case.step,
    };
    let reasons = Reasons::new(
        (pool, None),
        monitor,
        format!("http://dashboard/{project_id}"),
        &case.check,
        "2026-12-24T12:00:00Z".parse()?,
    );
    let text = match given {
        Some(compared) => {
            let found = found_by(case, None);
            reasons.of_metric(met, &compared, &found).into_string()
        }
        None => {
            let compared = reasons.described(met);
            let query = compared
                .as_ref()
                .and_then(|compared| query_behind(compared, met));
            let found = found_by(case, query);
            let affected = reasons.affected(met, compared.as_ref(), &found);
            let sections = reasons.sections(met, compared.as_ref(), &affected, &found);
            joined(&sections, "\n").into_string()
        }
    };
    let links = "\n\n\n[Open metric in dashboard](";
    match text.split_once(links).filter(|_| case.project_id.is_none()) {
        Some((before, _)) => Ok(before.to_string()),
        None => Ok(text),
    }
}

/// The text with what its links ask for in place of their addresses: the pages read the fields of
/// a query in any order.
fn with_links_read(text: &str) -> String {
    let read = |line: &str| {
        let (label, rest) = line.strip_prefix('[')?.split_once("](")?;
        let (address, hint) = rest.split_once(')')?;
        let address = Url::parse(address).ok()?;
        let asked: Vec<String> = address
            .query_pairs()
            .map(|(name, value)| {
                let value = serde_json::from_str::<Value>(&value)
                    .map_or_else(|_| value.to_string(), |value| value.to_string());
                format!("{name} = {value}")
            })
            .collect();
        let (page, asked) = (address.path(), asked.join("; "));
        Some(format!("{label}: {page}: {asked}{hint}"))
    };
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| read(line).unwrap_or_else(|| line.to_string()))
        .collect();
    lines.join("\n")
}

#[tokio::test]
async fn the_metrics_of_a_reason_are_told_as_node_told_them() -> Result<(), Box<dyn Error>> {
    let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    let mut cases: Vec<NodeCase> = serde_json::from_str(NODE_CASES)?;
    assert!(cases.len() > 200, "only {} cases", cases.len());
    let mut other = Vec::new();
    for case in &mut cases {
        let written = with_links_read(&written(&pool, case)?);
        let of_node = with_links_read(&case.text);
        if written != of_node {
            other.push(format!(
                "=== {}: {}\n--- Node\n{of_node}\n--- here\n{written}",
                case.monitor_type, case.test
            ));
        }
    }
    assert!(
        other.is_empty(),
        "{} of {} are told otherwise:\n{}",
        other.len(),
        cases.len(),
        other.join("\n\n")
    );
    Ok(())
}

#[test]
fn what_is_said_of_the_metrics_stands_where_node_put_it() {
    let context = FeedMarkdown::as_markdown("CONTEXT");
    let (head, found) = (
        "**Criteria Name**: Slow\n",
        "\n**Filter Conditions Met**: It is.\n",
    );
    let window = "\n**Window Judged**: five minutes\n";
    for (monitor_type, root_cause, expected) in [
        (
            monitor_type::METRICS,
            format!("{head}{found}"),
            format!("{head}\nCONTEXT\n{found}"),
        ),
        (
            monitor_type::METRICS,
            format!("{head}{found}{window}"),
            format!("{head}\nCONTEXT\n{found}{window}"),
        ),
        (
            monitor_type::HOST,
            format!("{head}{found}"),
            format!("{head}{found}\nCONTEXT\n"),
        ),
        (
            monitor_type::HOST,
            format!("{head}{found}{window}"),
            format!("{head}{found}\nCONTEXT\n{window}"),
        ),
    ] {
        assert_eq!(placed(monitor_type, &root_cause, &context), expected);
    }
}
