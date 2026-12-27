//! What a database's engine last reported, as its alert templates read it: Node's
//! `Common/Types/DatabaseServer/DatabaseEngineReadings.ts`, with the templates' lines it is read
//! for (`Common/Types/Monitor/DatabaseAlertTemplates.ts`).
//!
//! The templates are data here: `alert_templates.json` was written from Node's own
//! `getAllDatabaseAlertTemplates()` (`9d77202ce4e`), each with the queries it reads, its formula
//! and what its criteria compare.
//!
//! A reading is keyed by its query ([`reading_key`]), so two templates that read one query share
//! a reading. Several agents can report one database (one per replica-set member), so readings
//! are kept per reporting instance and folded when judged, the way the query folds a bucket's
//! series. An instance silent for fifteen minutes no longer counts, and one silent for an hour is
//! dropped at the next write.

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// `DATABASE_ENGINE_READINGS_STALE_MS`: a reading older than this is not judged.
pub const STALE_MS: i64 = 15 * 60 * 1000;
/// `DATABASE_ENGINE_READINGS_FORGET_MS`: an instance silent this long is dropped at the next
/// write.
pub const FORGET_MS: i64 = 60 * 60 * 1000;
/// `DATABASE_ENGINE_READINGS_MAX_INSTANCES`.
pub const MAX_INSTANCES: usize = 8;
/// `DATABASE_ENGINE_READINGS_UNNAMED_INSTANCE`: the instance of a batch that names no address.
pub const UNNAMED_INSTANCE: &str = "-";
/// `DATABASE_ENGINE_READINGS_INSTANCE_MAX_LENGTH`.
pub const INSTANCE_MAX_LENGTH: usize = 200;

/// How a query folds a bucket's samples (`AggregationType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aggregation {
    /// `Sum`.
    Sum,
    /// `Avg`.
    Avg,
    /// `Min`.
    Min,
    /// `Max`.
    Max,
    /// `Count`.
    Count,
}

impl Aggregation {
    /// The aggregation Node's enum value names.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Sum" => Some(Self::Sum),
            "Avg" => Some(Self::Avg),
            "Min" => Some(Self::Min),
            "Max" => Some(Self::Max),
            "Count" => Some(Self::Count),
            _ => None,
        }
    }

    /// Node's enum value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sum => "Sum",
            Self::Avg => "Avg",
            Self::Min => "Min",
            Self::Max => "Max",
            Self::Count => "Count",
        }
    }
}

/// One query a template reads (`DatabaseAlertQuery`), without the database's own scope.
#[derive(Debug, Clone, PartialEq)]
pub struct AlertQuery {
    /// What the formula and the criteria call it.
    pub alias: String,
    /// The metric it reads.
    pub metric_name: String,
    /// How a bucket's samples fold.
    pub aggregation: Aggregation,
    /// The datapoint attributes it pins.
    pub attributes: BTreeMap<String, String>,
}

/// A formula over a template's query aliases (`DatabaseAlertFormula`).
#[derive(Debug, Clone, PartialEq)]
pub struct AlertFormula {
    /// What the criteria call its answer.
    pub alias: String,
    /// `"(a / b) * 100"`.
    pub expression: String,
}

/// A second comparison that must also hold for a breach.
#[derive(Debug, Clone, PartialEq)]
pub struct AdditionalFilter {
    /// The query or formula alias it compares.
    pub metric_alias: String,
    /// Node's `FilterType` value.
    pub filter_type: String,
    /// Its line.
    pub value: f64,
}

/// What a template compares (`DatabaseAlertCriteria`).
#[derive(Debug, Clone, PartialEq)]
pub struct AlertCriteria {
    /// The query or formula alias it compares.
    pub metric_alias: String,
    /// Node's `FilterType` value: `"Greater Than Or Equal To"`.
    pub filter_type: String,
    /// Its line.
    pub threshold: f64,
    /// The metric going silent is the breach (an Engine Metrics Stopped template).
    pub trigger_on_no_data: bool,
    /// A second comparison that must also hold.
    pub additional_filter: Option<AdditionalFilter>,
}

/// One database alert template, as its lines are judged.
#[derive(Debug, Clone, PartialEq)]
pub struct AlertTemplate {
    /// `"database-postgresql-restarted"`.
    pub id: String,
    /// The collector receiver whose metric names it reads.
    pub receiver: String,
    /// Its severity is Critical (else Warning).
    pub is_critical: bool,
    /// What it reads.
    pub queries: Vec<AlertQuery>,
    /// A formula over its queries.
    pub formula: Option<AlertFormula>,
    /// What it compares.
    pub criteria: AlertCriteria,
}

static TEMPLATES: LazyLock<Vec<AlertTemplate>> =
    LazyLock::new(|| read_templates(include_str!("alert_templates.json")));

fn text_of(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn read_query(value: &Value) -> Option<AlertQuery> {
    let attributes = value
        .get("attributes")
        .and_then(Value::as_object)
        .map(|attributes| {
            attributes
                .iter()
                .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    Some(AlertQuery {
        alias: text_of(value, "alias")?,
        metric_name: text_of(value, "metricName")?,
        aggregation: Aggregation::parse(value.get("aggregationType")?.as_str()?)?,
        attributes,
    })
}

fn read_template(value: &Value) -> Option<AlertTemplate> {
    let criteria = value.get("criteria")?;
    let additional_filter = criteria
        .get("additionalFilter")
        .filter(|filter| filter.is_object())
        .and_then(|filter| {
            Some(AdditionalFilter {
                metric_alias: text_of(filter, "metricAlias")?,
                filter_type: text_of(filter, "filterType")?,
                value: filter.get("value")?.as_f64()?,
            })
        });
    let formula = value
        .get("formula")
        .filter(|formula| formula.is_object())
        .and_then(|formula| {
            Some(AlertFormula {
                alias: text_of(formula, "alias")?,
                expression: text_of(formula, "expression")?,
            })
        });
    Some(AlertTemplate {
        id: text_of(value, "id")?,
        receiver: text_of(value, "receiver")?,
        is_critical: value.get("severity").and_then(Value::as_str) == Some("Critical"),
        queries: value
            .get("queries")?
            .as_array()?
            .iter()
            .map(read_query)
            .collect::<Option<Vec<_>>>()?,
        formula,
        criteria: AlertCriteria {
            metric_alias: text_of(criteria, "metricAlias")?,
            filter_type: text_of(criteria, "filterType")?,
            threshold: criteria.get("threshold")?.as_f64()?,
            trigger_on_no_data: criteria
                .get("triggerOnNoData")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            additional_filter,
        },
    })
}

fn read_templates(json: &str) -> Vec<AlertTemplate> {
    serde_json::from_str::<Value>(json)
        .ok()
        .and_then(|value| value.as_array()?.iter().map(read_template).collect())
        .unwrap_or_default()
}

/// `getAllDatabaseAlertTemplates`: every database alert template, in Node's order.
#[cfg(any(test, feature = "testkit"))]
pub fn all_templates() -> &'static [AlertTemplate] {
    &TEMPLATES
}

/// `getDatabaseAlertTemplates`: the templates offered to one database, by its engine: those of
/// the receivers that read the engine. None for an engine no receiver reads, or none known.
pub fn templates_of(engine: Option<&str>) -> Vec<&'static AlertTemplate> {
    let Some(system) = engine.and_then(crate::system::describe) else {
        return Vec::new();
    };
    TEMPLATES
        .iter()
        .filter(|template| system.receiver_types.contains(&template.receiver.as_str()))
        .collect()
}

/// `getDatabaseEngineReadingKey`: `"Max|mysql.threads|kind=running"`, the aggregation, the
/// metric and the pinned attributes in key order.
pub fn reading_key(query: &AlertQuery) -> String {
    let pinned = query
        .attributes
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{}|{}|{}",
        query.aggregation.as_str(),
        query.metric_name,
        pinned
    )
}

/// One template query as the ingest works it out (`DatabaseEngineReadingQuery`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadingQuery {
    /// Its [`reading_key`].
    pub key: String,
    /// The metric it reads.
    pub metric_name: String,
    /// How its datapoints fold.
    pub aggregation: Aggregation,
    /// The datapoint attributes it pins.
    pub attributes: BTreeMap<String, String>,
}

static READING_QUERIES: LazyLock<Vec<ReadingQuery>> = LazyLock::new(|| {
    let mut seen = BTreeSet::new();
    let mut queries = Vec::new();
    for template in TEMPLATES.iter() {
        for query in &template.queries {
            let key = reading_key(query);
            if !seen.insert(key.clone()) {
                continue;
            }
            queries.push(ReadingQuery {
                key,
                metric_name: query.metric_name.clone(),
                aggregation: query.aggregation,
                attributes: query.attributes.clone(),
            });
        }
    }
    queries
});

static READING_METRIC_NAMES: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    READING_QUERIES
        .iter()
        .map(|query| query.metric_name.clone())
        .collect()
});

/// `getDatabaseEngineReadingQueries`: every query any template reads, once each, in template
/// order.
pub fn reading_queries() -> &'static [ReadingQuery] {
    &READING_QUERIES
}

/// `getDatabaseEngineReadingMetricNames`: the metric names the ingest reads for a database.
pub fn reading_metric_names() -> &'static BTreeSet<String> {
    &READING_METRIC_NAMES
}

/// One reporting instance's readings (`DatabaseEngineReadingsInstance`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadingsInstance {
    /// When OneUptime received the batch they came from.
    pub at: DateTime<Utc>,
    /// Each query's value in that batch, by reading key.
    pub values: BTreeMap<String, f64>,
}

/// A database's readings (`DatabaseEngineReadings`), by reporting instance.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EngineReadings {
    /// By instance: `"db.prod.internal:5432"`, or `"-"`.
    pub instances: BTreeMap<String, ReadingsInstance>,
}

impl EngineReadings {
    /// The column's JSON: `{ instances: { <name>: { at, values } } }`, times as JavaScript's
    /// `toISOString` writes them.
    pub fn to_json(&self) -> Value {
        let instances: Map<String, Value> = self
            .instances
            .iter()
            .map(|(name, instance)| {
                let values: Map<String, Value> = instance
                    .values
                    .iter()
                    .filter_map(|(key, value)| Some((key.clone(), js_number(*value)?)))
                    .collect();
                (
                    name.clone(),
                    serde_json::json!({ "at": iso(instance.at), "values": values }),
                )
            })
            .collect();
        serde_json::json!({ "instances": instances })
    }
}

/// A number as `JSON.stringify` writes it: a whole number without a fraction. None for one
/// that is not finite.
fn js_number(value: f64) -> Option<Value> {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= SAFE {
        // A whole number within 2^53 is exact as an i64.
        #[allow(clippy::cast_possible_truncation)]
        return Some(Value::from(value as i64));
    }
    serde_json::Number::from_f64(value).map(Value::Number)
}

/// JavaScript's `toISOString`: `2026-12-19T12:00:00.000Z`.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A stored time, read as `new Date(String(value))` reads what OneUptime writes: an ISO 8601
/// time, or a date alone (midnight UTC). None for anything else.
fn read_time(value: &Value) -> Option<DateTime<Utc>> {
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(at.with_timezone(&Utc));
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|at| at.and_utc())
}

/// `parseDatabaseEngineReadings`: the readings a row holds, checked. An instance with no valid
/// time, and a value that is no finite number, are left out. None when nothing is left.
pub fn parse_readings(value: &Value) -> Option<EngineReadings> {
    let raw = value.as_object()?.get("instances")?.as_object()?;
    let mut instances = BTreeMap::new();
    for (name, instance) in raw {
        let Some(instance) = instance.as_object() else {
            continue;
        };
        let Some(at) = instance.get("at").and_then(read_time) else {
            continue;
        };
        let Some(raw_values) = instance.get("values").and_then(Value::as_object) else {
            continue;
        };
        let values = raw_values
            .iter()
            // A JSON number only: Node keeps what is `typeof "number"` and finite.
            .filter_map(|(key, value)| {
                Some((
                    key.clone(),
                    value.as_f64().filter(|value| value.is_finite())?,
                ))
            })
            .collect();
        instances.insert(name.clone(), ReadingsInstance { at, values });
    }
    (!instances.is_empty()).then_some(EngineReadings { instances })
}

/// `getDatabaseEngineReadingsInstanceName`: `"db.prod.internal:5432"` from what a batch's
/// resource names, or `"-"`.
pub fn instance_name(address: Option<&str>, port: Option<&str>) -> String {
    let address = address.unwrap_or("").trim().to_lowercase();
    let port = port.unwrap_or("").trim();
    if address.is_empty() {
        return UNNAMED_INSTANCE.to_string();
    }
    let name = if port.is_empty() {
        address
    } else {
        format!("{address}:{port}")
    };
    cut_utf16(&name, INSTANCE_MAX_LENGTH)
}

/// `text.substring(0, max)`, counted in UTF-16 units as JavaScript counts them; a pair the cut
/// would split is left whole out.
fn cut_utf16(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_string();
    }
    let units: Vec<u16> = text.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

/// `mergeDatabaseEngineReadings`: the record after one instance's batch. Its readings replace
/// what it sent before; every other instance keeps its own unless silent for an hour; at most
/// [`MAX_INSTANCES`] are kept, the most recent.
pub fn merge_readings(
    existing: &Value,
    instance: &str,
    values: &BTreeMap<String, f64>,
    now: DateTime<Utc>,
) -> EngineReadings {
    let existing = parse_readings(existing).unwrap_or_default();
    let values: BTreeMap<String, f64> = values
        .iter()
        .filter(|(_, value)| value.is_finite())
        .map(|(key, value)| (key.clone(), *value))
        .collect();
    let mut entries: Vec<(String, ReadingsInstance)> = existing
        .instances
        .into_iter()
        .filter(|(name, other)| {
            name != instance && (now - other.at).num_milliseconds() <= FORGET_MS
        })
        .collect();
    // In the order Node read the row's keys in: PostgreSQL's jsonb keeps an object's keys
    // shortest first, then byte by byte.
    entries.sort_by(|(a, _), (b, _)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    entries.push((
        instance.to_string(),
        ReadingsInstance {
            at: truncate_to_millis(now),
            values,
        },
    ));
    // Most recent first; a stable sort keeps the earlier order among equal times, as
    // JavaScript's does.
    entries.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.at));
    EngineReadings {
        instances: entries.into_iter().take(MAX_INSTANCES).collect(),
    }
}

fn truncate_to_millis(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

/// `getFreshDatabaseEngineInstances`: the instances that reported within fifteen minutes (and
/// not more than fifteen minutes ahead: a reading from the future is a clock fault).
pub fn fresh_instances(
    readings: Option<&EngineReadings>,
    now: DateTime<Utc>,
) -> Vec<&ReadingsInstance> {
    let Some(readings) = readings else {
        return Vec::new();
    };
    readings
        .instances
        .values()
        .filter(|instance| {
            let age = (now - instance.at).num_milliseconds();
            age <= STALE_MS && -age <= STALE_MS
        })
        .collect()
}

/// `foldDatabaseEngineReading`: one query's value across the instances that reported it,
/// folded as the query folds a bucket's series. None when no instance reported it.
pub fn fold_reading(
    instances: &[&ReadingsInstance],
    key: &str,
    aggregation: Aggregation,
) -> Option<f64> {
    let values: Vec<f64> = instances
        .iter()
        .filter_map(|instance| instance.values.get(key).copied())
        .filter(|value| value.is_finite())
        .collect();
    if values.is_empty() {
        return None;
    }
    let total = || values.iter().fold(0.0, |total, value| total + value);
    Some(match aggregation {
        Aggregation::Sum | Aggregation::Count => total(),
        Aggregation::Max => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        Aggregation::Min => values.iter().copied().fold(f64::INFINITY, f64::min),
        Aggregation::Avg => total() / values.len() as f64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reading_metric_names_and_parse_readings_edge_cases() {
        let names = reading_metric_names();
        assert!(!names.is_empty());
        assert!(names.iter().any(|n| n.starts_with("postgresql.")));
        assert!(templates_of(Some("not-an-engine")).is_empty());

        let parsed = parse_readings(&json!({
            "instances": {
                "bad-type": "not-an-object",
                "blank-time": { "at": "   ", "values": { "k": 1 } },
                "no-values": { "at": "2026-01-02", "values": "nope" },
                "date-only": { "at": "2026-01-02", "values": { "k": 1.5, "bad": "x" } }
            }
        }));
        assert!(parsed.is_some());
        if let Some(readings) = parsed {
            assert_eq!(readings.instances.len(), 1);
            let inst = readings.instances.get("date-only");
            assert!(inst.is_some());
            if let Some(inst) = inst {
                assert_eq!(iso(inst.at), "2026-01-02T00:00:00.000Z");
                assert_eq!(inst.values.get("k"), Some(&1.5));
            }
            let out = readings.to_json();
            assert_eq!(out["instances"]["date-only"]["values"]["k"], json!(1.5));
        }
        assert!(js_number(f64::NAN).is_none());
        assert_eq!(js_number(1.25), Some(json!(1.25)));
        assert_eq!(js_number(42.0), Some(json!(42)));
    }
}
