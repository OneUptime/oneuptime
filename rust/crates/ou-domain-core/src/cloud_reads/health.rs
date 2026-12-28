//! What on a cloud resource needs someone, and how bad it is (Node's
//! `Types/Cloud/CloudResourceHealth.ts`, the part a read uses, #14927).
//!
//! A read keeps on each resource the newest value of the metrics its type is judged by or its
//! page leads with - its readings ([`Readings`]) - and the worst of what its type's rules find in
//! them ([`severity`]), so the Cloud Overview's Needs attention reads the few resources that need
//! someone without a query over the metrics. Which readings a type keeps, how long one read less
//! often than every read is held, and the rules themselves are `health_catalog.json`, written
//! from the TypeScript the Dashboard reads by `Scripts/RustCodegen/GenerateCloudHealthCatalog.js`:
//! each rule as the rule maker it was made with and what it was made of, and the few written out
//! by hand as `inline`, judged here by their readings.

use chrono::{DateTime, SecondsFormat, Utc};
pub use ou_telemetry::cloud_health_catalog::{
    is_highest_of_its_series, is_reading_key_of_type, is_reading_of_type, reading_key,
    HEALTH_CATALOG_JSON,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// A period's requests a share of failures is judged from at least (`CLOUD_HEALTH_MIN_REQUESTS`).
pub const CLOUD_HEALTH_MIN_REQUESTS: f64 = 20.0;
/// Failed requests a warning starts at (`CLOUD_FAILED_SHARE_WARNING_PERCENT`).
pub const CLOUD_FAILED_SHARE_WARNING_PERCENT: f64 = 5.0;
/// Failed requests a resource is critical at (`CLOUD_FAILED_SHARE_CRITICAL_PERCENT`).
pub const CLOUD_FAILED_SHARE_CRITICAL_PERCENT: f64 = 50.0;
/// Storage a warning starts at (`CLOUD_STORAGE_HIGH_PERCENT`).
pub const CLOUD_STORAGE_HIGH_PERCENT: f64 = 90.0;
/// Storage a store is critical at (`CLOUD_STORAGE_FULL_PERCENT`).
pub const CLOUD_STORAGE_FULL_PERCENT: f64 = 95.0;
/// An Elastic Beanstalk environment's health from which it is degraded
/// (`CLOUD_BEANSTALK_HEALTH_DEGRADED`).
pub const CLOUD_BEANSTALK_HEALTH_DEGRADED: f64 = 20.0;
/// ...and severe (`CLOUD_BEANSTALK_HEALTH_SEVERE`).
pub const CLOUD_BEANSTALK_HEALTH_SEVERE: f64 = 25.0;
/// A web ACL blocking this share of its requests is a warning
/// (`CLOUD_BLOCKED_SHARE_WARNING_PERCENT`).
pub const CLOUD_BLOCKED_SHARE_WARNING_PERCENT: f64 = 50.0;
/// A backlog this old is a warning (`CLOUD_BACKLOG_AGE_SECONDS`).
pub const CLOUD_BACKLOG_AGE_SECONDS: f64 = 60.0 * 60.0;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const RDS_ALLOCATED_STORAGE_PROPERTY: &str = "AllocatedStorage";
const REASON_STORAGE_FULL: &str = "{{percent}} full";
const REASON_DELIVERIES_FAILING: &str = "Some deliveries failed";
const REASON_REQUESTS_BLOCKED: &str = "{{percent}} of requests blocked";
const REASON_ENVIRONMENT_HEALTH_DEGRADED: &str = "Environment health degraded";
const REASON_ENVIRONMENT_HEALTH_SEVERE: &str = "Environment health severe";
const REASON_SHORT_ONE: &str = "{{count}} instance short of desired capacity";
const REASON_SHORT_OTHER: &str = "{{count}} instances short of desired capacity";

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    #[serde(default)]
    stale_ms: i64,
    #[serde(default)]
    types: Vec<TypeEntry>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TypeEntry {
    provider: String,
    #[serde(rename = "type")]
    resource_type: String,
    #[serde(default)]
    holds: BTreeMap<String, i64>,
    #[serde(default)]
    rules: Vec<Rule>,
}

/// One rule of a type, as the catalog writes it: the rule maker it was made with, what it was
/// made of, and the readings it judges.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    /// The rule maker: `percentAtOrAbove`, `failedShare`, ... or `inline`.
    pub kind: String,
    /// What it was made of, as the maker took it.
    #[serde(default)]
    pub args: Vec<Value>,
    /// The readings it judges.
    #[serde(default)]
    pub readings: Vec<String>,
    /// The inventory properties it reads.
    #[serde(default)]
    pub properties: Vec<String>,
}

static CATALOG: LazyLock<(Catalog, HashMap<String, usize>)> = LazyLock::new(|| {
    let catalog: Catalog = serde_json::from_str(HEALTH_CATALOG_JSON).unwrap_or_else(|error| {
        tracing::error!("The cloud health catalog could not be read: {error}");
        Catalog::default()
    });
    let index = catalog
        .types
        .iter()
        .enumerate()
        .map(|(at, entry)| (type_key(&entry.provider, &entry.resource_type), at))
        .collect();
    (catalog, index)
});

fn type_key(provider: &str, resource_type: &str) -> String {
    format!(
        "{}|{}",
        provider.trim().to_lowercase(),
        resource_type.trim().to_lowercase()
    )
}

fn entry(provider: &str, resource_type: &str) -> Option<&'static TypeEntry> {
    let (catalog, index) = &*CATALOG;
    index
        .get(&type_key(provider, resource_type))
        .and_then(|at| catalog.types.get(*at))
}

/// How long a resource's readings stand before they are no longer judged
/// (`CLOUD_READINGS_STALE_MS`).
pub fn readings_stale_ms() -> i64 {
    let stale = CATALOG.0.stale_ms;
    if stale > 0 {
        stale
    } else {
        60 * 60 * 1000
    }
}

/// How long a reading is kept after the last read that brought it, by its datapoint's age, for
/// one read less often than every read (`getCloudReadingHoldMs`); `None` for one every read
/// brings.
pub fn hold_ms(provider: &str, resource_type: &str, key: &str) -> Option<i64> {
    entry(provider, resource_type).and_then(|entry| entry.holds.get(&key.to_lowercase()).copied())
}

/// The inventory properties the type's rules read, each once (`getCloudHealthPropertyPaths`).
pub fn property_paths(provider: &str, resource_type: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for rule in entry(provider, resource_type)
        .map(|entry| entry.rules.as_slice())
        .unwrap_or_default()
    {
        for path in &rule.properties {
            if !paths.contains(path) {
                paths.push(path.clone());
            }
        }
    }
    paths
}

/// One reading: the value of the metric's newest datapoint, and its time
/// (`CloudResourceReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// The value.
    pub value: f64,
    /// Its datapoint's ISO time.
    pub time: String,
    /// The name the metric is stored under, where the key leaves part of it out: an Azure
    /// metric's aggregation.
    pub metric: Option<String>,
}

/// Readings by key (`CloudResourceReadings`).
pub type Readings = BTreeMap<String, Reading>;

fn iso_ms(time_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(time_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn time_ms(text: &str) -> Option<i64> {
    ou_security::log_parsers::js::js_date_parse(text).map(|at| at.timestamp_millis())
}

/// A reading of `value` at `time_ms`.
pub fn reading_at(value: f64, time_ms: i64, metric: Option<String>) -> Reading {
    Reading {
        value,
        time: iso_ms(time_ms),
        metric,
    }
}

/// Stored readings, read back (`readCloudResourceReadings`): a reading whose value is not a
/// finite number or whose time is not a time is left out.
pub fn read_readings(value: Option<&Value>) -> Readings {
    let mut readings = Readings::new();
    let Some(raw) = value.and_then(Value::as_object) else {
        return readings;
    };
    for (key, record) in raw {
        let Some(record) = record.as_object() else {
            continue;
        };
        let number = match record.get("value") {
            Some(Value::Number(number)) => number.as_f64(),
            Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse().ok(),
            Some(Value::Bool(flag)) => Some(if *flag { 1.0 } else { 0.0 }),
            _ => None,
        }
        .filter(|number| number.is_finite());
        let time = record.get("time").and_then(Value::as_str).and_then(time_ms);
        let (Some(value), Some(time)) = (number, time) else {
            continue;
        };
        let metric = record
            .get("metric")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|metric| !metric.is_empty())
            .map(str::to_string);
        readings.insert(key.to_lowercase(), reading_at(value, time, metric));
    }
    readings
}

/// Readings as the resource's row keeps them (`cloudReadings`).
pub fn readings_json(readings: &Readings) -> Value {
    Value::Object(
        readings
            .iter()
            .map(|(key, reading)| {
                let mut kept = json!({ "value": number_json(reading.value), "time": reading.time });
                if let Some(metric) = &reading.metric {
                    kept["metric"] = json!(metric);
                }
                (key.clone(), kept)
            })
            .collect::<Map<String, Value>>(),
    )
}

/// A number as JSON writes it from JavaScript: a whole one without a fraction.
fn number_json(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

/// A resource's readings as a read writes them (`withHeldCloudReadings`): what the read
/// brought, and of the readings it had, each one read less often than every read that this read
/// did not bring, while its datapoint is younger than its hold. Of a reading both have, the
/// newer.
pub fn with_held_readings(
    provider: &str,
    resource_type: &str,
    previous: &Readings,
    current: &Readings,
    now: DateTime<Utc>,
) -> Readings {
    let mut readings = current.clone();
    for (key, reading) in previous {
        let (Some(hold), Some(time)) = (
            hold_ms(provider, resource_type, key),
            time_ms(&reading.time),
        ) else {
            continue;
        };
        match readings.get(key) {
            // A read's own reading stands, unless the one kept is newer.
            Some(known) => {
                if time_ms(&known.time).is_some_and(|known| known < time) {
                    readings.insert(key.clone(), reading.clone());
                }
            }
            None => {
                if now.timestamp_millis() - time < hold {
                    readings.insert(key.clone(), reading.clone());
                }
            }
        }
    }
    readings
}

/// How bad a finding is (`CloudHealthSeverity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Unhealthy.
    Critical,
    /// Degraded.
    Warning,
}

impl Severity {
    /// Its word, as the resource's row keeps it (`healthSeverity`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Warning => "warning",
        }
    }

    /// Its word read back.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "critical" => Some(Self::Critical),
            "warning" => Some(Self::Warning),
            _ => None,
        }
    }
}

/// One reason, as an English template and its values (`CloudHealthText`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthText {
    /// The template ("{{percent}} full").
    pub text: String,
    /// Its values.
    pub values: BTreeMap<String, String>,
    /// A count-dependent one's "one" form and its count.
    pub plural: Option<(String, i64)>,
}

/// What a rule finds (`CloudHealthFinding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// How bad it is.
    pub severity: Severity,
    /// Why.
    pub reason: HealthText,
}

fn said(text: &str) -> HealthText {
    HealthText {
        text: text.to_string(),
        values: BTreeMap::new(),
        plural: None,
    }
}

/// A percent as a reason writes it (`formatCloudPercent`): whole ("96%"), "99.5%" just under
/// 100.
pub fn format_percent(percent: f64) -> String {
    if percent < 100.0 && percent > 99.0 && percent.round() == 100.0 {
        return format!("{}%", (percent * 10.0).floor() / 10.0);
    }
    format!("{}%", percent.round())
}

fn percent_text(text: &str, percent: f64) -> HealthText {
    HealthText {
        text: text.to_string(),
        values: BTreeMap::from([("percent".to_string(), format_percent(percent))]),
        plural: None,
    }
}

fn count_text(one: &str, other: &str, count: f64) -> HealthText {
    let rounded = (count.round() as i64).max(1);
    HealthText {
        text: other.to_string(),
        values: BTreeMap::from([("count".to_string(), rounded.to_string())]),
        plural: Some((one.to_string(), rounded)),
    }
}

/// A wait of at least an hour as its reason says it (`getCloudBacklogText`): whole hours under
/// two days, whole days after.
fn backlog_text(reason: &Value, seconds: f64) -> HealthText {
    let hours = ((seconds / 3600.0).floor() as i64).max(1);
    let is_days = hours >= 48;
    let count = if is_days { hours / 24 } else { hours };
    let forms = &reason[if is_days { "days" } else { "hours" }];
    HealthText {
        text: text_of(&forms["other"]),
        values: BTreeMap::from([("count".to_string(), count.to_string())]),
        plural: Some((text_of(&forms["one"]), count)),
    }
}

fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or("").to_string()
}

fn number_of(value: &Value) -> Option<f64> {
    value.as_f64()
}

/// What a rule reads its readings through (`CloudReadingReader`).
struct Reader<'a> {
    readings: &'a Readings,
    properties: Option<&'a Value>,
    declared: &'a [String],
}

impl Reader<'_> {
    /// A reading's value, or `None` when the read did not bring it.
    fn value(&self, key: &str) -> Option<f64> {
        self.readings.get(key).map(|reading| reading.value)
    }

    /// A reading's value only when it is of the same period as another's: a sum the cloud
    /// writes only when it is not zero is zero for a period it is missing from.
    fn aligned(&self, key: &str, with_key: &str) -> f64 {
        match (self.readings.get(key), self.readings.get(with_key)) {
            (Some(reading), Some(other))
                if time_ms(&reading.time).is_some()
                    && time_ms(&reading.time) == time_ms(&other.time) =>
            {
                reading.value
            }
            _ => 0.0,
        }
    }

    /// An inventory property the rule declares, as a number.
    fn property(&self, path: &str) -> Option<f64> {
        if !self.declared.iter().any(|declared| declared == path) {
            return None;
        }
        match self.properties?.get(path)? {
            Value::Number(number) => number.as_f64(),
            Value::String(text) if !text.trim().is_empty() => text.trim().parse().ok(),
            Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
            _ => None,
        }
        .filter(|number| number.is_finite())
    }
}

fn critical(reason: HealthText) -> Option<Finding> {
    Some(Finding {
        severity: Severity::Critical,
        reason,
    })
}

fn warning(reason: HealthText) -> Option<Finding> {
    Some(Finding {
        severity: Severity::Warning,
        reason,
    })
}

/// The share of a store in use, from its capacity and what is free (`getStorageUsage`).
fn used_percent(capacity: f64, available: f64) -> Option<f64> {
    if !capacity.is_finite() || capacity <= 0.0 || !available.is_finite() {
        return None;
    }
    let free = available.max(0.0).min(capacity);
    Some((capacity - free) / capacity * 100.0)
}

/// What one rule finds in the readings.
fn evaluate(
    rule: &Rule,
    provider: &str,
    resource_type: &str,
    reader: &Reader<'_>,
) -> Option<Finding> {
    let arg = |at: usize| rule.args.get(at).unwrap_or(&Value::Null);
    let key_arg = || text_of(arg(0));
    match rule.kind.as_str() {
        // Critical while the reading is above zero: a check that fails, a tunnel down.
        "failsWhenAboveZero" => {
            let value = reader.value(&key_arg())?;
            if value > 0.0 {
                critical(said(&text_of(arg(1))))
            } else {
                None
            }
        }
        // Critical while the reading is zero: a health check or a tunnel that is up reads 1.
        "failsWhenZero" => {
            let value = reader.value(&key_arg())?;
            if value <= 0.0 {
                critical(said(&text_of(arg(1))))
            } else {
                None
            }
        }
        // A warning while the reading is above zero, said as a word.
        "warnsWhenAboveZero" => {
            let value = reader.value(&key_arg())?;
            if value > 0.0 {
                warning(said(&text_of(arg(1))))
            } else {
                None
            }
        }
        // A warning while the reading counts something, said with its count.
        "warnsOnCount" => {
            let value = reader.value(&key_arg())?;
            let forms = arg(1);
            if value >= 0.5 {
                warning(count_text(
                    &text_of(&forms["one"]),
                    &text_of(&forms["other"]),
                    value,
                ))
            } else {
                None
            }
        }
        // A warning while any of the readings is above zero ("Throttled").
        "warnsWhenAnyAboveZero" => {
            let any = arg(0)
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .any(|key| reader.value(key).is_some_and(|value| value > 0.0));
            if any {
                warning(said(&text_of(arg(1))))
            } else {
                None
            }
        }
        // A percent reading at or above its bands; `scale` turns a ratio into a percent.
        "percentAtOrAbove" => {
            let data = arg(0);
            let raw = reader.value(&text_of(&data["key"]))?;
            let percent = raw
                * number_of(&data["scale"])
                    .filter(|scale| *scale != 0.0)
                    .unwrap_or(1.0);
            let reason = text_of(&data["reason"]);
            if number_of(&data["criticalAt"]).is_some_and(|at| percent >= at) {
                return critical(percent_text(&reason, percent));
            }
            if number_of(&data["warnAt"]).is_some_and(|at| percent >= at) {
                warning(percent_text(&reason, percent))
            } else {
                None
            }
        }
        // A percent reading that should stay high: availability, health.
        "percentBelow" => {
            let data = arg(0);
            let percent = reader.value(&text_of(&data["key"]))?;
            let reason = text_of(&data["reason"]);
            if number_of(&data["criticalBelow"]).is_some_and(|below| percent < below) {
                return critical(percent_text(&reason, percent));
            }
            if number_of(&data["warnBelow"]).is_some_and(|below| percent < below) {
                warning(percent_text(&reason, percent))
            } else {
                None
            }
        }
        // The share of a period's requests that failed, once it held enough of them.
        "failedShare" => {
            let data = arg(0);
            let total_key = text_of(&data["total"]);
            let total = reader.value(&total_key)?;
            if total < CLOUD_HEALTH_MIN_REQUESTS {
                return None;
            }
            let failed: f64 = data["failures"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .map(|key| reader.aligned(key, &total_key))
                .sum();
            let percent = (failed / total * 100.0).min(100.0);
            let reason = text_of(&data["reason"]);
            if percent >= CLOUD_FAILED_SHARE_CRITICAL_PERCENT {
                return critical(percent_text(&reason, percent));
            }
            if percent >= CLOUD_FAILED_SHARE_WARNING_PERCENT {
                warning(percent_text(&reason, percent))
            } else {
                None
            }
        }
        // A wait at or above an hour, read in `secondsPerUnit`.
        "backlogAge" => {
            let data = arg(0);
            let value = reader.value(&text_of(&data["key"]))?;
            let seconds = value * number_of(&data["secondsPerUnit"]).unwrap_or(1.0);
            if seconds >= CLOUD_BACKLOG_AGE_SECONDS {
                warning(backlog_text(&data["reason"], seconds))
            } else {
                None
            }
        }
        // A database's storage, from what is free and what was allocated.
        "storageFromFreeBytes" => {
            let free = reader.value(&key_arg())?;
            let allocated = reader
                .property(RDS_ALLOCATED_STORAGE_PROPERTY)
                .filter(|gib| *gib > 0.0)?;
            let percent = used_percent(allocated * GIB, free)?;
            if percent >= CLOUD_STORAGE_FULL_PERCENT {
                return critical(percent_text(REASON_STORAGE_FULL, percent));
            }
            if percent >= CLOUD_STORAGE_HIGH_PERCENT {
                warning(percent_text(REASON_STORAGE_FULL, percent))
            } else {
                None
            }
        }
        "inline" => evaluate_inline(rule, provider, resource_type, reader),
        _ => None,
    }
}

/// The rules written out by hand in the TypeScript, by the readings they judge.
fn evaluate_inline(
    rule: &Rule,
    provider: &str,
    resource_type: &str,
    reader: &Reader<'_>,
) -> Option<Finding> {
    if !provider.eq_ignore_ascii_case("aws") {
        return None;
    }
    match resource_type.to_lowercase().as_str() {
        // The share of records delivered, 0 to 1: under 99% some failed.
        "aws::kinesisfirehose::deliverystream" => {
            let value = reader.value("aws/firehose/deliverytos3.success")?;
            if value < 0.99 {
                warning(said(REASON_DELIVERIES_FAILING))
            } else {
                None
            }
        }
        "aws::elasticbeanstalk::environment" => {
            let health = reader.value("aws/elasticbeanstalk/environmenthealth")?;
            if health >= CLOUD_BEANSTALK_HEALTH_SEVERE {
                return critical(said(REASON_ENVIRONMENT_HEALTH_SEVERE));
            }
            if health >= CLOUD_BEANSTALK_HEALTH_DEGRADED {
                warning(said(REASON_ENVIRONMENT_HEALTH_DEGRADED))
            } else {
                None
            }
        }
        // A group with fewer instances in service than it wants, in one period: a whole
        // instance short, so a period half spent launching one is not.
        "aws::autoscaling::autoscalinggroup" => {
            let desired = reader.value("aws/autoscaling/groupdesiredcapacity")?;
            let in_service = reader.value("aws/autoscaling/groupinserviceinstances")?;
            // Two periods' readings say nothing of each other.
            if in_service > 0.0
                && reader.aligned(
                    "aws/autoscaling/groupinserviceinstances",
                    "aws/autoscaling/groupdesiredcapacity",
                ) != in_service
            {
                return None;
            }
            let short = (desired - in_service).floor();
            if short >= 1.0 {
                warning(count_text(REASON_SHORT_ONE, REASON_SHORT_OTHER, short))
            } else {
                None
            }
        }
        // A web ACL blocking half its requests or more, once it blocked enough of them.
        "aws::wafv2::webacl" => {
            let blocked = reader.value("aws/wafv2/blockedrequests")?;
            let total =
                blocked + reader.aligned("aws/wafv2/allowedrequests", "aws/wafv2/blockedrequests");
            if blocked < CLOUD_HEALTH_MIN_REQUESTS {
                return None;
            }
            let percent = (blocked / total * 100.0).min(100.0);
            if percent >= CLOUD_BLOCKED_SHARE_WARNING_PERCENT {
                warning(percent_text(REASON_REQUESTS_BLOCKED, percent))
            } else {
                None
            }
        }
        _ => {
            tracing::debug!(
                "Cloud health: no hand-written rule of {resource_type} judges {:?}",
                rule.readings
            );
            None
        }
    }
}

/// What the rules find in a resource's readings, the most urgent first
/// (`findCloudHealthProblems`): every finding of its type's rules. Nothing for a type no rule
/// speaks for.
pub fn find_problems(
    provider: &str,
    resource_type: &str,
    readings: &Readings,
    properties: Option<&Value>,
) -> Vec<Finding> {
    let mut findings: Vec<Finding> = entry(provider, resource_type)
        .map(|entry| entry.rules.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|rule| {
            let reader = Reader {
                readings,
                properties,
                declared: &rule.properties,
            };
            evaluate(rule, provider, resource_type, &reader)
        })
        .collect();
    // Critical first; findings of one severity keep their rules' order.
    findings.sort_by_key(|finding| finding.severity);
    findings
}

/// The severity a resource's row keeps with its readings (`getCloudHealthSeverity`): the worst
/// of what its rules find, `None` when they find nothing.
pub fn severity(
    provider: &str,
    resource_type: &str,
    readings: &Readings,
    properties: Option<&Value>,
) -> Option<Severity> {
    find_problems(provider, resource_type, readings, properties)
        .first()
        .map(|finding| finding.severity)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn readings(pairs: &[(&str, f64, &str)]) -> Readings {
        pairs
            .iter()
            .map(|(key, value, time)| {
                (
                    (*key).to_string(),
                    Reading {
                        value: *value,
                        time: (*time).to_string(),
                        metric: None,
                    },
                )
            })
            .collect()
    }

    const T: &str = "2026-12-18T10:00:00.000Z";

    #[test]
    fn a_metrics_reading_key_is_its_stored_name_without_the_clouds_own_words() {
        assert_eq!(
            reading_key("aws", "amazonaws.com/AWS/EC2/StatusCheckFailed").as_deref(),
            Some("aws/ec2/statuscheckfailed")
        );
        assert_eq!(
            reading_key("azure", "azure_percentage_cpu_average").as_deref(),
            Some("percentage_cpu")
        );
        assert_eq!(
            reading_key("azure", "azure_availability").as_deref(),
            Some("availability")
        );
        assert_eq!(
            reading_key("gcp", "compute.googleapis.com/instance/cpu/utilization").as_deref(),
            Some("compute.googleapis.com/instance/cpu/utilization")
        );
        assert_eq!(reading_key("aws", "azure_x_average"), None);
        assert!(is_reading_key_of_type(
            "aws",
            "AWS::EC2::Instance",
            "aws/ec2/statuscheckfailed"
        ));
        assert!(!is_reading_key_of_type(
            "aws",
            "AWS::EC2::Instance",
            "aws/ec2/diskreadops"
        ));
        assert!(is_highest_of_its_series(
            "gcp",
            "agent.googleapis.com/disk/percent_used"
        ));
        assert_eq!(
            property_paths("aws", "AWS::RDS::DBInstance"),
            vec!["AllocatedStorage".to_string()]
        );
        assert!(property_paths("aws", "AWS::EC2::Instance").is_empty());
    }

    #[test]
    fn a_failing_check_is_critical_and_nothing_is_said_without_its_reading() {
        assert_eq!(
            severity(
                "aws",
                "AWS::EC2::Instance",
                &readings(&[("aws/ec2/statuscheckfailed", 1.0, T)]),
                None
            ),
            Some(Severity::Critical)
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::EC2::Instance",
                &readings(&[("aws/ec2/statuscheckfailed", 0.0, T)]),
                None
            ),
            None
        );
        assert_eq!(
            severity("aws", "AWS::EC2::Instance", &Readings::new(), None),
            None
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::Nothing::Here",
                &readings(&[("x", 1.0, T)]),
                None
            ),
            None
        );
    }

    #[test]
    fn a_share_of_failed_requests_is_judged_within_its_period_once_there_were_enough() {
        let lambda = |errors: f64, invocations: f64, errors_at: &str| {
            find_problems(
                "aws",
                "AWS::Lambda::Function",
                &readings(&[
                    ("aws/lambda/errors", errors, errors_at),
                    ("aws/lambda/invocations", invocations, T),
                ]),
                None,
            )
        };
        let found = lambda(60.0, 100.0, T);
        assert_eq!(found[0].severity, Severity::Critical);
        assert_eq!(
            found[0].reason.values.get("percent").map(String::as_str),
            Some("60%")
        );
        assert_eq!(lambda(6.0, 100.0, T)[0].severity, Severity::Warning);
        assert!(lambda(1.0, 100.0, T).is_empty());
        // Too few requests to judge, or errors of another period.
        assert!(lambda(10.0, 10.0, T).is_empty());
        assert!(lambda(60.0, 100.0, "2026-12-18T09:55:00.000Z").is_empty());
    }

    #[test]
    fn a_database_full_of_its_allocation_is_critical_from_its_inventory_and_free_space() {
        let free = |gib: f64| readings(&[("aws/rds/freestoragespace", gib * GIB, T)]);
        let properties = json!({ "AllocatedStorage": 100 });
        assert_eq!(
            severity("aws", "AWS::RDS::DBInstance", &free(3.0), Some(&properties)),
            Some(Severity::Critical)
        );
        assert_eq!(
            severity("aws", "AWS::RDS::DBInstance", &free(8.0), Some(&properties)),
            Some(Severity::Warning)
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::RDS::DBInstance",
                &free(50.0),
                Some(&properties)
            ),
            None
        );
        // Without its allocation there is nothing to compare.
        assert_eq!(
            severity("aws", "AWS::RDS::DBInstance", &free(3.0), None),
            None
        );
    }

    #[test]
    fn the_hand_written_rules_judge_as_node_did() {
        let group = |desired: f64, in_service: f64, in_service_at: &str| {
            severity(
                "aws",
                "AWS::AutoScaling::AutoScalingGroup",
                &readings(&[
                    ("aws/autoscaling/groupdesiredcapacity", desired, T),
                    (
                        "aws/autoscaling/groupinserviceinstances",
                        in_service,
                        in_service_at,
                    ),
                ]),
                None,
            )
        };
        assert_eq!(group(4.0, 2.0, T), Some(Severity::Warning));
        assert_eq!(group(4.0, 3.5, T), None);
        assert_eq!(group(4.0, 2.0, "2026-12-18T09:55:00.000Z"), None);
        assert_eq!(
            severity(
                "aws",
                "AWS::ElasticBeanstalk::Environment",
                &readings(&[("aws/elasticbeanstalk/environmenthealth", 25.0, T)]),
                None
            ),
            Some(Severity::Critical)
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::KinesisFirehose::DeliveryStream",
                &readings(&[("aws/firehose/deliverytos3.success", 0.5, T)]),
                None
            ),
            Some(Severity::Warning)
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::WAFv2::WebACL",
                &readings(&[
                    ("aws/wafv2/blockedrequests", 60.0, T),
                    ("aws/wafv2/allowedrequests", 40.0, T)
                ]),
                None
            ),
            Some(Severity::Warning)
        );
        assert_eq!(format_percent(99.95), "99.9%");
        assert_eq!(format_percent(95.4), "95%");
    }

    #[test]
    fn a_reading_read_less_often_than_every_read_is_held_for_its_hold() {
        let now = at("2026-12-18T10:20:00Z");
        let Some(hold) = hold_ms("azure", "Microsoft.Web/sites", "healthcheckstatus") else {
            return;
        };
        let previous = readings(&[
            ("healthcheckstatus", 100.0, "2026-12-18T10:00:00.000Z"),
            ("cpupercentage", 5.0, "2026-12-18T10:00:00.000Z"),
        ]);
        let current = readings(&[("cpupercentage", 7.0, "2026-12-18T10:15:00.000Z")]);
        let kept = with_held_readings("azure", "Microsoft.Web/sites", &previous, &current, now);
        assert_eq!(
            kept.get("healthcheckstatus").map(|reading| reading.value),
            Some(100.0)
        );
        assert_eq!(
            kept.get("cpupercentage").map(|reading| reading.value),
            Some(7.0)
        );
        let later = now + chrono::Duration::milliseconds(hold);
        let dropped =
            with_held_readings("azure", "Microsoft.Web/sites", &previous, &current, later);
        assert!(!dropped.contains_key("healthcheckstatus"));
        // Kept and read back.
        assert_eq!(read_readings(Some(&readings_json(&kept))), kept);
    }

    #[test]
    fn evaluate_covers_every_rule_kind_and_reading_parser_edge() {
        assert!(readings_stale_ms() > 0);
        assert_eq!(Severity::Critical.as_str(), "critical");
        assert_eq!(Severity::Warning.as_str(), "warning");
        assert_eq!(Severity::parse("critical"), Some(Severity::Critical));
        assert_eq!(Severity::parse("warning"), Some(Severity::Warning));
        assert_eq!(Severity::parse("ok"), None);

        // read_readings with numeric, string, bool, metric, and malformed entries
        let parsed = read_readings(Some(&json!({
            "Num": { "value": 42.5, "time": T, "metric": "  aws/ec2/cpu  " },
            "Str": { "value": "12.5", "time": T },
            "FlagTrue": { "value": true, "time": T },
            "FlagFalse": { "value": false, "time": T },
            "EmptyStr": { "value": "  ", "time": T },
            "BadTime": { "value": 1, "time": "not-a-time" },
            "NotObj": 123
        })));
        assert_eq!(parsed.get("num").map(|r| r.value), Some(42.5));
        assert_eq!(
            parsed.get("num").and_then(|r| r.metric.as_deref()),
            Some("aws/ec2/cpu")
        );
        assert_eq!(parsed.get("str").map(|r| r.value), Some(12.5));
        assert_eq!(parsed.get("flagtrue").map(|r| r.value), Some(1.0));
        assert_eq!(parsed.get("flagfalse").map(|r| r.value), Some(0.0));
        assert!(!parsed.contains_key("emptystr"));
        assert!(!parsed.contains_key("badtime"));
        assert!(read_readings(None).is_empty());
        let serialized = readings_json(&parsed);
        assert_eq!(serialized["num"]["metric"], "aws/ec2/cpu");
        assert_eq!(serialized["flagtrue"]["value"], 1);

        // with_held_readings preserves newer previous over older current
        if let Some(_hold) = hold_ms("azure", "Microsoft.Web/sites", "healthcheckstatus") {
            let prev = readings(&[("healthcheckstatus", 80.0, "2026-12-18T10:15:00.000Z")]);
            let curr = readings(&[("healthcheckstatus", 50.0, "2026-12-18T10:00:00.000Z")]);
            let merged = with_held_readings(
                "azure",
                "Microsoft.Web/sites",
                &prev,
                &curr,
                at("2026-12-18T10:20:00Z"),
            );
            assert_eq!(merged.get("healthcheckstatus").map(|r| r.value), Some(80.0));
        }

        // used_percent edge cases
        assert_eq!(used_percent(0.0, 0.0), None);
        assert_eq!(used_percent(f64::NAN, 10.0), None);
        assert_eq!(used_percent(100.0, -5.0), Some(100.0));
        assert_eq!(used_percent(100.0, 200.0), Some(0.0));

        // Direct evaluate() over all rule kinds
        let r = readings(&[
            ("k_zero", 0.0, T),
            ("k_one", 1.0, T),
            ("k_three", 3.0, T),
            ("k_pct", 0.96, T),
            ("k_avail", 80.0, T),
            ("k_age_hrs", 7200.0, T),
            ("k_age_days", 200_000.0, T),
            ("k_small_age", 60.0, T),
            ("k_free", 2.0 * GIB, T),
        ]);
        let props = json!({ "AllocatedStorage": "100", "FlagProp": true, "BadProp": "" });
        let declared = vec![
            "AllocatedStorage".to_string(),
            "FlagProp".to_string(),
            "BadProp".to_string(),
        ];
        let reader = Reader {
            readings: &r,
            properties: Some(&props),
            declared: &declared,
        };
        assert_eq!(reader.property("FlagProp"), Some(1.0));
        assert_eq!(reader.property("BadProp"), None);
        assert_eq!(reader.property("Undeclared"), None);

        let eval = |kind: &str, args: Vec<Value>| {
            let rule = Rule {
                kind: kind.to_string(),
                args,
                readings: Vec::new(),
                properties: declared.clone(),
            };
            evaluate(&rule, "aws", "AWS::EC2::Instance", &reader)
        };

        assert_eq!(
            eval("failsWhenZero", vec![json!("k_zero"), json!("Tunnel down")]).map(|f| f.severity),
            Some(Severity::Critical)
        );
        assert!(eval("failsWhenZero", vec![json!("k_one"), json!("Tunnel down")]).is_none());

        assert_eq!(
            eval("warnsWhenAboveZero", vec![json!("k_one"), json!("Errors")]).map(|f| f.severity),
            Some(Severity::Warning)
        );
        assert!(eval("warnsWhenAboveZero", vec![json!("k_zero"), json!("Errors")]).is_none());

        let counted = eval(
            "warnsOnCount",
            vec![
                json!("k_three"),
                json!({"one": "{{count}} drop", "other": "{{count}} drops"}),
            ],
        );
        assert_eq!(
            counted.as_ref().map(|f| f.severity),
            Some(Severity::Warning)
        );
        assert_eq!(
            counted
                .as_ref()
                .and_then(|f| f.reason.values.get("count"))
                .map(String::as_str),
            Some("3")
        );
        assert!(eval(
            "warnsOnCount",
            vec![json!("k_zero"), json!({"one": "1", "other": "n"})],
        )
        .is_none());

        assert_eq!(
            eval(
                "warnsWhenAnyAboveZero",
                vec![json!(["k_zero", "k_one"]), json!("Throttled")]
            )
            .map(|f| f.severity),
            Some(Severity::Warning)
        );
        assert!(eval(
            "warnsWhenAnyAboveZero",
            vec![json!(["k_zero"]), json!("Throttled")]
        )
        .is_none());

        assert_eq!(
            eval(
                "percentAtOrAbove",
                vec![json!({"key": "k_pct", "scale": 100, "criticalAt": 95, "warnAt": 85, "reason": "{{percent}} used"})]
            )
            .map(|f| f.severity),
            Some(Severity::Critical)
        );
        assert_eq!(
            eval(
                "percentAtOrAbove",
                vec![json!({"key": "k_pct", "scale": 100, "warnAt": 90, "reason": "{{percent}} used"})]
            )
            .map(|f| f.severity),
            Some(Severity::Warning)
        );
        assert!(eval(
            "percentAtOrAbove",
            vec![json!({"key": "k_pct", "scale": 1, "warnAt": 90, "reason": "{{percent}} used"})]
        )
        .is_none());

        assert_eq!(
            eval(
                "percentBelow",
                vec![json!({"key": "k_avail", "criticalBelow": 90, "reason": "{{percent}} up"})]
            )
            .map(|f| f.severity),
            Some(Severity::Critical)
        );
        assert_eq!(
            eval(
                "percentBelow",
                vec![json!({"key": "k_avail", "warnBelow": 95, "reason": "{{percent}} up"})]
            )
            .map(|f| f.severity),
            Some(Severity::Warning)
        );
        assert!(eval(
            "percentBelow",
            vec![json!({"key": "k_avail", "warnBelow": 50, "reason": "{{percent}} up"})]
        )
        .is_none());

        let backlog_reason = json!({
            "hours": { "one": "{{count}} hour", "other": "{{count}} hours" },
            "days": { "one": "{{count}} day", "other": "{{count}} days" }
        });
        let b_hrs = eval(
            "backlogAge",
            vec![json!({"key": "k_age_hrs", "secondsPerUnit": 1, "reason": backlog_reason})],
        );
        assert_eq!(
            b_hrs
                .as_ref()
                .and_then(|f| f.reason.values.get("count"))
                .map(String::as_str),
            Some("2")
        );
        let b_days = eval(
            "backlogAge",
            vec![json!({"key": "k_age_days", "secondsPerUnit": 1, "reason": backlog_reason})],
        );
        assert_eq!(
            b_days
                .as_ref()
                .and_then(|f| f.reason.values.get("count"))
                .map(String::as_str),
            Some("2")
        );
        assert!(eval(
            "backlogAge",
            vec![json!({"key": "k_small_age", "secondsPerUnit": 1, "reason": backlog_reason})],
        )
        .is_none());

        assert_eq!(
            eval("storageFromFreeBytes", vec![json!("k_free")]).map(|f| f.severity),
            Some(Severity::Critical)
        );
        assert!(eval("unknownKind", vec![]).is_none());

        // evaluate_inline extra branches: non-AWS, healthy/degraded Beanstalk, healthy Firehose, WAF below min/ratio, unknown inline
        let inline_rule = Rule {
            kind: "inline".to_string(),
            args: Vec::new(),
            readings: vec!["x".to_string()],
            properties: Vec::new(),
        };
        assert!(evaluate(&inline_rule, "gcp", "gce_instance", &reader).is_none());
        assert!(evaluate(&inline_rule, "aws", "AWS::Unknown::Type", &reader).is_none());
        assert_eq!(
            severity(
                "aws",
                "AWS::ElasticBeanstalk::Environment",
                &readings(&[("aws/elasticbeanstalk/environmenthealth", 20.0, T)]),
                None
            ),
            Some(Severity::Warning)
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::ElasticBeanstalk::Environment",
                &readings(&[("aws/elasticbeanstalk/environmenthealth", 5.0, T)]),
                None
            ),
            None
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::KinesisFirehose::DeliveryStream",
                &readings(&[("aws/firehose/deliverytos3.success", 1.0, T)]),
                None
            ),
            None
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::WAFv2::WebACL",
                &readings(&[
                    ("aws/wafv2/blockedrequests", 5.0, T),
                    ("aws/wafv2/allowedrequests", 1.0, T)
                ]),
                None
            ),
            None
        );
        assert_eq!(
            severity(
                "aws",
                "AWS::WAFv2::WebACL",
                &readings(&[
                    ("aws/wafv2/blockedrequests", 25.0, T),
                    ("aws/wafv2/allowedrequests", 100.0, T)
                ]),
                None
            ),
            None
        );
    }
}
