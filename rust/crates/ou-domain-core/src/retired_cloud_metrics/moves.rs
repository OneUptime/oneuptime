//! Monitors moved off the metrics their clouds deprecate (#9739, Node's
//! `Utils/Metrics/RetiredCloudMetricMoves`).
//!
//! Two metrics the cloud connections read are deprecated by their providers, and the
//! connections read what replaces each. A Metrics monitor whose query reads one moves to its
//! replacement:
//!
//! - A Pub/Sub topic's `pubsub.googleapis.com/topic/send_message_operation_count`, which
//!   OneUptime read as a rate a second, is replaced by
//!   `pubsub.googleapis.com/topic/message_sizes_count`, read as the messages published a
//!   minute: 60 of one are one of the other. A query moved keeps its aggregation (every one it
//!   can have is linear); each threshold compared with it is 60 times what it was, and a
//!   formula over it reads it divided by 60, so the monitor fires when it did.
//! - A Cosmos DB account's ServerSideLatency (`azure_serversidelatency_<aggregation>`) is
//!   replaced by ServerSideLatencyDirect (clients in direct mode) and
//!   ServerSideLatencyGateway (gateway mode). All three are in milliseconds: a query moved
//!   reads the one the account reports, under the aggregation it was stored with, and nothing
//!   else of the monitor changes. Which one the account reports is the caller's to find out
//!   ([`CosmosLatencyEvidence`]).
//!
//! A query is left as it is - and says why ([`RetiredCloudMetricKeptReason`]) - where moving
//! it would change what its monitor judges: a Pub/Sub query of one response code, one that
//! counts points, a threshold entered in a unit of its own, a formula that cannot be read; a
//! Cosmos DB query of an account that reported neither latency.
//!
//! Pure: it reads and writes the stored monitor steps it is handed and says what it did. A
//! dashboard's widgets and an SLO are read into the same [`RetiredCloudMetricRead`] and moved
//! by the same rule ([`super::chart_moves`]).

use super::formula::{is_identifier_part, is_identifier_start, validate_formula};
use super::slots::{Path, Slot};
use ou_model_hooks::js;
use ou_telemetry::inventory::js::{js_number_to_string, js_number_value};
use serde_json::Value;

/// A Pub/Sub topic's publish operations (`PUBSUB_PUBLISH_OPERATIONS_METRIC`).
pub const PUBSUB_PUBLISH_OPERATIONS_METRIC: &str =
    "pubsub.googleapis.com/topic/send_message_operation_count";

/// What replaces them: the messages the topic published (`PUBSUB_MESSAGES_PUBLISHED_METRIC`).
pub const PUBSUB_MESSAGES_PUBLISHED_METRIC: &str =
    "pubsub.googleapis.com/topic/message_sizes_count";

/// The publish operations, read a second at a time, against the messages published, read a
/// minute at a time: a threshold moves by 60 (`PUBSUB_PUBLISH_OPERATIONS_SCALE`).
pub const PUBSUB_PUBLISH_OPERATIONS_SCALE: f64 = 60.0;

/// The labels Google split the publish operations by, which the replacement has not.
const PUBSUB_RESPONSE_LABELS: [&str; 2] = ["response_code", "response_class"];

/// `azure_serversidelatency_<aggregation>`, as the azure_monitor receiver and the connection
/// store it.
const COSMOS_SERVER_SIDE_LATENCY_PREFIX: &str = "azure_serversidelatency_";
const COSMOS_SERVER_SIDE_LATENCY_AGGREGATIONS: [&str; 5] =
    ["average", "total", "maximum", "minimum", "count"];

/// The filters whose value is a threshold in the metric's own unit (`THRESHOLD_FILTER_TYPES`).
const THRESHOLD_FILTER_TYPES: [&str; 8] = [
    "Greater Than",
    "Less Than",
    "Greater Than Or Equal To",
    "Less Than Or Equal To",
    "Equal To",
    "Not Equal To",
    "Forecast Above",
    "Forecast Below",
];

/// `CheckOn.MetricValue`.
const METRIC_VALUE: &str = "Metric Value";

/// `AggregationType.Count`.
const COUNT: &str = "Count";

/// One of the two deprecated metrics (`RetiredCloudMetric`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RetiredCloudMetric {
    /// A Pub/Sub topic's `send_message_operation_count`.
    PubSubPublishOperations,
    /// A Cosmos DB account's ServerSideLatency.
    CosmosServerSideLatency,
}

impl RetiredCloudMetric {
    /// As Node names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PubSubPublishOperations => "PubSubPublishOperations",
            Self::CosmosServerSideLatency => "CosmosServerSideLatency",
        }
    }
}

/// How a Cosmos DB account's clients connect, which says which latency it reports
/// (`CosmosConnectionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CosmosConnectionMode {
    /// Direct mode.
    Direct,
    /// Gateway mode.
    Gateway,
}

impl CosmosConnectionMode {
    /// As its latency's name holds it: `direct`, `gateway`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Gateway => "gateway",
        }
    }

    const fn other(self) -> Self {
        match self {
            Self::Direct => Self::Gateway,
            Self::Gateway => Self::Direct,
        }
    }
}

/// A query of a deprecated metric, wherever it is stored (`RetiredCloudMetricQuery`).
#[derive(Debug, Clone, PartialEq)]
pub struct RetiredCloudMetricQuery {
    /// Which of the two.
    pub metric: RetiredCloudMetric,
    /// The query's variable ("a"), when it has one.
    pub metric_variable: Option<String>,
    /// As the query names it.
    pub metric_name: String,
    /// Its attribute filter, as stored; null when it has none.
    pub attributes: Value,
}

/// Why a query is left as it is (`RetiredCloudMetricKeptReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetiredCloudMetricKeptReason {
    /// A query of one response code's publishes: the replacement counts what was published.
    ResponseCode,
    /// A count of points, which a rate a second and a count a minute do not share.
    PointCount,
    /// A threshold entered in a unit of its own, which a factor of 60 may not convert.
    ThresholdUnit,
    /// A formula over it that could not be read, to divide it by 60.
    Formula,
    /// A Cosmos DB account that reported neither latency, and whose API does not say.
    ConnectionModeUnknown,
}

/// A threshold compared with a moved query, before and after.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThresholdChange {
    /// What it was.
    pub from: f64,
    /// What it is.
    pub to: f64,
}

/// A formula over a moved query, before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormulaChange {
    /// The formula's own variable, when it has one.
    pub alias: Option<String>,
    /// What it was.
    pub from: String,
    /// What it is.
    pub to: String,
}

/// A query moved (`RetiredCloudMetricMove`).
#[derive(Debug, Clone, PartialEq)]
pub struct RetiredCloudMetricMove {
    /// Which of the two it read.
    pub metric: RetiredCloudMetric,
    /// Its variable, when it has one.
    pub metric_variable: Option<String>,
    /// What it read.
    pub from: String,
    /// What it reads.
    pub to: String,
    /// Each threshold compared with it, before and after.
    pub thresholds: Vec<ThresholdChange>,
    /// Each formula over it, before and after.
    pub formulas: Vec<FormulaChange>,
    /// A Cosmos DB account's: how its clients connect.
    pub connection_mode: Option<CosmosConnectionMode>,
    /// The other latency, when the account reported both: what this query no longer reads.
    pub also_reported: Option<String>,
}

/// A query left as it is (`RetiredCloudMetricKept`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetiredCloudMetricKept {
    /// Which of the two it reads.
    pub metric: RetiredCloudMetric,
    /// Its variable, when it has one.
    pub metric_variable: Option<String>,
    /// As it names it.
    pub metric_name: String,
    /// Why.
    pub reason: RetiredCloudMetricKeptReason,
    /// What to read instead, by its stored name.
    pub replacements: Vec<String>,
}

/// What a move did (`RetiredCloudMetricOutcome`): each query moved, and each left as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RetiredCloudMetricOutcome {
    /// The queries moved, in order.
    pub moved: Vec<RetiredCloudMetricMove>,
    /// The queries left as they are, in order.
    pub kept: Vec<RetiredCloudMetricKept>,
}

/// What is known of a Cosmos DB account's latencies (`CosmosLatencyEvidence`): the points
/// each replacement reported lately, and whether its API connects through the gateway alone
/// (an account of the API for MongoDB).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CosmosLatencyEvidence {
    /// The points of the direct-mode latency.
    pub direct_points: i64,
    /// The points of the gateway-mode latency.
    pub gateway_points: i64,
    /// Whether its clients connect through the gateway alone.
    pub is_gateway_only: bool,
}

/// What finds the evidence of a Cosmos DB query's account (`evidenceOf`).
pub type EvidenceOf<'a> = dyn Fn(&RetiredCloudMetricQuery) -> Option<CosmosLatencyEvidence> + 'a;

/// `String(value)`, of what may be absent (`undefined`).
fn string_of(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_string(), js::to_string)
}

/// The aggregation of `azure_serversidelatency_<aggregation>`, of a name trimmed and in lower
/// case.
fn cosmos_aggregation(name: &str) -> Option<&str> {
    let aggregation = name.strip_prefix(COSMOS_SERVER_SIDE_LATENCY_PREFIX)?;
    COSMOS_SERVER_SIDE_LATENCY_AGGREGATIONS
        .contains(&aggregation)
        .then_some(aggregation)
}

/// What a stored metric name is, of the two deprecated (`getRetiredCloudMetric`): none for
/// any other.
pub fn retired_cloud_metric_of(metric_name: &str) -> Option<RetiredCloudMetric> {
    let name = js::trim(metric_name).to_lowercase();
    if name == PUBSUB_PUBLISH_OPERATIONS_METRIC {
        return Some(RetiredCloudMetric::PubSubPublishOperations);
    }
    cosmos_aggregation(&name).map(|_| RetiredCloudMetric::CosmosServerSideLatency)
}

/// [`retired_cloud_metric_of`] a stored value: none for one that is no text.
pub fn get_retired_cloud_metric(metric_name: Option<&Value>) -> Option<RetiredCloudMetric> {
    retired_cloud_metric_of(metric_name?.as_str()?)
}

/// The latency that replaces a stored ServerSideLatency, by how the account's clients connect
/// (`getCosmosLatencyReplacement`): the same aggregation, as the read and the receiver store
/// them (`azure_serversidelatencydirect_average`).
pub fn get_cosmos_latency_replacement(
    metric_name: &str,
    mode: CosmosConnectionMode,
) -> Option<String> {
    let name = js::trim(metric_name).to_lowercase();
    cosmos_aggregation(&name)
        .map(|aggregation| format!("azure_serversidelatency{}_{aggregation}", mode.as_str()))
}

/// What replaces a retired metric's query, by its stored names
/// (`getRetiredCloudMetricReplacements`): one for Pub/Sub, two for Cosmos DB.
pub fn get_retired_cloud_metric_replacements(metric_name: &str) -> Vec<String> {
    if retired_cloud_metric_of(metric_name) == Some(RetiredCloudMetric::PubSubPublishOperations) {
        return vec![PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string()];
    }
    [CosmosConnectionMode::Direct, CosmosConnectionMode::Gateway]
        .into_iter()
        .filter_map(|mode| get_cosmos_latency_replacement(metric_name, mode))
        .collect()
}

/// The connection mode a Cosmos DB query moves to (`chooseCosmosConnectionMode`): the latency
/// the account reported - the one with more points when it reported both, and then whether it
/// reported both - else the gateway's, for an API that connects through it alone. None when
/// nothing says.
pub fn choose_cosmos_connection_mode(
    evidence: Option<&CosmosLatencyEvidence>,
) -> Option<(CosmosConnectionMode, bool)> {
    let evidence = evidence?;
    let direct = evidence.direct_points.max(0);
    let gateway = evidence.gateway_points.max(0);
    if direct > 0 || gateway > 0 {
        let mode = if gateway > direct {
            CosmosConnectionMode::Gateway
        } else {
            CosmosConnectionMode::Direct
        };
        return Some((mode, direct > 0 && gateway > 0));
    }
    evidence
        .is_gateway_only
        .then_some((CosmosConnectionMode::Gateway, false))
}

/// A query's `filterData` (`getFilterData`): the object its metric and aggregation live on.
pub(crate) fn filter_data_path(root: &Value, query: &Path) -> Option<Path> {
    let path = query.key("metricQueryData").key("filterData");
    path.record(root).map(|_| path)
}

/// A query's or a formula's variable (`getMetricVariable`): its `metricAliasData`'s
/// `metricVariable`, when it is text.
pub(crate) fn metric_variable(root: &Value, config: &Path) -> Option<String> {
    config
        .key("metricAliasData")
        .field(root, "metricVariable")
        .and_then(Value::as_str)
        .filter(|variable| !variable.is_empty())
        .map(str::to_string)
}

/// A Metrics step of stored monitor steps: its metric monitor and its criteria instances.
#[derive(Debug)]
struct StoredMetricStep {
    metric_monitor: Path,
    criteria_instances: Vec<Path>,
}

/// Each Metrics step of stored monitor steps (`getStoredMetricSteps`).
fn stored_metric_steps(root: &Value) -> Vec<StoredMetricStep> {
    let mut steps = Vec::new();
    for step in Path::root()
        .key("value")
        .records_of(root, "monitorStepsInstanceArray")
    {
        let value = step.key("value");
        if !value.has_record(root, "metricMonitor") {
            continue;
        }
        let criteria_instances = value
            .key("monitorCriteria")
            .key("value")
            .records_of(root, "monitorCriteriaInstanceArray")
            .into_iter()
            .map(|instance| instance.key("value"))
            .filter(|instance| instance.record(root).is_some())
            .collect();
        steps.push(StoredMetricStep {
            metric_monitor: value.key("metricMonitor"),
            criteria_instances,
        });
    }
    steps
}

/// A metric monitor's queries that have a filter (`getQueryConfigs`).
fn query_configs(root: &Value, metric_monitor: &Path) -> Vec<Path> {
    metric_monitor
        .key("metricViewConfig")
        .records_of(root, "queryConfigs")
        .into_iter()
        .filter(|query| filter_data_path(root, query).is_some())
        .collect()
}

/// A metric monitor's formulas (`getFormulaConfigs`).
fn formula_configs(root: &Value, metric_monitor: &Path) -> Vec<Path> {
    metric_monitor
        .key("metricViewConfig")
        .records_of(root, "formulaConfigs")
}

/// Every query of stored monitor steps that reads a metric its cloud deprecates, in order
/// (`findRetiredCloudMetricQueries`).
pub fn find_retired_cloud_metric_queries(monitor_steps: &Value) -> Vec<RetiredCloudMetricQuery> {
    let mut found = Vec::new();
    for step in stored_metric_steps(monitor_steps) {
        for query in query_configs(monitor_steps, &step.metric_monitor) {
            let Some(filter) = filter_data_path(monitor_steps, &query) else {
                continue;
            };
            let name = filter.field(monitor_steps, "metricName");
            if let Some(metric) = get_retired_cloud_metric(name) {
                found.push(RetiredCloudMetricQuery {
                    metric,
                    metric_variable: metric_variable(monitor_steps, &query),
                    metric_name: name.and_then(Value::as_str).unwrap_or_default().to_string(),
                    attributes: filter
                        .field(monitor_steps, "attributes")
                        .cloned()
                        .unwrap_or(Value::Null),
                });
            }
        }
    }
    found
}

/// The criteria filters that compare a query's values, of every criteria instance of its step
/// (`getComparingFilters`): the ones that name its variable, and - for the step's first query -
/// the ones that name none, which read it.
fn comparing_filters(
    root: &Value,
    criteria_instances: &[Path],
    metric_variable: Option<&str>,
    is_first_query: bool,
) -> Vec<Path> {
    let mut filters = Vec::new();
    for instance in criteria_instances {
        for filter in instance.records_of(root, "filters") {
            if filter.field(root, "checkOn").and_then(Value::as_str) != Some(METRIC_VALUE) {
                continue;
            }
            let alias = filter
                .key("metricMonitorOptions")
                .field(root, "metricAlias")
                .and_then(Value::as_str)
                .filter(|alias| !alias.is_empty());
            let names_it = match alias {
                Some(alias) => Some(alias) == metric_variable,
                None => is_first_query,
            };
            if names_it {
                filters.push(filter);
            }
        }
    }
    filters
}

/// A threshold's number, from what a filter stores: a number, or a numeric text
/// (`readThreshold`).
pub fn read_threshold(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|number| number.is_finite()),
        Value::String(text) if !js::trim(text).is_empty() => {
            Some(js::string_to_number(text)).filter(|number| number.is_finite())
        }
        _ => None,
    }
}

/// `Number(value.toPrecision(12))`: `value` to 12 significant digits, a tie away from zero as
/// JavaScript rounds one.
fn to_precision_12(value: f64) -> f64 {
    if value == 0.0 {
        return 0.0;
    }
    if !value.is_finite() {
        return value;
    }
    // Every digit of |value|: a double's decimal expansion has at most 767 significant ones.
    let exact = format!("{:.800e}", value.abs());
    let Some((mantissa, exponent)) = exact.split_once('e') else {
        return value;
    };
    let Ok(exponent) = exponent.parse::<i32>() else {
        return value;
    };
    let digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|digit| digit - b'0')
        .collect();
    let (kept, rest) = digits.split_at(digits.len().min(12));
    let mut whole: u64 = kept
        .iter()
        .fold(0, |whole, digit| whole * 10 + u64::from(*digit));
    if rest.first().is_some_and(|digit| *digit >= 5) {
        whole += 1;
    }
    let sign = if value < 0.0 { "-" } else { "" };
    format!("{sign}{whole}e{}", exponent - 11)
        .parse()
        .unwrap_or(value)
}

/// A number times a factor, without the float's dust: 0.1 * 60 is 6 (`scaleThreshold`).
pub fn scale_threshold(value: f64, factor: f64) -> f64 {
    to_precision_12(value * factor)
}

/// A formula, each variable it names (`$a`, or a bare `a`) written as `write` says,
/// everything else as it is (`rewriteFormulaVariables`): the variables the evaluator reads, a
/// number's exponent letter never one ("1e3" names no `e3`).
fn rewrite_formula_variables(formula: &str, mut write: impl FnMut(&str, &str) -> String) -> String {
    let is_digit_or_point = |c: char| c.is_ascii_digit() || c == '.';
    let chars: Vec<char> = formula.chars().collect();
    let mut rewritten = String::with_capacity(formula.len());
    let mut position = 0;
    while let Some(&c) = chars.get(position) {
        if is_digit_or_point(c) {
            let mut end = position;
            while let Some(&next) = chars.get(end) {
                let previous = end.checked_sub(1).and_then(|at| chars.get(at)).copied();
                if is_digit_or_point(next)
                    || (matches!(next, 'e' | 'E') && end > position)
                    || (matches!(next, '+' | '-') && matches!(previous, Some('e' | 'E')))
                {
                    end += 1;
                    continue;
                }
                break;
            }
            rewritten.extend(&chars[position..end]);
            position = end;
            continue;
        }
        if c == '$' || is_identifier_start(c) {
            let mut end = position + 1;
            while chars.get(end).copied().is_some_and(is_identifier_part) {
                end += 1;
            }
            let token: String = chars[position..end].iter().collect();
            let name = token.strip_prefix('$').unwrap_or(&token);
            rewritten.push_str(&write(&token, name));
            position = end;
            continue;
        }
        rewritten.push(c);
        position += 1;
    }
    rewritten
}

/// The variables a formula names, without their `$` (`getFormulaVariables`).
fn formula_variables(formula: &str) -> Vec<String> {
    let mut names = Vec::new();
    rewrite_formula_variables(formula, |token, name| {
        if !name.is_empty() {
            names.push(name.to_string());
        }
        token.to_string()
    });
    names
}

/// Whether a formula reads as the evaluator reads one (`isReadableFormula`).
fn is_readable_formula(formula: &str) -> bool {
    validate_formula(formula, &formula_variables(formula)).is_ok()
}

/// Whether a formula names a variable, whatever its case, with or without its `$`
/// (`namesVariable`).
fn names_variable(formula: &str, variable: &str) -> bool {
    let variable = variable.to_lowercase();
    formula_variables(formula)
        .iter()
        .any(|name| name.to_lowercase() == variable)
}

/// A formula with each mention of a variable divided by a factor (`divideFormulaVariable`):
/// `$a * 100` reads `($a / 60) * 100`. None when the formula does not read as the evaluator
/// reads one: a formula it could not judge before is not guessed at.
pub fn divide_formula_variable(formula: &str, variable: &str, factor: f64) -> Option<String> {
    if !is_readable_formula(formula) {
        return None;
    }
    let variable = variable.to_lowercase();
    let factor = js_number_to_string(factor);
    Some(rewrite_formula_variables(formula, |token, name| {
        if name.to_lowercase() == variable {
            format!("({token} / {factor})")
        } else {
            token.to_string()
        }
    }))
}

/// A value compared with a read's values, in the metric's own unit
/// (`RetiredCloudMetricThreshold`).
#[derive(Debug, Clone)]
pub(crate) struct ThresholdSlot {
    /// Where it is kept.
    pub(crate) slot: Slot,
    /// Whether its value is a threshold of the metric's (a monitor's filter of a comparing
    /// type; every threshold of a chart): only those are scaled.
    pub(crate) is_threshold: bool,
    /// A unit it was entered in, where it can be (a monitor filter's `thresholdUnit`).
    pub(crate) unit: Option<Slot>,
}

impl ThresholdSlot {
    /// A threshold of the metric's at `slot`, with no unit of its own.
    pub(crate) fn of(slot: Slot) -> Self {
        Self {
            slot,
            is_threshold: true,
            unit: None,
        }
    }
}

/// A formula over a read's variable (`RetiredCloudMetricFormula`).
#[derive(Debug, Clone)]
pub(crate) struct FormulaSlot {
    /// Where its text is kept.
    pub(crate) slot: Slot,
    /// The formula's own variable, when it has one.
    pub(crate) alias: Option<String>,
}

/// One read of a deprecated metric, wherever it is stored (`RetiredCloudMetricRead`): where
/// its name is written, what it is split by and aggregated with, its legend's unit, each
/// threshold compared with it and each formula over it.
#[derive(Debug, Clone)]
pub(crate) struct RetiredCloudMetricRead {
    pub(crate) metric: RetiredCloudMetric,
    pub(crate) metric_variable: Option<String>,
    pub(crate) metric_name: String,
    /// Where its name is written.
    pub(crate) name: Slot,
    /// Its filter, as stored.
    pub(crate) attributes: Value,
    /// The keys it is split by, as stored.
    pub(crate) split_by: Vec<Value>,
    /// Its aggregation, as stored.
    pub(crate) aggregation: Option<Value>,
    /// The unit its legend or column says.
    pub(crate) legend_unit: Option<Slot>,
    pub(crate) thresholds: Vec<ThresholdSlot>,
    pub(crate) formulas: Vec<FormulaSlot>,
    /// Words of its filter that name what it is split or filtered by, where they are not keys
    /// of `attributes` (an SLO's filter, written as text).
    pub(crate) filter_words: Vec<String>,
}

impl RetiredCloudMetricRead {
    /// The read's query, as a Cosmos DB account's evidence is found by
    /// (`toRetiredCloudMetricQuery`).
    pub(crate) fn query(&self) -> RetiredCloudMetricQuery {
        RetiredCloudMetricQuery {
            metric: self.metric,
            metric_variable: self.metric_variable.clone(),
            metric_name: self.metric_name.clone(),
            attributes: self.attributes.clone(),
        }
    }
}

/// Whether `words` name `label` as a word of its own
/// (`/(^|[^a-z0-9_.])<label>([^a-z0-9_]|$)/i`).
fn names_label(words: &str, label: &str) -> bool {
    let chars: Vec<char> = words.chars().collect();
    let label: Vec<char> = label.chars().collect();
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    (0..chars.len()).any(|start| {
        let end = start + label.len();
        let is_label = chars.get(start..end).is_some_and(|run| {
            run.iter()
                .zip(&label)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
        });
        let is_after_a_break = start
            .checked_sub(1)
            .and_then(|at| chars.get(at))
            .is_none_or(|c| !is_word(*c) && *c != '.');
        let is_before_a_break = chars.get(end).is_none_or(|c| !is_word(*c));
        is_label && is_after_a_break && is_before_a_break
    })
}

/// Whether a read is split or filtered by a response code, which the replacement has not
/// (`readsResponseCode`).
fn reads_response_code(read: &RetiredCloudMetricRead) -> bool {
    let attribute_keys = read
        .attributes
        .as_object()
        .into_iter()
        .flat_map(|attributes| attributes.keys().map(String::as_str));
    let split_keys = read.split_by.iter().filter_map(Value::as_str);
    if attribute_keys
        .chain(split_keys)
        .any(|key| PUBSUB_RESPONSE_LABELS.contains(&js::trim(key).to_lowercase().as_str()))
    {
        return true;
    }
    read.filter_words.iter().any(|words| {
        PUBSUB_RESPONSE_LABELS
            .iter()
            .any(|label| names_label(words, label))
    })
}

/// Whether a unit is one a second (`PER_SECOND_UNIT`, `/\/\s*s(ec(ond)?)?$/i`), of a unit
/// already trimmed.
fn is_per_second_unit(unit: &str) -> bool {
    let lower = unit.to_ascii_lowercase();
    ["second", "sec", "s"].iter().any(|suffix| {
        lower
            .strip_suffix(suffix)
            .is_some_and(|rest| rest.trim_end_matches(js::is_space).ends_with('/'))
    })
}

/// Why a Pub/Sub read of the publish operations stays as it is; none when it moves
/// (`getPubSubKeptReason`).
fn pub_sub_kept_reason(
    root: &Value,
    read: &RetiredCloudMetricRead,
) -> Option<RetiredCloudMetricKeptReason> {
    if reads_response_code(read) {
        return Some(RetiredCloudMetricKeptReason::ResponseCode);
    }
    if read.aggregation.as_ref().and_then(Value::as_str) == Some(COUNT) {
        return Some(RetiredCloudMetricKeptReason::PointCount);
    }
    for threshold in &read.thresholds {
        if let Some(unit) = threshold.unit.as_ref().and_then(|unit| unit.text(root)) {
            let unit = js::trim(unit);
            if !unit.is_empty() && !is_per_second_unit(unit) && unit != "1" {
                return Some(RetiredCloudMetricKeptReason::ThresholdUnit);
            }
        }
    }
    if let Some(variable) = &read.metric_variable {
        for formula in &read.formulas {
            let Some(text) = formula.slot.text(root) else {
                continue;
            };
            if js::trim(text).is_empty() {
                continue;
            }
            if names_variable(text, variable)
                && divide_formula_variable(text, variable, PUBSUB_PUBLISH_OPERATIONS_SCALE)
                    .is_none()
            {
                return Some(RetiredCloudMetricKeptReason::Formula);
            }
        }
    }
    None
}

/// A read left as it is, with why (`keepRead`).
fn keep_read(
    read: &RetiredCloudMetricRead,
    reason: RetiredCloudMetricKeptReason,
) -> RetiredCloudMetricKept {
    RetiredCloudMetricKept {
        metric: read.metric,
        metric_variable: read.metric_variable.clone(),
        metric_name: read.metric_name.clone(),
        reason,
        replacements: get_retired_cloud_metric_replacements(&read.metric_name),
    }
}

/// What became of one read.
#[derive(Debug)]
enum ReadOutcome {
    Moved(RetiredCloudMetricMove),
    Kept(RetiredCloudMetricKept),
}

/// `moveCosmosRead`.
fn move_cosmos_read(
    root: &mut Value,
    read: &RetiredCloudMetricRead,
    evidence: Option<CosmosLatencyEvidence>,
) -> ReadOutcome {
    let chosen = choose_cosmos_connection_mode(evidence.as_ref());
    let to = chosen.and_then(|(mode, _)| get_cosmos_latency_replacement(&read.metric_name, mode));
    let (Some((mode, also_reported)), Some(to)) = (chosen, to) else {
        return ReadOutcome::Kept(keep_read(
            read,
            RetiredCloudMetricKeptReason::ConnectionModeUnknown,
        ));
    };
    read.name.write(root, Value::String(to.clone()));
    ReadOutcome::Moved(RetiredCloudMetricMove {
        metric: read.metric,
        metric_variable: read.metric_variable.clone(),
        from: read.metric_name.clone(),
        to,
        thresholds: Vec::new(),
        formulas: Vec::new(),
        connection_mode: Some(mode),
        also_reported: if also_reported {
            get_cosmos_latency_replacement(&read.metric_name, mode.other())
        } else {
            None
        },
    })
}

/// `movePubSubRead`.
fn move_pub_sub_read(root: &mut Value, read: &RetiredCloudMetricRead) -> ReadOutcome {
    if let Some(reason) = pub_sub_kept_reason(root, read) {
        return ReadOutcome::Kept(keep_read(read, reason));
    }
    let mut moved = RetiredCloudMetricMove {
        metric: read.metric,
        metric_variable: read.metric_variable.clone(),
        from: read.metric_name.clone(),
        to: PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string(),
        thresholds: Vec::new(),
        formulas: Vec::new(),
        connection_mode: None,
        also_reported: None,
    };
    read.name.write(
        root,
        Value::String(PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string()),
    );
    // Its legend's per-second unit says a rate it no longer is.
    if let Some(legend_unit) = &read.legend_unit {
        if legend_unit
            .text(root)
            .is_some_and(|unit| is_per_second_unit(js::trim(unit)))
        {
            legend_unit.remove(root);
        }
    }
    for threshold in &read.thresholds {
        if let Some(unit) = &threshold.unit {
            if unit
                .text(root)
                .is_some_and(|unit| !js::trim(unit).is_empty())
            {
                unit.remove(root);
            }
        }
        let value = threshold.slot.read(root).cloned();
        let Some(number) = read_threshold(value.as_ref()) else {
            continue;
        };
        if !threshold.is_threshold {
            continue;
        }
        let scaled = scale_threshold(number, PUBSUB_PUBLISH_OPERATIONS_SCALE);
        let written = if matches!(value, Some(Value::String(_))) {
            Value::String(js_number_to_string(scaled))
        } else {
            js_number_value(scaled)
        };
        threshold.slot.write(root, written);
        moved.thresholds.push(ThresholdChange {
            from: number,
            to: scaled,
        });
    }
    if let Some(variable) = &read.metric_variable {
        for formula in &read.formulas {
            let Some(text) = formula.slot.text(root).map(str::to_string) else {
                continue;
            };
            if !names_variable(&text, variable) {
                continue;
            }
            // It reads: the kept reason above said so of this very text.
            let Some(rewritten) =
                divide_formula_variable(&text, variable, PUBSUB_PUBLISH_OPERATIONS_SCALE)
            else {
                continue;
            };
            formula.slot.write(root, Value::String(rewritten.clone()));
            moved.formulas.push(FormulaChange {
                alias: formula.alias.clone(),
                from: text,
                to: rewritten,
            });
        }
    }
    ReadOutcome::Moved(moved)
}

/// Every read's outcome, moved or kept, in order (`moveRetiredCloudMetricReads`), each
/// written on `root` where it is stored. A read sees what the reads before it wrote: two
/// queries of one formula each divide their own variable in it.
pub(crate) fn move_retired_cloud_metric_reads(
    root: &mut Value,
    reads: &[RetiredCloudMetricRead],
    evidence_of: &EvidenceOf<'_>,
) -> RetiredCloudMetricOutcome {
    let mut outcome = RetiredCloudMetricOutcome::default();
    for read in reads {
        let result = match read.metric {
            RetiredCloudMetric::CosmosServerSideLatency => {
                move_cosmos_read(root, read, evidence_of(&read.query()))
            }
            RetiredCloudMetric::PubSubPublishOperations => move_pub_sub_read(root, read),
        };
        match result {
            ReadOutcome::Moved(moved) => outcome.moved.push(moved),
            ReadOutcome::Kept(kept) => outcome.kept.push(kept),
        }
    }
    outcome
}

/// A stored query config's read, when it reads a deprecated metric
/// (`readRetiredCloudMetricQueryConfig`): a monitor step's, a chart's or a value widget's
/// query, with what compares with it where it is.
pub(crate) fn read_query_config(
    root: &Value,
    query: &Path,
    thresholds: Vec<ThresholdSlot>,
    formulas: Vec<FormulaSlot>,
) -> Option<RetiredCloudMetricRead> {
    let filter = filter_data_path(root, query)?;
    let name = filter.field(root, "metricName");
    let metric = get_retired_cloud_metric(name)?;
    let split_by = match query
        .key("metricQueryData")
        .field(root, "groupByAttributeKeys")
    {
        Some(Value::Array(keys)) => keys.clone(),
        _ => Vec::new(),
    };
    Some(RetiredCloudMetricRead {
        metric,
        metric_variable: metric_variable(root, query),
        metric_name: name.and_then(Value::as_str).unwrap_or_default().to_string(),
        name: Slot::new(filter.clone(), "metricName"),
        attributes: filter
            .field(root, "attributes")
            .cloned()
            .unwrap_or(Value::Null),
        split_by,
        aggregation: filter.field(root, "aggegationType").cloned(),
        legend_unit: query
            .has_record(root, "metricAliasData")
            .then(|| Slot::new(query.key("metricAliasData"), "legendUnit")),
        thresholds,
        formulas,
        filter_words: Vec::new(),
    })
}

/// The formulas of formula configs (`getRetiredCloudMetricFormulas`): each one's
/// `metricFormulaData.metricFormula`, with its variable.
pub(crate) fn formulas_of(root: &Value, formula_configs: &[Path]) -> Vec<FormulaSlot> {
    formula_configs
        .iter()
        .filter(|formula| formula.has_record(root, "metricFormulaData"))
        .map(|formula| FormulaSlot {
            slot: Slot::new(formula.key("metricFormulaData"), "metricFormula"),
            alias: metric_variable(root, formula),
        })
        .collect()
}

/// Each read of a deprecated metric of stored monitor steps, with what compares with it
/// (`getMonitorReads`).
fn monitor_reads(root: &Value) -> Vec<RetiredCloudMetricRead> {
    let mut reads = Vec::new();
    for step in stored_metric_steps(root) {
        let formulas = formulas_of(root, &formula_configs(root, &step.metric_monitor));
        for (index, query) in query_configs(root, &step.metric_monitor).iter().enumerate() {
            let variable = metric_variable(root, query);
            let thresholds = comparing_filters(
                root,
                &step.criteria_instances,
                variable.as_deref(),
                index == 0,
            )
            .into_iter()
            .map(|filter| {
                let is_threshold = THRESHOLD_FILTER_TYPES
                    .contains(&string_of(filter.field(root, "filterType")).as_str());
                let unit = filter
                    .has_record(root, "metricMonitorOptions")
                    .then(|| Slot::new(filter.key("metricMonitorOptions"), "thresholdUnit"));
                ThresholdSlot {
                    slot: Slot::new(filter, "value"),
                    is_threshold,
                    unit,
                }
            })
            .collect();
            if let Some(read) = read_query_config(root, query, thresholds, formulas.clone()) {
                reads.push(read);
            }
        }
    }
    reads
}

/// Every query of stored monitor steps that reads a metric its cloud deprecates, moved to
/// what replaces it where that judges what it judged, written on the steps handed in
/// (`moveRetiredCloudMetricQueries`). A Cosmos DB query's evidence is the caller's
/// (`evidence_of`, by the query).
pub fn move_retired_cloud_metric_queries(
    monitor_steps: &mut Value,
    evidence_of: &EvidenceOf<'_>,
) -> RetiredCloudMetricOutcome {
    let reads = monitor_reads(monitor_steps);
    move_retired_cloud_metric_reads(monitor_steps, &reads, evidence_of)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) const TOPIC_ATTRIBUTES: &str = r#"{"resource.gcp.resource_type": "pubsub_topic", "resource.project_id": "shop-prod", "resource.topic_id": "orders"}"#;
    pub(crate) const COSMOS_ID: &str = "/subscriptions/3f2b8c1e-5a6d-4e7f-9a0b-1c2d3e4f5a6b/resourceGroups/rg/providers/Microsoft.DocumentDB/databaseAccounts/orders-db";
    const COSMOS_LATENCY: &str = "azure_serversidelatency_average";

    pub(crate) fn topic() -> Value {
        serde_json::from_str(TOPIC_ATTRIBUTES).unwrap_or_default()
    }

    fn cosmos_attributes() -> Value {
        json!({ "azuremonitor.resource_id": COSMOS_ID })
    }

    /// A query config as the monitor form stores one.
    #[derive(Debug, Default)]
    struct Query<'a> {
        variable: Option<&'a str>,
        metric_name: &'a str,
        attributes: Option<Value>,
        aggregation: Option<&'a str>,
        legend_unit: Option<&'a str>,
        group_by: Option<Vec<&'a str>>,
    }

    impl Query<'_> {
        fn json(&self) -> Value {
            let mut alias = json!({ "title": "Publishes" });
            if let Some(variable) = self.variable {
                alias["metricVariable"] = json!(variable);
            }
            if let Some(unit) = self.legend_unit {
                alias["legendUnit"] = json!(unit);
            }
            let mut filter = json!({
                "metricName": self.metric_name,
                "attributes": self.attributes.clone().unwrap_or_else(topic),
                "aggregateBy": {},
            });
            if let Some(aggregation) = self.aggregation {
                filter["aggegationType"] = json!(aggregation);
            }
            let mut data = json!({ "filterData": filter });
            if let Some(keys) = &self.group_by {
                data["groupByAttributeKeys"] = json!(keys);
            }
            json!({ "metricAliasData": alias, "metricQueryData": data })
        }
    }

    fn query(variable: &str, metric_name: &str) -> Value {
        Query {
            variable: Some(variable),
            metric_name,
            ..Query::default()
        }
        .json()
    }

    fn formula(alias: &str, text: &str) -> Value {
        json!({
            "metricAliasData": { "metricVariable": alias, "title": alias },
            "metricFormulaData": { "metricFormula": text },
        })
    }

    fn filter(alias: &str, filter_type: &str, value: Value) -> Value {
        json!({
            "checkOn": "Metric Value",
            "filterType": filter_type,
            "metricMonitorOptions": {
                "metricAggregationType": "Any Value",
                "metricAlias": alias,
            },
            "value": value,
        })
    }

    /// A criteria pair on an alias: fires at or above `value`, clears under it
    /// (`buildUnhealthyCriteriaInstance`, `buildHealthyCriteriaInstance`).
    fn criteria_on(alias: &str, value: Value, change: impl Fn(&mut Value)) -> Value {
        let mut unhealthy = filter(alias, "Greater Than Or Equal To", value.clone());
        let mut healthy = filter(alias, "Less Than", value);
        change(&mut unhealthy);
        change(&mut healthy);
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [
                    { "_type": "MonitorCriteriaInstance", "value": { "id": "offline", "filterCondition": "Any", "filters": [unhealthy] } },
                    { "_type": "MonitorCriteriaInstance", "value": { "id": "online", "filterCondition": "Any", "filters": [healthy] } },
                ],
            },
        })
    }

    fn criteria(alias: &str, value: f64) -> Value {
        criteria_on(alias, js_number_value(value), |_| {})
    }

    fn metric_step(queries: Vec<Value>, formulas: Vec<Value>, criteria: Value) -> Value {
        json!({
            "_type": "MonitorStep",
            "value": {
                "id": "step",
                "monitorDestination": null,
                "metricMonitor": {
                    "metricViewConfig": { "queryConfigs": queries, "formulaConfigs": formulas },
                    "rollingTime": "Past 15 Minutes",
                },
                "monitorCriteria": criteria,
            },
        })
    }

    /// Monitor steps as the database holds them.
    fn stored(steps: Vec<Value>) -> Value {
        json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": steps,
                "defaultMonitorStatusId": { "_type": "ObjectID", "value": "5a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d" },
            },
        })
    }

    fn step_of(json: &Value, index: usize) -> &Value {
        &json["value"]["monitorStepsInstanceArray"][index]["value"]
    }

    fn query_of(json: &Value, step: usize, index: usize) -> &Value {
        &step_of(json, step)["metricMonitor"]["metricViewConfig"]["queryConfigs"][index]
    }

    fn thresholds_of(json: &Value, step: usize) -> Vec<Value> {
        step_of(json, step)["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|instance| {
                instance["value"]["filters"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .map(|filter| filter["value"].clone())
            .collect()
    }

    fn no_evidence(_: &RetiredCloudMetricQuery) -> Option<CosmosLatencyEvidence> {
        None
    }

    fn move_without_evidence(json: &mut Value) -> RetiredCloudMetricOutcome {
        move_retired_cloud_metric_queries(json, &no_evidence)
    }

    #[test]
    fn the_pub_sub_publish_operations_and_cosmos_db_server_side_latency_are_retired() {
        assert_eq!(
            retired_cloud_metric_of(PUBSUB_PUBLISH_OPERATIONS_METRIC),
            Some(RetiredCloudMetric::PubSubPublishOperations)
        );
        assert_eq!(
            retired_cloud_metric_of(" PubSub.GoogleAPIs.com/Topic/Send_Message_Operation_Count "),
            Some(RetiredCloudMetric::PubSubPublishOperations)
        );
        for aggregation in ["average", "total", "maximum", "minimum", "count"] {
            assert_eq!(
                retired_cloud_metric_of(&format!("azure_serversidelatency_{aggregation}")),
                Some(RetiredCloudMetric::CosmosServerSideLatency)
            );
        }
    }

    #[test]
    fn never_their_replacements_nor_anything_named_like_them() {
        for name in [
            json!(PUBSUB_MESSAGES_PUBLISHED_METRIC),
            json!("pubsub.googleapis.com/topic/send_request_count"),
            json!("azure_serversidelatencydirect_average"),
            json!("azure_serversidelatencygateway_average"),
            json!("azure_serversidelatency"),
            json!("azure_serversidelatency_p99"),
            json!(""),
            json!(42),
        ] {
            assert_eq!(get_retired_cloud_metric(Some(&name)), None, "{name}");
        }
        assert_eq!(get_retired_cloud_metric(None), None);
    }

    #[test]
    fn what_replaces_each_by_its_stored_name() {
        assert_eq!(
            get_retired_cloud_metric_replacements(PUBSUB_PUBLISH_OPERATIONS_METRIC),
            vec![PUBSUB_MESSAGES_PUBLISHED_METRIC]
        );
        assert_eq!(
            get_retired_cloud_metric_replacements("azure_serversidelatency_maximum"),
            vec![
                "azure_serversidelatencydirect_maximum",
                "azure_serversidelatencygateway_maximum"
            ]
        );
        assert_eq!(
            get_cosmos_latency_replacement(COSMOS_LATENCY, CosmosConnectionMode::Gateway)
                .as_deref(),
            Some("azure_serversidelatencygateway_average")
        );
        assert_eq!(
            get_cosmos_latency_replacement(
                "azure_percentage_cpu_average",
                CosmosConnectionMode::Direct
            ),
            None
        );
    }

    #[test]
    fn a_query_of_each_is_found_in_stored_steps_with_its_variable_and_its_filter() {
        let json = stored(vec![
            metric_step(
                vec![
                    query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC),
                    query("b", PUBSUB_MESSAGES_PUBLISHED_METRIC),
                ],
                vec![],
                criteria("a", 5.0),
            ),
            metric_step(
                vec![Query {
                    variable: Some("c"),
                    metric_name: COSMOS_LATENCY,
                    attributes: Some(cosmos_attributes()),
                    ..Query::default()
                }
                .json()],
                vec![],
                criteria("c", 50.0),
            ),
        ]);
        assert_eq!(
            find_retired_cloud_metric_queries(&json),
            vec![
                RetiredCloudMetricQuery {
                    metric: RetiredCloudMetric::PubSubPublishOperations,
                    metric_variable: Some("a".to_string()),
                    metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
                    attributes: topic(),
                },
                RetiredCloudMetricQuery {
                    metric: RetiredCloudMetric::CosmosServerSideLatency,
                    metric_variable: Some("c".to_string()),
                    metric_name: COSMOS_LATENCY.to_string(),
                    attributes: cosmos_attributes(),
                },
            ]
        );
        // Nothing of steps that are none, or of none at all.
        assert!(find_retired_cloud_metric_queries(&json!({})).is_empty());
        assert!(find_retired_cloud_metric_queries(&Value::Null).is_empty());
        assert!(find_retired_cloud_metric_queries(
            &json!({"value": {"monitorStepsInstanceArray": [{"value": {}}, "x", null]}})
        )
        .is_empty());
    }

    #[test]
    fn a_pub_sub_monitor_reads_the_messages_published_its_thresholds_60_times_what_they_were() {
        let mut json = stored(vec![metric_step(
            vec![Query {
                variable: Some("a"),
                metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                legend_unit: Some("1/s"),
                ..Query::default()
            }
            .json()],
            vec![],
            criteria("a", 5.0),
        )]);
        assert_eq!(
            move_without_evidence(&mut json),
            RetiredCloudMetricOutcome {
                moved: vec![RetiredCloudMetricMove {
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
                            from: 5.0,
                            to: 300.0
                        },
                    ],
                    formulas: vec![],
                    connection_mode: None,
                    also_reported: None,
                }],
                kept: vec![],
            }
        );
        let moved = query_of(&json, 0, 0);
        assert_eq!(
            moved["metricQueryData"]["filterData"]["metricName"],
            PUBSUB_MESSAGES_PUBLISHED_METRIC
        );
        // Its attributes are its own still; a rate's unit is no count's.
        assert_eq!(
            moved["metricQueryData"]["filterData"]["attributes"],
            topic()
        );
        assert_eq!(moved["metricAliasData"].get("legendUnit"), None);
        assert_eq!(moved["metricAliasData"]["title"], "Publishes");
        assert_eq!(thresholds_of(&json, 0), vec![json!(300), json!(300)]);
    }

    #[test]
    fn it_keeps_the_aggregation_it_read_with() {
        for aggregation in [
            Some("Avg"),
            Some("Sum"),
            Some("Max"),
            Some("Min"),
            Some("P95"),
            None,
        ] {
            let mut json = stored(vec![metric_step(
                vec![Query {
                    variable: Some("a"),
                    metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                    aggregation,
                    ..Query::default()
                }
                .json()],
                vec![],
                criteria("a", 0.5),
            )]);
            assert_eq!(move_without_evidence(&mut json).moved.len(), 1);
            assert_eq!(
                query_of(&json, 0, 0)["metricQueryData"]["filterData"].get("aggegationType"),
                aggregation.map(|aggregation| json!(aggregation)).as_ref()
            );
            assert_eq!(thresholds_of(&json, 0), vec![json!(30), json!(30)]);
        }
    }

    #[test]
    fn a_formula_over_it_reads_it_divided_by_60_and_its_own_thresholds_stay() {
        let mut json = stored(vec![metric_step(
            vec![
                query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC),
                query("b", "pubsub.googleapis.com/topic/send_request_count"),
            ],
            vec![formula("share", "$a / $b * 100")],
            criteria("share", 90.0),
        )]);
        let outcome = move_without_evidence(&mut json);
        assert_eq!(
            outcome.moved,
            vec![RetiredCloudMetricMove {
                metric: RetiredCloudMetric::PubSubPublishOperations,
                metric_variable: Some("a".to_string()),
                from: PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
                to: PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string(),
                thresholds: vec![],
                formulas: vec![FormulaChange {
                    alias: Some("share".to_string()),
                    from: "$a / $b * 100".to_string(),
                    to: "($a / 60) / $b * 100".to_string(),
                }],
                connection_mode: None,
                also_reported: None,
            }]
        );
        assert_eq!(
            step_of(&json, 0)["metricMonitor"]["metricViewConfig"]["formulaConfigs"][0]
                ["metricFormulaData"]["metricFormula"],
            "($a / 60) / $b * 100"
        );
        assert_eq!(thresholds_of(&json, 0), vec![json!(90), json!(90)]);
        assert_eq!(
            query_of(&json, 0, 1)["metricQueryData"]["filterData"]["metricName"],
            "pubsub.googleapis.com/topic/send_request_count"
        );
    }

    #[test]
    fn a_criteria_that_names_no_metric_reads_the_first_query_and_moves_with_it() {
        let mut json = stored(vec![metric_step(
            vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC)],
            vec![],
            criteria("", 2.0),
        )]);
        move_without_evidence(&mut json);
        assert_eq!(thresholds_of(&json, 0), vec![json!(120), json!(120)]);
    }

    #[test]
    fn a_threshold_written_as_text_stays_text_and_a_per_second_unit_is_dropped() {
        let mut json = stored(vec![metric_step(
            vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC)],
            vec![],
            criteria_on("a", json!("1.5"), |filter| {
                filter["metricMonitorOptions"]["thresholdUnit"] = json!("1/s");
            }),
        )]);
        move_without_evidence(&mut json);
        let filters: Vec<Value> = step_of(&json, 0)["monitorCriteria"]["value"]
            ["monitorCriteriaInstanceArray"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|instance| instance["value"]["filters"][0].clone())
            .collect();
        for filter in filters {
            assert_eq!(filter["value"], "90");
            assert_eq!(filter["metricMonitorOptions"].get("thresholdUnit"), None);
        }
    }

    #[test]
    fn a_forecast_s_threshold_moves_too_and_an_anomaly_s_has_none_to_move() {
        let mut json = stored(vec![metric_step(
            vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC)],
            vec![],
            criteria_on("a", json!(2), |filter| {
                filter["filterType"] = if filter["filterType"] == "Greater Than Or Equal To" {
                    json!("Forecast Above")
                } else {
                    json!("Anomalously High")
                };
            }),
        )]);
        let outcome = move_without_evidence(&mut json);
        assert_eq!(
            outcome.moved[0].thresholds,
            vec![ThresholdChange {
                from: 2.0,
                to: 120.0
            }]
        );
        assert_eq!(thresholds_of(&json, 0), vec![json!(120), json!(2)]);
    }

    #[test]
    fn every_step_of_a_monitor_and_every_query_of_a_step_is_moved() {
        let mut payments = topic();
        payments["resource.topic_id"] = json!("payments");
        let mut json = stored(vec![
            metric_step(
                vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC)],
                vec![],
                criteria("a", 1.0),
            ),
            metric_step(
                vec![
                    Query {
                        variable: Some("a"),
                        metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                        attributes: Some(payments),
                        ..Query::default()
                    }
                    .json(),
                    query("b", PUBSUB_PUBLISH_OPERATIONS_METRIC),
                ],
                vec![formula("sum", "a + B")],
                criteria("sum", 10.0),
            ),
        ]);
        let outcome = move_without_evidence(&mut json);
        assert_eq!(outcome.moved.len(), 3);
        assert!(outcome.kept.is_empty());
        assert_eq!(
            step_of(&json, 1)["metricMonitor"]["metricViewConfig"]["formulaConfigs"][0]
                ["metricFormulaData"]["metricFormula"],
            "(a / 60) + (B / 60)"
        );
        assert!(find_retired_cloud_metric_queries(&json).is_empty());
    }

    #[test]
    fn moved_once_nothing_moves_again() {
        let mut json = stored(vec![metric_step(
            vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC)],
            vec![],
            criteria("a", 5.0),
        )]);
        move_without_evidence(&mut json);
        let after = json.clone();
        assert_eq!(
            move_without_evidence(&mut json),
            RetiredCloudMetricOutcome::default()
        );
        assert_eq!(json, after);
    }

    fn kept_reason_of(step: Value) -> (RetiredCloudMetricOutcome, bool) {
        let mut json = stored(vec![step]);
        let before = json.clone();
        let outcome = move_without_evidence(&mut json);
        (outcome, json == before)
    }

    #[test]
    fn a_query_stays_as_it_is_and_says_why_where_moving_it_would_change_what_it_judges() {
        let mut one_code = topic();
        one_code["response_code"] = json!("not_found");
        for (retired, reason) in [
            (
                Query {
                    variable: Some("a"),
                    metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                    attributes: Some(one_code),
                    ..Query::default()
                },
                RetiredCloudMetricKeptReason::ResponseCode,
            ),
            (
                Query {
                    variable: Some("a"),
                    metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                    group_by: Some(vec!["response_class"]),
                    ..Query::default()
                },
                RetiredCloudMetricKeptReason::ResponseCode,
            ),
            (
                Query {
                    variable: Some("a"),
                    metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC,
                    aggregation: Some("Count"),
                    ..Query::default()
                },
                RetiredCloudMetricKeptReason::PointCount,
            ),
        ] {
            let (outcome, unchanged) = kept_reason_of(metric_step(
                vec![retired.json()],
                vec![],
                criteria("a", 5.0),
            ));
            assert_eq!(
                outcome,
                RetiredCloudMetricOutcome {
                    moved: vec![],
                    kept: vec![RetiredCloudMetricKept {
                        metric: RetiredCloudMetric::PubSubPublishOperations,
                        metric_variable: Some("a".to_string()),
                        metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
                        reason,
                        replacements: vec![PUBSUB_MESSAGES_PUBLISHED_METRIC.to_string()],
                    }],
                }
            );
            assert!(unchanged);
        }

        // A threshold in a unit of its own.
        let (outcome, unchanged) = kept_reason_of(metric_step(
            vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC)],
            vec![],
            criteria_on("a", json!(5), |filter| {
                filter["metricMonitorOptions"]["thresholdUnit"] = json!("KiB");
            }),
        ));
        assert_eq!(
            outcome.kept[0].reason,
            RetiredCloudMetricKeptReason::ThresholdUnit
        );
        assert!(unchanged);

        // A formula over it that does not read as a formula.
        let (outcome, unchanged) = kept_reason_of(metric_step(
            vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC)],
            vec![formula("f", "($a * 2")],
            criteria("f", 5.0),
        ));
        assert_eq!(
            outcome.kept[0].reason,
            RetiredCloudMetricKeptReason::Formula
        );
        assert!(unchanged);
    }

    fn cosmos_step(metric_name: &str) -> Value {
        metric_step(
            vec![Query {
                variable: Some("latency"),
                metric_name,
                attributes: Some(cosmos_attributes()),
                legend_unit: Some("ms"),
                ..Query::default()
            }
            .json()],
            vec![],
            criteria("latency", 50.0),
        )
    }

    fn move_with(
        evidence: Option<CosmosLatencyEvidence>,
        metric_name: &str,
    ) -> (
        Value,
        RetiredCloudMetricOutcome,
        Vec<RetiredCloudMetricQuery>,
    ) {
        let mut json = stored(vec![cosmos_step(metric_name)]);
        let asked = std::cell::RefCell::new(Vec::new());
        let outcome = move_retired_cloud_metric_queries(&mut json, &|query| {
            asked.borrow_mut().push(query.clone());
            evidence
        });
        (json, outcome, asked.into_inner())
    }

    fn evidence(direct_points: i64, gateway_points: i64) -> Option<CosmosLatencyEvidence> {
        Some(CosmosLatencyEvidence {
            direct_points,
            gateway_points,
            is_gateway_only: false,
        })
    }

    #[test]
    fn a_cosmos_db_monitor_reads_the_direct_latency_of_an_account_whose_clients_connect_directly() {
        let (json, outcome, asked) = move_with(evidence(40_000, 0), COSMOS_LATENCY);
        assert_eq!(
            asked,
            vec![RetiredCloudMetricQuery {
                metric: RetiredCloudMetric::CosmosServerSideLatency,
                metric_variable: Some("latency".to_string()),
                metric_name: COSMOS_LATENCY.to_string(),
                attributes: cosmos_attributes(),
            }]
        );
        assert_eq!(
            outcome,
            RetiredCloudMetricOutcome {
                moved: vec![RetiredCloudMetricMove {
                    metric: RetiredCloudMetric::CosmosServerSideLatency,
                    metric_variable: Some("latency".to_string()),
                    from: COSMOS_LATENCY.to_string(),
                    to: "azure_serversidelatencydirect_average".to_string(),
                    thresholds: vec![],
                    formulas: vec![],
                    connection_mode: Some(CosmosConnectionMode::Direct),
                    also_reported: None,
                }],
                kept: vec![],
            }
        );
        let moved = query_of(&json, 0, 0);
        assert_eq!(
            moved["metricQueryData"]["filterData"]["metricName"],
            "azure_serversidelatencydirect_average"
        );
        // Milliseconds, as it was: its legend and its thresholds stay.
        assert_eq!(moved["metricAliasData"]["legendUnit"], "ms");
        assert_eq!(thresholds_of(&json, 0), vec![json!(50), json!(50)]);
    }

    #[test]
    fn a_cosmos_db_monitor_moves_to_the_latency_its_account_reports() {
        let moved = |evidence, name| move_with(evidence, name).1.moved;
        let gateway = moved(evidence(0, 900), COSMOS_LATENCY);
        assert_eq!(gateway[0].to, "azure_serversidelatencygateway_average");
        assert_eq!(
            gateway[0].connection_mode,
            Some(CosmosConnectionMode::Gateway)
        );
        // Both reported: the one with more points, the other named.
        let both = moved(evidence(300, 5_000), COSMOS_LATENCY);
        assert_eq!(both[0].to, "azure_serversidelatencygateway_average");
        assert_eq!(
            both[0].also_reported.as_deref(),
            Some("azure_serversidelatencydirect_average")
        );
        // An account of the API for MongoDB connects through the gateway alone.
        let mongo = moved(
            Some(CosmosLatencyEvidence {
                direct_points: 0,
                gateway_points: 0,
                is_gateway_only: true,
            }),
            COSMOS_LATENCY,
        );
        assert_eq!(mongo[0].to, "azure_serversidelatencygateway_average");
        assert_eq!(
            mongo[0].connection_mode,
            Some(CosmosConnectionMode::Gateway)
        );
        // The aggregation a collector stored it under is kept.
        assert_eq!(
            moved(evidence(1, 0), "azure_serversidelatency_maximum")[0].to,
            "azure_serversidelatencydirect_maximum"
        );
    }

    #[test]
    fn an_account_that_reported_neither_stays_as_it_is_and_says_what_to_read() {
        for evidence in [None, evidence(0, 0)] {
            let before = stored(vec![cosmos_step(COSMOS_LATENCY)]);
            let (json, outcome, _) = move_with(evidence, COSMOS_LATENCY);
            assert_eq!(
                outcome,
                RetiredCloudMetricOutcome {
                    moved: vec![],
                    kept: vec![RetiredCloudMetricKept {
                        metric: RetiredCloudMetric::CosmosServerSideLatency,
                        metric_variable: Some("latency".to_string()),
                        metric_name: COSMOS_LATENCY.to_string(),
                        reason: RetiredCloudMetricKeptReason::ConnectionModeUnknown,
                        replacements: vec![
                            "azure_serversidelatencydirect_average".to_string(),
                            "azure_serversidelatencygateway_average".to_string(),
                        ],
                    }],
                }
            );
            assert_eq!(json, before);
        }
    }

    #[test]
    fn a_connection_mode_is_chosen_by_what_the_account_reported() {
        assert_eq!(choose_cosmos_connection_mode(None), None);
        assert_eq!(choose_cosmos_connection_mode(evidence(0, 0).as_ref()), None);
        assert_eq!(
            choose_cosmos_connection_mode(evidence(5, 5).as_ref()),
            Some((CosmosConnectionMode::Direct, true))
        );
        assert_eq!(
            choose_cosmos_connection_mode(evidence(-1, 2).as_ref()),
            Some((CosmosConnectionMode::Gateway, false))
        );
    }

    #[test]
    fn a_threshold_is_scaled_without_the_float_s_dust() {
        assert_eq!(scale_threshold(0.1, 60.0), 6.0);
        assert_eq!(scale_threshold(0.7, 60.0), 42.0);
        assert_eq!(scale_threshold(1.15, 60.0), 69.0);
        assert_eq!(scale_threshold(-2.0, 60.0), -120.0);
        assert_eq!(scale_threshold(12.5, 60.0), 750.0);
        assert_eq!(scale_threshold(-0.0, 60.0), 0.0);
        // Twelve digits, a tie away from zero, as `toPrecision` keeps them.
        assert_eq!(to_precision_12(1_234_567_890_125.0), 1_234_567_890_130.0);
        assert_eq!(to_precision_12(-1_234_567_890_125.0), -1_234_567_890_130.0);
        assert_eq!(to_precision_12(0.333_333_333_333_333_3), 0.333_333_333_333);
        assert_eq!(to_precision_12(999_999_999_999.5), 1_000_000_000_000.0);
        assert_eq!(read_threshold(Some(&json!(" 5 "))), Some(5.0));
        assert_eq!(read_threshold(Some(&json!("0x10"))), Some(16.0));
        assert_eq!(read_threshold(Some(&json!(" "))), None);
        assert_eq!(read_threshold(Some(&json!("Infinity"))), None);
        assert_eq!(read_threshold(Some(&json!(true))), None);
        assert_eq!(read_threshold(None), None);
    }

    #[test]
    fn a_formula_s_variable_is_divided_wherever_it_is_named_however_it_is_spelled() {
        assert_eq!(
            divide_formula_variable("$a * 100", "a", 60.0).as_deref(),
            Some("($a / 60) * 100")
        );
        assert_eq!(
            divide_formula_variable("a+$A-ab", "a", 60.0).as_deref(),
            Some("(a / 60)+($A / 60)-ab")
        );
        // A number's exponent is no variable.
        assert_eq!(
            divide_formula_variable("$a * 1e3 + e", "e", 60.0).as_deref(),
            Some("$a * 1e3 + (e / 60)")
        );
        // A formula that does not name it is as it was.
        assert_eq!(
            divide_formula_variable("$b / 2", "a", 60.0).as_deref(),
            Some("$b / 2")
        );
        // One the evaluator cannot read is not guessed at.
        assert_eq!(divide_formula_variable("$a +", "a", 60.0), None);
        assert_eq!(divide_formula_variable("", "a", 60.0), None);
    }

    #[test]
    fn a_per_second_unit_and_a_response_label_are_read_as_node_reads_them() {
        for unit in ["/s", "1/s", "msgs / sec", "Req/Second", "x/ S"] {
            assert!(is_per_second_unit(unit), "{unit}");
        }
        for unit in ["s", "/secs", "ms", "KiB", "1", "/ss"] {
            assert!(!is_per_second_unit(unit), "{unit}");
        }
        assert!(names_label("@response_code:success", "response_code"));
        assert!(names_label("-@Response_Class:error", "response_class"));
        assert!(names_label("response_code", "response_code"));
        assert!(!names_label("@topic:response_codes_v2", "response_code"));
        assert!(!names_label("@metric.response_code:x", "response_code"));
        assert!(!names_label("xresponse_code", "response_code"));
    }
}
