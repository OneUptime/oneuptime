//! What a reason has to read to name the resources behind a check: those of the rows of a query,
//! each with its values, the resource each series is of, and the last lines of a container.

use super::affected::{Breach, Measured};
use super::identity::{attributes_of, Identity};
use super::kubernetes::LogLine;
use super::Platform;
use crate::criteria::PerSeriesMatch;
use crate::criteria_types::compared::ComparedMetric;
use crate::infra_scoping::{attribute_of_row, ch_quote, ch_ts};
use crate::metric_eval::convert_metric_unit;
use crate::telemetry_monitor::RowsOfCheck;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// How many resources are looked at, the worst first. A list names ten of them.
const MAX_RESOURCES: usize = 10_000;

/// How many series are given the name of their resource.
const MAX_SERIES: usize = 500;

const LOG_WINDOW_MINUTES: i64 = 15;
const MAX_LOG_LINES: usize = 50;

/// The longest log line that is shown whole, in characters. A record is sent by email and chat.
const MAX_LOG_LINE_LENGTH: usize = 2_000;

/// A resource by the attributes its platform names it by, and the ends of its values.
#[derive(Deserialize)]
struct ResourceRow {
    named: Vec<String>,
    lowest: f64,
    highest: f64,
}

/// A series by its labels, and one of its rows by the attributes its platform names it by.
#[derive(Deserialize)]
struct SeriesRow {
    series: Vec<String>,
    named: Vec<String>,
}

/// Attributes of a row as one array.
fn array_of<'a>(attributes: impl IntoIterator<Item = &'a str>) -> String {
    let attributes = attributes.into_iter().map(ch_quote);
    let attributes: Vec<String> = attributes.map(|one| format!("attributes[{one}]")).collect();
    format!("[{}]", attributes.join(", "))
}

fn identity_of(platform: Platform, named: Vec<String>) -> Identity {
    let attributes = attributes_of(platform).into_iter().zip(named);
    let attributes: Map<String, Value> = attributes
        .map(|(attribute, value)| (attribute.to_string(), Value::String(value)))
        .collect();
    Identity::read(platform, &attributes)
}

/// The resources the rows are of, each with the lowest and the highest value it had in the window.
pub(super) async fn resources(
    clickhouse: &ClickHouseClient,
    platform: Platform,
    rows: &RowsOfCheck,
    compared: &ComparedMetric,
    breach: &Breach<'_>,
) -> Result<Vec<Measured>, ClickHouseError> {
    let (native, unit) = (compared.native_unit.as_deref(), compared.unit.as_deref());
    let distances: Vec<String> = breach
        .exact_values()
        .map(|value| convert_metric_unit(value, unit, native))
        .flat_map(|value| ["highest", "lowest"].map(|end| format!("abs({end} - ({value:?}))")))
        .collect();
    let worst_first = if !distances.is_empty() {
        format!("arrayMin([{}])", distances.join(", "))
    } else if breach.is_lowest_worst() {
        "lowest".to_string()
    } else {
        "highest DESC".to_string()
    };
    let sql = format!(
        "SELECT {named} AS named, min(value) AS lowest, max(value) AS highest \
         FROM MetricItemV3 WHERE {conditions} AND isNotNull(value) AND isFinite(value) \
         GROUP BY named ORDER BY {worst_first}, named LIMIT {MAX_RESOURCES}",
        named = array_of(attributes_of(platform)),
        conditions = rows.conditions.join(" AND "),
    );
    let found: Vec<ResourceRow> = clickhouse.query_json_rows(&sql).await?;
    // What names a resource can be written in more than one attribute.
    let mut by_resource: BTreeMap<Identity, (f64, f64)> = BTreeMap::new();
    for row in found {
        let ends = by_resource
            .entry(identity_of(platform, row.named))
            .or_insert((row.lowest, row.highest));
        *ends = (ends.0.min(row.lowest), ends.1.max(row.highest));
    }
    let measured = by_resource.into_iter();
    let measured = measured.map(|(resource, (lowest, highest))| Measured {
        resource,
        lowest,
        highest,
    });
    Ok(measured.collect())
}

/// The resource that the newest row of each series is of, by the fingerprint of the series.
pub(super) async fn of_series(
    clickhouse: &ClickHouseClient,
    platform: Platform,
    rows: &RowsOfCheck,
    series: &[&PerSeriesMatch],
) -> Result<HashMap<String, Identity>, ClickHouseError> {
    let key_of = |one: &PerSeriesMatch| -> Vec<String> {
        let labels = rows.labels.iter();
        let values = labels.map(|(label, _)| one.labels.get(label).and_then(Value::as_str));
        values
            .map(|value| value.unwrap_or_default().to_string())
            .collect()
    };
    let asked: HashMap<Vec<String>, &str> = series
        .iter()
        .take(MAX_SERIES)
        .map(|one| (key_of(one), one.fingerprint.as_str()))
        .collect();
    if asked.is_empty() || rows.labels.is_empty() {
        return Ok(HashMap::new());
    }
    let keys: Vec<String> = asked
        .keys()
        .map(|key| {
            let key: Vec<String> = key.iter().map(|value| ch_quote(value)).collect();
            format!("[{}]", key.join(", "))
        })
        .collect();
    let values: Vec<String> = rows
        .labels
        .iter()
        .map(|(_, attribute)| attribute_of_row("attributes", attribute))
        .collect();
    let sql = format!(
        "SELECT {series} AS series, argMax({named}, time) AS named \
         FROM MetricItemV3 WHERE {conditions} AND has([{keys}], {series}) GROUP BY series",
        series = format!("[{}]", values.join(", ")),
        named = array_of(attributes_of(platform)),
        conditions = rows.conditions.join(" AND "),
        keys = keys.join(", "),
    );
    let found: Vec<SeriesRow> = clickhouse.query_json_rows(&sql).await?;
    let found = found.into_iter().filter_map(|row| {
        let fingerprint = asked.get(&row.series)?;
        Some(((*fingerprint).to_string(), identity_of(platform, row.named)))
    });
    Ok(found.collect())
}

/// The last lines a container printed, the newest first.
pub(super) async fn container_logs(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    (cluster, container): (Option<&str>, &Identity),
    now: DateTime<Utc>,
) -> Result<Vec<LogLine>, ClickHouseError> {
    let mut conditions = vec![
        format!("projectId = {}", ch_quote(&project_id.to_string())),
        format!(
            "time >= {}",
            ch_ts(now - Duration::minutes(LOG_WINDOW_MINUTES))
        ),
        format!("time <= {}", ch_ts(now)),
    ];
    let names = [
        ("resource.k8s.cluster.name", cluster),
        ("resource.k8s.pod.name", container.get("pod")),
        ("resource.k8s.container.name", container.get("container")),
        ("resource.k8s.namespace.name", container.get("namespace")),
    ];
    conditions.extend(names.into_iter().filter_map(|(attribute, name)| {
        Some(format!(
            "attributes[{}] = {}",
            ch_quote(attribute),
            ch_quote(name?)
        ))
    }));
    let sql = format!(
        "SELECT toString(time) AS at, severityText AS severity, \
                if(lengthUTF8(body) > {MAX_LOG_LINE_LENGTH}, \
                   concat(substringUTF8(body, 1, {MAX_LOG_LINE_LENGTH}), '…'), ifNull(body, '')) AS line \
         FROM LogItemV3 WHERE {} ORDER BY time DESC LIMIT {MAX_LOG_LINES}",
        conditions.join(" AND ")
    );
    #[derive(Deserialize)]
    struct Row {
        at: String,
        severity: String,
        line: String,
    }
    let found: Vec<Row> = clickhouse.query_json_rows(&sql).await?;
    let lines = found.into_iter().map(|row| LogLine {
        time: row.at,
        severity: if row.severity.is_empty() {
            "INFO".to_string()
        } else {
            row.severity
        },
        body: row.line,
    });
    Ok(lines.collect())
}
