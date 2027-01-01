//! Azure Monitor's diagnostic records, as OTLP metrics and logs (Node's
//! `Telemetry/Utils/AzureEventHubs/AzureDiagnosticRecords.ts`, #14928).
//!
//! A diagnostic setting writes each event of its event hub as one JSON document of records -
//! platform metrics and resource logs alike:
//!
//! ```text
//! { "records": [
//!     { "count": 1, "total": 12.5, "minimum": 12.5, "maximum": 12.5, "average": 12.5,
//!       "resourceId": "/SUBSCRIPTIONS/<SUB>/RESOURCEGROUPS/<RG>/PROVIDERS/MICROSOFT.COMPUTE/VIRTUALMACHINES/WEB-01",
//!       "time": "2026-11-06T09:59:00.0000000Z", "metricName": "Percentage CPU", "timeGrain": "PT1M" },
//!     { "time": "...", "resourceId": "...", "category": "AuditEvent", "operationName": "VaultGet",
//!       "resultType": "Success", "level": "Informational", "location": "westeurope",
//!       "properties": { ... } } ] }
//! ```
//!
//! A record with a metric name is a minute of a platform metric; any other is a resource log.
//!
//! **Metrics** are written as the connection's read writes them, so a streamed metric and a read
//! one are one series: only the key metrics its reads read each type with
//! ([`AzureStreamMetricDefinition`]), only those they read a minute at a time, and only those a
//! stream writes in place of the read ([`is_azure_streamed_key_metric`]) - each as a gauge named
//! `azure_<metric>_<the read's aggregation>` of that aggregation's value, on the read's own
//! datapoint attributes. A resource the connection's reads do not hold yet is left to the next
//! read.
//!
//! **Logs** are one OTLP resource per resource and one record per log: the connection's
//! telemetry service and id, the subscription, the region, and the resource's id as its Logs tab
//! filters on (`cloud.resource_id`) when the reads hold it. Each record keeps its time, its
//! severity from its level, a message for its body, and its category, operation, result,
//! correlation and caller, and its properties' plain values. A record Security Events reads -
//! the Activity Log's and Microsoft Entra ID's categories, and a resource's own audit log (a key
//! vault's, a storage service's, Azure SQL's) - keeps the record itself as its body, so "Your
//! logs" reads it as a security event exactly as it reads a raw pipeline's. A storage account's
//! logs are its services': they are filed under the account, which is what the reads hold.
//!
//! No regular expression reads a record; every value kept is bounded.

use super::kafka_protocol::KafkaRecord;
use crate::cloud_reads::payload::{
    connection_resource_attributes, string_attribute, OtlpAttribute,
};
use crate::cloud_reads::streamed::OwnReads;
use ou_telemetry::discovery::cloud_monitored::{canonical_cloud_resource_type, AzureResourceId};
use serde_json::value::RawValue;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// The scope a stream's metrics and logs are written under.
pub const AZURE_STREAM_SCOPE_NAME: &str = "oneuptime-azure-event-hubs";
/// A log's category.
pub const AZURE_CATEGORY_ATTRIBUTE: &str = "azure.category";
/// A log's operation.
pub const AZURE_OPERATION_ATTRIBUTE: &str = "azure.operation.name";
/// How it went.
pub const AZURE_RESULT_TYPE_ATTRIBUTE: &str = "azure.result.type";
/// Its result's signature.
pub const AZURE_RESULT_SIGNATURE_ATTRIBUTE: &str = "azure.result.signature";
/// Its correlation id.
pub const AZURE_CORRELATION_ATTRIBUTE: &str = "azure.correlation.id";
/// How long it took.
pub const AZURE_DURATION_ATTRIBUTE: &str = "azure.duration_ms";
/// The resource the log is of.
pub const AZURE_RESOURCE_ID_ATTRIBUTE: &str = "azure.resource.id";
/// Its properties' plain values, each under this and its name.
pub const AZURE_PROPERTIES_PREFIX: &str = "azure.properties.";
/// The resource a log's Logs tab filters on (`CLOUD_RESOURCE_ID_ATTRIBUTE`).
pub const CLOUD_RESOURCE_ID_ATTRIBUTE: &str = "cloud.resource_id";
/// The time grain a stream writes: a coarser one is the read's (`AZURE_STREAMED_TIME_GRAIN`).
pub const STREAMED_TIME_GRAIN: &str = "PT1M";

const MAX_VALUE_LENGTH: usize = 1024;
const MAX_BODY_LENGTH: usize = 64 * 1024;
const MAX_PROPERTIES: usize = 50;
/// The most records one event's document is read for.
const MAX_RECORDS_PER_EVENT: usize = 10_000;
/// The longest line Security Events reads (`MAX_JSON_LINE_LENGTH`).
const MAX_JSON_LINE_LENGTH: usize = ou_security::log_parsers::log_line::MAX_JSON_LINE_LENGTH;

/// Which key metrics of each type a stream writes in place of the read, lowercase
/// (`isAzureStreamedKeyMetric`; written by `Scripts/RustCodegen/GenerateCloudReadCatalog.js`).
static STREAMED_METRICS: LazyLock<HashMap<String, HashSet<String>>> = LazyLock::new(|| {
    #[derive(serde::Deserialize)]
    struct Entry {
        #[serde(rename = "type")]
        resource_type: String,
        streamed: Vec<String>,
    }
    let entries: Vec<Entry> = serde_json::from_str(include_str!("azure_streamed_metrics.json"))
        .unwrap_or_else(|error| {
            tracing::error!(%error, "The Azure streamed metrics catalog could not be read.");
            Vec::new()
        });
    entries
        .into_iter()
        .map(|entry| {
            (
                entry.resource_type.to_lowercase(),
                entry
                    .streamed
                    .into_iter()
                    .map(|name| name.to_lowercase())
                    .collect(),
            )
        })
        .collect()
});

/// Whether a stream writes this key metric of the type in place of the read
/// (`isAzureStreamedKeyMetric`): one a diagnostic setting exports, of a type the read does not
/// split by a dimension, and not one the read splits alone.
pub fn is_azure_streamed_key_metric(resource_type: &str, metric_name: &str) -> bool {
    STREAMED_METRICS
        .get(&resource_type.trim().to_lowercase())
        .is_some_and(|metrics| metrics.contains(&metric_name.trim().to_lowercase()))
}

/// A metric's name as stored: `azure_<name, spaces as underscores>_<aggregation>`, lowercase
/// (`getAzureStoredMetricName`).
pub fn azure_stored_metric_name(metric_name: &str, aggregation: &str) -> String {
    format!("azure_{}_{aggregation}", metric_name.replace(' ', "_")).to_lowercase()
}

/// A resource of the connection, as its reads wrote it (`AzureStreamResource`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AzureStreamResource {
    /// The ARM id as the reads' metrics carry it (`azuremonitor.resource_id`).
    pub resource_id: String,
    /// The Cloud Resource's `providerResourceId`: what its Logs page filters on.
    pub provider_resource_id: String,
    /// Its name.
    pub name: String,
    /// Its type.
    pub resource_type: String,
    /// Its resource group.
    pub resource_group: String,
    /// Its region, lowercase.
    pub region: String,
    /// Its subscription, lowercase.
    pub subscription_id: String,
}

/// A key metric as the connection's reads read it (`AzureStreamMetricDefinition`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AzureStreamMetricDefinition {
    /// Azure Monitor's name.
    pub name: String,
    /// The aggregation it is read with.
    pub aggregation: String,
    /// Its unit.
    pub unit: String,
    /// The grain it is read at, uppercase.
    pub grain: String,
}

/// What a fetch's events are decoded against (`AzureStreamContext`).
#[derive(Debug, Clone, Default)]
pub struct AzureStreamContext {
    /// The connection's telemetry service.
    pub service_name: String,
    /// The connection.
    pub connection_id: String,
    /// Lowercase ARM id -> the resource.
    pub resources: HashMap<String, AzureStreamResource>,
    /// Lowercase type -> lowercase metric name -> how the reads read it.
    pub definitions: HashMap<String, HashMap<String, AzureStreamMetricDefinition>>,
    /// When the reads write a region's metrics themselves.
    pub own_reads: OwnReads,
}

/// Where a delivery's events came from (`CloudStreamSighting`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamSighting {
    /// The subscription.
    pub account_id: String,
    /// The region.
    pub region: String,
    /// The resource types whose metrics came.
    pub namespaces: Option<Vec<String>>,
    /// The log categories that came.
    pub log_groups: Option<Vec<String>>,
}

/// One OTLP resource and how many datapoints or log records it holds (`DeliveredResource`).
#[derive(Debug, Clone, PartialEq)]
pub struct DeliveredResource {
    /// A `resourceMetrics` or `resourceLogs` entry.
    pub resource: Value,
    /// Its datapoints or records.
    pub count: usize,
}

/// One fetch's events, decoded (`AzureDiagnosticDecoded`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AzureDiagnosticDecoded {
    /// The metrics, one resource per subscription.
    pub resource_metrics: Vec<DeliveredResource>,
    /// The logs, one resource per Azure resource.
    pub resource_logs: Vec<DeliveredResource>,
    /// Datapoints written.
    pub datapoints: usize,
    /// Log records written.
    pub log_records: usize,
    /// Events that held no document of records, or records of neither kind.
    pub unrecognized: usize,
    /// Metric minutes left to the connection's read.
    pub left_to_read: usize,
    /// Where they came from.
    pub sightings: Vec<StreamSighting>,
}

/// Keys in the order they were first seen, each with its value.
struct Ordered<V> {
    index: HashMap<String, usize>,
    items: Vec<(String, V)>,
}

impl<V> Ordered<V> {
    fn new() -> Self {
        Self {
            index: HashMap::new(),
            items: Vec::new(),
        }
    }

    fn get_or_insert_with(&mut self, key: &str, make: impl FnOnce() -> V) -> &mut V {
        let at = match self.index.get(key) {
            Some(at) => *at,
            None => {
                self.items.push((key.to_string(), make()));
                let at = self.items.len() - 1;
                self.index.insert(key.to_string(), at);
                at
            }
        };
        &mut self.items[at].1
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.index.get(key).map(|at| &self.items[*at].1)
    }
}

/// A record's field by its name in any case: Azure writes "level" and "Level".
fn field<'a>(record: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    if let Some(value) = record.get(name) {
        return Some(value);
    }
    let lower = name.to_lowercase();
    record
        .iter()
        .find(|(key, _)| key.to_lowercase() == lower)
        .map(|(_, value)| value)
}

fn take_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn read_text(value: Option<&Value>, max: usize) -> String {
    match value {
        Some(Value::String(text)) => take_chars(text.trim(), max),
        _ => String::new(),
    }
}

fn read_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|value| value.is_finite()),
        Some(Value::String(text)) if !text.trim().is_empty() => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite()),
        _ => None,
    }
}

/// An ISO time, as epoch milliseconds.
fn read_time_ms(value: Option<&Value>) -> Option<i64> {
    let Some(Value::String(text)) = value else {
        return None;
    };
    if text.chars().count() > 64 {
        return None;
    }
    let ms = ou_security::log_parsers::js::js_date_parse(text)?.timestamp_millis();
    (ms > 0).then_some(ms)
}

fn to_unix_nano(milliseconds: i64) -> String {
    format!("{milliseconds}000000")
}

/// A metric record's value for the aggregation the read reads it with - none when the minute
/// holds none (`readAggregationValue`).
pub fn read_aggregation_value(record: &Map<String, Value>, aggregation: &str) -> Option<f64> {
    let count = read_number(field(record, "count"));
    match aggregation.to_lowercase().as_str() {
        "average" => read_number(field(record, "average")).or_else(|| {
            let total = read_number(field(record, "total"))?;
            count
                .filter(|count| *count > 0.0)
                .map(|count| total / count)
        }),
        "total" => read_number(field(record, "total")),
        "count" => count,
        "maximum" => read_number(field(record, "maximum")),
        "minimum" => read_number(field(record, "minimum")),
        _ => None,
    }
}

/// What a log's level says, in OpenTelemetry's numbers and OneUptime's words
/// (`AZURE_LOG_LEVELS`).
pub fn azure_log_level(level: &str) -> Option<(i64, &'static str)> {
    match level {
        "verbose" | "debug" => Some((5, "DEBUG")),
        "informational" | "information" | "info" => Some((9, "INFO")),
        "warning" | "warn" => Some((13, "WARN")),
        "error" => Some((17, "ERROR")),
        "critical" => Some((21, "FATAL")),
        _ => None,
    }
}

/// The fields a log states its message in, tried in order.
const MESSAGE_FIELDS: [&str; 5] = ["message", "msg", "log", "resultDescription", "description"];

/// What a log says, for its body: the message it states, in its properties or on itself - else
/// its operation and how it went, else its properties whole (`readAzureLogBody`).
pub fn read_azure_log_body(record: &Map<String, Value>) -> String {
    let properties = field(record, "properties").and_then(Value::as_object);
    for name in MESSAGE_FIELDS {
        for holder in [properties, Some(record)].into_iter().flatten() {
            if let Some(Value::String(value)) = field(holder, name) {
                if !value.trim().is_empty() {
                    return take_chars(value, MAX_BODY_LENGTH);
                }
            }
        }
    }
    let operation = read_text(field(record, "operationName"), MAX_VALUE_LENGTH);
    let result = read_text(field(record, "resultType"), MAX_VALUE_LENGTH);
    let signature = read_text(field(record, "resultSignature"), MAX_VALUE_LENGTH);
    if !operation.is_empty() {
        let result = if result.is_empty() {
            String::new()
        } else {
            format!(": {result}")
        };
        let signature = if signature.is_empty() {
            String::new()
        } else {
            format!(" ({signature})")
        };
        return format!("{operation}{result}{signature}");
    }
    properties
        .and_then(|properties| serde_json::to_string(properties).ok())
        .map(|text| take_chars(&text, MAX_BODY_LENGTH))
        .unwrap_or_default()
}

/// What a record Security Events reads is kept as, for its body (`readAzureSecurityRecordBody`):
/// the record itself, as it came - on one line - or the one-line body every other log gets when
/// it is too long for the reader.
fn read_azure_security_record_body(raw: &str, record: &Map<String, Value>) -> String {
    let json = if raw.contains(['\n', '\r']) {
        serde_json::to_string(record).unwrap_or_default()
    } else {
        raw.trim().to_string()
    };
    if !json.is_empty() && json.len() <= MAX_JSON_LINE_LENGTH {
        json
    } else {
        read_azure_log_body(record)
    }
}

const STORAGE_SERVICES: [&str; 4] = [
    "blobservices",
    "fileservices",
    "queueservices",
    "tableservices",
];
const STORAGE_ACCOUNTS_MARKER: &str = "/providers/microsoft.storage/storageaccounts/";

/// The resource a log is filed under: a storage service's
/// (`.../storageAccounts/<account>/blobServices/default`) is its account's; any other's is its
/// own (`getAzureLogOwnerResourceId`).
pub fn azure_log_owner_resource_id(resource_id: &str) -> String {
    let lower = resource_id.to_ascii_lowercase();
    let Some(at) = lower.find(STORAGE_ACCOUNTS_MARKER) else {
        return resource_id.to_string();
    };
    let after = at + STORAGE_ACCOUNTS_MARKER.len();
    let Some(name_end) = lower[after..].find('/').map(|end| after + end) else {
        return resource_id.to_string();
    };
    let rest: Vec<&str> = lower[name_end + 1..]
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if rest.len() == 2 && STORAGE_SERVICES.contains(&rest[0]) && rest[1] == "default" {
        resource_id[..name_end].to_string()
    } else {
        resource_id.to_string()
    }
}

/// `"/subscriptions/{id}/..."` -> the subscription id, else "" (`subscriptionOf`).
fn subscription_of(resource_id: &str) -> String {
    let lower = resource_id.to_ascii_lowercase();
    let marker = "/subscriptions/";
    let Some(at) = lower.find(marker) else {
        return String::new();
    };
    let rest = &resource_id[at + marker.len()..];
    rest[..rest.find('/').unwrap_or(rest.len())].to_string()
}

/// The Activity Log's categories and Microsoft Entra ID's that Security Events reads
/// (`isAzureSecurityRecordCategory`).
fn is_azure_security_record_category(category: &str) -> bool {
    matches!(
        category.trim().to_lowercase().as_str(),
        "administrative"
            | "security"
            | "policy"
            | "signinlogs"
            | "auditlogs"
            | "userriskevents"
            | "riskyusers"
            | "noninteractiveusersigninlogs"
            | "serviceprincipalsigninlogs"
    )
}

/// A field as the resource log parser reads text: any plain value, trimmed.
fn plain_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

/// Whether a record is a resource's own audit log Security Events reads: a key vault's
/// AuditEvent, a storage service's request, Azure SQL auditing's (`isAzureResourceLogRecord`).
fn is_azure_resource_log_record(record: &Map<String, Value>) -> bool {
    match plain_text(field(record, "category"))
        .to_lowercase()
        .as_str()
    {
        "auditevent" => ou_security::log_parsers::helpers::get_azure_resource_id_key(&plain_text(
            field(record, "resourceId"),
        ))
        .is_some_and(|key| key.contains("/providers/microsoft.keyvault/vaults/")),
        "storageread" | "storagewrite" | "storagedelete" | "sqlsecurityauditevents" => true,
        _ => false,
    }
}

fn scalar_attribute(key: &str, value: &Value) -> Option<OtlpAttribute> {
    let value = match value {
        Value::String(text) if !text.is_empty() => {
            json!({ "stringValue": take_chars(text, MAX_VALUE_LENGTH) })
        }
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                json!({ "intValue": int.to_string() })
            } else if let Some(int) = number.as_u64() {
                json!({ "intValue": int.to_string() })
            } else {
                let float = number.as_f64().filter(|float| float.is_finite())?;
                if float.fract() == 0.0 && float.abs() < 1e21 {
                    json!({ "intValue": format!("{float}") })
                } else {
                    json!({ "doubleValue": float })
                }
            }
        }
        Value::Bool(flag) => json!({ "boolValue": flag }),
        _ => return None,
    };
    Some(OtlpAttribute {
        key: key.to_string(),
        value,
    })
}

/// A location as Resource Manager writes it: "West Europe" -> westeurope.
fn read_region(value: Option<&Value>) -> String {
    read_text(value, 64).to_lowercase().replace(' ', "")
}

fn attributes_json(attributes: &[OtlpAttribute]) -> Value {
    Value::Array(attributes.iter().map(OtlpAttribute::to_json).collect())
}

struct MetricSeries {
    unit: String,
    data_points: Vec<Value>,
}

struct LogGroup {
    attributes: Vec<OtlpAttribute>,
    records: Vec<Value>,
}

struct Place {
    subscription_id: String,
    region: String,
    seen: Vec<String>,
}

/// The records of one event's document, each as it came and as read; none when the event holds
/// no document of records.
fn records_of(value: &[u8]) -> Option<Vec<(String, Value)>> {
    let text = String::from_utf8_lossy(value);
    let document: HashMap<String, &RawValue> = serde_json::borrowed_from_str(&text).ok()?;
    let records = document.get("records")?.get();
    let records: Vec<&RawValue> = serde_json::borrowed_from_str(records).ok()?;
    Some(
        records
            .into_iter()
            .take(MAX_RECORDS_PER_EVENT)
            .map(|raw| {
                let parsed = serde_json::from_str::<Value>(raw.get()).unwrap_or(Value::Null);
                (raw.get().to_string(), parsed)
            })
            .collect(),
    )
}

struct DiagnosticAccumulator<'a> {
    context: &'a AzureStreamContext,
    namespace_region: &'a str,
    observed: String,
    decoded: AzureDiagnosticDecoded,
    // Subscription -> metric name -> its datapoints, as the read groups them.
    metric_groups: Ordered<Ordered<MetricSeries>>,
    // Resource id -> its log resource.
    log_groups: Ordered<LogGroup>,
    metric_places: Ordered<Place>,
    log_places: Ordered<Place>,
}

impl DiagnosticAccumulator<'_> {
    fn decode_metric_record(
        &mut self,
        record: &Map<String, Value>,
        parsed: Option<&AzureResourceId>,
        known: Option<&AzureStreamResource>,
        resource_type: &str,
        subscription_id: &str,
        metric_name: &str,
    ) {
        // A metric is always a resource's: a security record is a log.
        let Some(parsed) = parsed else {
            self.decoded.unrecognized += 1;
            return;
        };
        let definition = self
            .context
            .definitions
            .get(&resource_type.to_lowercase())
            .and_then(|metrics| metrics.get(&metric_name.to_lowercase()));
        let time_ms = read_time_ms(field(record, "time"));
        let grain = read_text(field(record, "timeGrain"), MAX_VALUE_LENGTH).to_uppercase();
        // Not a key metric, not read a minute at a time, one the read keeps writing
        // while it streams, or a resource the reads do not hold yet.
        let (Some(definition), Some(known), Some(time_ms)) = (definition, known, time_ms) else {
            self.decoded.left_to_read += 1;
            return;
        };
        if definition.grain != STREAMED_TIME_GRAIN
            || (!grain.is_empty() && grain != STREAMED_TIME_GRAIN)
            || !is_azure_streamed_key_metric(resource_type, &definition.name)
        {
            self.decoded.left_to_read += 1;
            return;
        }
        let Some(value) = read_aggregation_value(record, &definition.aggregation) else {
            return;
        };
        let name = azure_stored_metric_name(&definition.name, &definition.aggregation);
        let shown_type = if known.resource_type.is_empty() {
            resource_type.to_string()
        } else {
            known.resource_type.clone()
        };
        // The resource's own region, as the read writes it on each datapoint.
        let place = self.metric_places.get_or_insert_with(
            &format!("{subscription_id}|{}", known.region),
            || Place {
                subscription_id: subscription_id.to_string(),
                region: known.region.clone(),
                seen: Vec::new(),
            },
        );
        if !place.seen.contains(&shown_type) {
            place.seen.push(shown_type.clone());
        }
        if self.context.own_reads.has(&known.region, time_ms) {
            self.decoded.left_to_read += 1;
            return;
        }
        let mut attributes = vec![
            string_attribute("azuremonitor.resource_id", &known.resource_id),
            string_attribute("name", &known.name),
            string_attribute("type", &shown_type),
            string_attribute(
                "resource_group",
                if known.resource_group.is_empty() {
                    &parsed.resource_group
                } else {
                    &known.resource_group
                },
            ),
        ];
        if !known.region.is_empty() {
            attributes.push(string_attribute("location", &known.region));
        }
        attributes.push(string_attribute("timegrain", STREAMED_TIME_GRAIN));
        self.metric_groups
            .get_or_insert_with(subscription_id, Ordered::new)
            .get_or_insert_with(&name, || MetricSeries {
                unit: definition.unit.clone(),
                data_points: Vec::new(),
            })
            .data_points
            .push(json!({
                "startTimeUnixNano": to_unix_nano(time_ms),
                "timeUnixNano": to_unix_nano(time_ms),
                "asDouble": value,
                "attributes": attributes_json(&attributes),
            }));
        self.decoded.datapoints += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_log_record(
        &mut self,
        raw: &str,
        record: &Map<String, Value>,
        resource_id: &str,
        exact: Option<&AzureStreamResource>,
        known: Option<&AzureStreamResource>,
        subscription_id: &str,
        keeps_record_whole: bool,
    ) {
        let category = read_text(field(record, "category"), 256);
        let time_ms = read_time_ms(field(record, "time"))
            .or_else(|| read_time_ms(field(record, "timeStamp")))
            .or_else(|| read_time_ms(field(record, "TimeGenerated")));
        let region = known
            .map(|known| known.region.clone())
            .filter(|region| !region.is_empty())
            .or_else(|| Some(read_region(field(record, "location"))).filter(|r| !r.is_empty()))
            .unwrap_or_else(|| self.namespace_region.to_string());
        let group = self
            .log_groups
            .get_or_insert_with(&resource_id.to_lowercase(), || {
                let mut attributes = connection_resource_attributes(
                    &self.context.service_name,
                    &self.context.connection_id,
                    "azure",
                );
                // The tenant's own records (Entra ID's) are in no subscription.
                if !subscription_id.is_empty() {
                    attributes.push(string_attribute("cloud.account.id", subscription_id));
                }
                if !region.is_empty() {
                    attributes.push(string_attribute("cloud.region", &region));
                }
                // The resource the log is of: a storage service's own, not its account's.
                let own = exact
                    .map(|exact| exact.resource_id.as_str())
                    .filter(|id| !id.is_empty())
                    .unwrap_or(resource_id);
                if !own.is_empty() {
                    attributes.push(string_attribute(AZURE_RESOURCE_ID_ATTRIBUTE, own));
                }
                if let Some(known) = known {
                    attributes.push(string_attribute(
                        CLOUD_RESOURCE_ID_ATTRIBUTE,
                        &known.provider_resource_id,
                    ));
                }
                LogGroup {
                    attributes,
                    records: Vec::new(),
                }
            });
        let level = read_text(field(record, "level"), 32).to_lowercase();
        let properties = field(record, "properties").and_then(Value::as_object);
        let property_level = properties
            .map(|properties| read_text(field(properties, "level"), 32).to_lowercase())
            .unwrap_or_default();
        // The log's own level, where its properties say it (a function's), else the
        // record's.
        let severity = azure_log_level(&property_level).or_else(|| azure_log_level(&level));
        let mut attributes: Vec<OtlpAttribute> = Vec::new();
        let mut add = |key: &str, value: Option<&Value>| {
            if let Some(attribute) = value.and_then(|value| scalar_attribute(key, value)) {
                attributes.push(attribute);
            }
        };
        add(
            AZURE_CATEGORY_ATTRIBUTE,
            Some(&Value::String(category.clone())),
        );
        add(AZURE_OPERATION_ATTRIBUTE, field(record, "operationName"));
        add(AZURE_RESULT_TYPE_ATTRIBUTE, field(record, "resultType"));
        add(
            AZURE_RESULT_SIGNATURE_ATTRIBUTE,
            field(record, "resultSignature"),
        );
        add(AZURE_CORRELATION_ATTRIBUTE, field(record, "correlationId"));
        add("client.address", field(record, "callerIpAddress"));
        let duration = read_number(field(record, "durationMs")).map(Value::from);
        add(AZURE_DURATION_ATTRIBUTE, duration.as_ref());
        if let Some(properties) = properties {
            for (key, value) in properties.iter().take(MAX_PROPERTIES) {
                if key != "__proto__" {
                    add(&format!("{AZURE_PROPERTIES_PREFIX}{key}"), Some(value));
                }
            }
        }
        let body = if keeps_record_whole {
            read_azure_security_record_body(raw, record)
        } else {
            read_azure_log_body(record)
        };
        group.records.push(json!({
            "timeUnixNano": time_ms.map_or_else(|| self.observed.clone(), to_unix_nano),
            "observedTimeUnixNano": self.observed,
            "severityNumber": severity.map_or(0, |(number, _)| number),
            "severityText": severity.map_or("", |(_, text)| text),
            "body": { "stringValue": body },
            "attributes": attributes_json(&attributes),
        }));
        self.decoded.log_records += 1;
        // A sighting is a subscription's: the tenant's own records are seen in none.
        if subscription_id.is_empty() {
            return;
        }
        let place =
            self.log_places
                .get_or_insert_with(&format!("{subscription_id}|{region}"), || Place {
                    subscription_id: subscription_id.to_string(),
                    region: region.clone(),
                    seen: Vec::new(),
                });
        if !category.is_empty() && !place.seen.contains(&category) {
            place.seen.push(category);
        }
    }

    fn finish(mut self) -> AzureDiagnosticDecoded {
        for (subscription_id, by_name) in &self.metric_groups.items {
            let mut count = 0;
            let metrics: Vec<Value> = by_name
                .items
                .iter()
                .map(|(name, series)| {
                    count += series.data_points.len();
                    json!({
                        "name": name,
                        "unit": series.unit,
                        "gauge": { "dataPoints": series.data_points },
                    })
                })
                .collect();
            let mut attributes = connection_resource_attributes(
                &self.context.service_name,
                &self.context.connection_id,
                "azure",
            );
            attributes.push(string_attribute(
                "azuremonitor.subscription_id",
                subscription_id,
            ));
            self.decoded.resource_metrics.push(DeliveredResource {
                resource: json!({
                    "resource": { "attributes": attributes_json(&attributes) },
                    "scopeMetrics": [{
                        "scope": { "name": AZURE_STREAM_SCOPE_NAME },
                        "metrics": metrics,
                    }],
                }),
                count,
            });
        }
        for (_, group) in self.log_groups.items {
            let count = group.records.len();
            let attributes = attributes_json(&group.attributes);
            // The records move, as they are most of what a portion takes: `json!` would copy them.
            let logs = Value::from_iter([
                ("scope", json!({ "name": AZURE_STREAM_SCOPE_NAME })),
                ("logRecords", Value::Array(group.records)),
            ]);
            let resource = Value::from_iter([
                ("resource", json!({ "attributes": attributes })),
                ("scopeLogs", Value::Array(vec![logs])),
            ]);
            self.decoded
                .resource_logs
                .push(DeliveredResource { resource, count });
        }

        let mut sightings: Ordered<StreamSighting> = Ordered::new();
        for (key, place) in &self.metric_places.items {
            let sighting = sightings.get_or_insert_with(key, StreamSighting::default);
            *sighting = StreamSighting {
                account_id: place.subscription_id.clone(),
                region: place.region.clone(),
                namespaces: Some(place.seen.clone()),
                log_groups: None,
            };
        }
        for (key, place) in &self.log_places.items {
            let namespaces = sightings
                .get(key)
                .and_then(|existing| existing.namespaces.clone());
            let sighting = sightings.get_or_insert_with(key, StreamSighting::default);
            *sighting = StreamSighting {
                account_id: place.subscription_id.clone(),
                region: place.region.clone(),
                namespaces,
                log_groups: Some(place.seen.clone()),
            };
        }
        self.decoded.sightings = sightings
            .items
            .into_iter()
            .map(|(_, sighting)| sighting)
            .collect();
        self.decoded
    }
}

/// One fetch's events as OTLP, and where they came from (`decodeAzureDiagnosticEvents`). A
/// record that is neither kind, or names no resource, is counted and left out.
pub fn decode_azure_diagnostic_events(
    records: &[KafkaRecord],
    context: &AzureStreamContext,
    namespace_region: &str,
    observed_at_ms: i64,
) -> AzureDiagnosticDecoded {
    let mut acc = DiagnosticAccumulator {
        context,
        namespace_region,
        observed: to_unix_nano(observed_at_ms),
        decoded: AzureDiagnosticDecoded::default(),
        metric_groups: Ordered::new(),
        log_groups: Ordered::new(),
        metric_places: Ordered::new(),
        log_places: Ordered::new(),
    };

    for kafka_record in records {
        let Some(document) = kafka_record.value.as_deref().and_then(records_of) else {
            acc.decoded.unrecognized += 1;
            continue;
        };
        for (raw, value) in document {
            let Some(record) = value.as_object() else {
                acc.decoded.unrecognized += 1;
                continue;
            };
            let resource_id = read_text(field(record, "resourceId"), MAX_VALUE_LENGTH);
            let parsed = if resource_id.is_empty() {
                None
            } else {
                AzureResourceId::parse(&resource_id)
            };
            let metric_name = read_text(field(record, "metricName"), MAX_VALUE_LENGTH);
            // A record Security Events reads is kept whatever it is about: a resource, and also
            // a resource group, a subscription or the tenant (a resource group deleted, a
            // sign-in).
            let is_security_record = metric_name.is_empty()
                && is_azure_security_record_category(&read_text(field(record, "category"), 256));
            let keeps_record_whole = is_security_record
                || (metric_name.is_empty() && is_azure_resource_log_record(record));
            if parsed.is_none() && !is_security_record {
                acc.decoded.unrecognized += 1;
                continue;
            }
            let exact = context.resources.get(&resource_id.to_lowercase());
            // A storage service's logs are filed under its account.
            let known = exact.or_else(|| {
                if metric_name.is_empty() {
                    context
                        .resources
                        .get(&azure_log_owner_resource_id(&resource_id).to_lowercase())
                } else {
                    None
                }
            });
            let resource_type = known
                .map(|known| known.resource_type.clone())
                .filter(|resource_type| !resource_type.is_empty())
                .or_else(|| {
                    parsed
                        .as_ref()
                        .map(|parsed| canonical_cloud_resource_type("azure", &parsed.resource_type))
                })
                .unwrap_or_default();
            let subscription_id = known
                .map(|known| known.subscription_id.clone())
                .filter(|id| !id.is_empty())
                .or_else(|| {
                    parsed
                        .as_ref()
                        .map(|parsed| parsed.subscription_id.clone())
                        .filter(|id| !id.is_empty())
                })
                .unwrap_or_else(|| subscription_of(&resource_id))
                .to_lowercase();

            if !metric_name.is_empty() {
                acc.decode_metric_record(
                    record,
                    parsed.as_ref(),
                    known,
                    &resource_type,
                    &subscription_id,
                    &metric_name,
                );
            } else {
                acc.decode_log_record(
                    &raw,
                    record,
                    &resource_id,
                    exact,
                    known,
                    &subscription_id,
                    keeps_record_whole,
                );
            }
        }
    }

    acc.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VM: &str = "/subscriptions/aaaaaaaa-1111-2222-3333-444444444444/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01";
    const VAULT: &str = "/SUBSCRIPTIONS/AAAAAAAA-1111-2222-3333-444444444444/RESOURCEGROUPS/SEC/PROVIDERS/MICROSOFT.KEYVAULT/VAULTS/KV-PAYMENTS";
    const ACCOUNT: &str = "/subscriptions/aaaaaaaa-1111-2222-3333-444444444444/resourceGroups/data/providers/Microsoft.Storage/storageAccounts/logs01";

    fn event(document: Value) -> KafkaRecord {
        KafkaRecord {
            offset: 0,
            timestamp_ms: 0,
            value: Some(document.to_string().into_bytes()),
        }
    }

    fn context() -> AzureStreamContext {
        let vm = AzureStreamResource {
            resource_id: VM.to_string(),
            provider_resource_id: VM.to_string(),
            name: "web-01".to_string(),
            resource_type: "Microsoft.Compute/virtualMachines".to_string(),
            resource_group: "web".to_string(),
            region: "westeurope".to_string(),
            subscription_id: "aaaaaaaa-1111-2222-3333-444444444444".to_string(),
        };
        let account = AzureStreamResource {
            resource_id: ACCOUNT.to_string(),
            provider_resource_id: ACCOUNT.to_string(),
            name: "logs01".to_string(),
            resource_type: "Microsoft.Storage/storageAccounts".to_string(),
            resource_group: "data".to_string(),
            region: "northeurope".to_string(),
            subscription_id: "aaaaaaaa-1111-2222-3333-444444444444".to_string(),
        };
        let cpu = AzureStreamMetricDefinition {
            name: "Percentage CPU".to_string(),
            aggregation: "Average".to_string(),
            unit: "Percent".to_string(),
            grain: "PT1M".to_string(),
        };
        AzureStreamContext {
            service_name: "Azure (prod)".to_string(),
            connection_id: "8f3c2a1b-0d4e-4f5a-9b6c-7d8e9f0a1b2c".to_string(),
            resources: HashMap::from([(VM.to_lowercase(), vm), (ACCOUNT.to_lowercase(), account)]),
            definitions: HashMap::from([(
                "microsoft.compute/virtualmachines".to_string(),
                HashMap::from([("percentage cpu".to_string(), cpu)]),
            )]),
            own_reads: OwnReads::default(),
        }
    }

    fn attribute<'a>(attributes: &'a Value, key: &str) -> Option<&'a Value> {
        attributes
            .as_array()?
            .iter()
            .find(|attribute| attribute["key"] == key)
            .map(|attribute| &attribute["value"])
    }

    #[test]
    fn a_key_metric_minute_is_the_reads_series_and_others_are_left_to_it() {
        let decoded = decode_azure_diagnostic_events(
            &[event(json!({ "records": [
                { "resourceId": VM.to_uppercase(), "metricName": "Percentage CPU", "timeGrain": "PT1M",
                  "time": "2026-11-06T09:59:00.0000000Z", "count": 2, "total": 25.0 },
                { "resourceId": VM, "metricName": "Percentage CPU", "timeGrain": "PT5M",
                  "time": "2026-11-06T09:59:00Z", "average": 3.0 },
                { "resourceId": VM, "metricName": "Network In Total", "timeGrain": "PT1M",
                  "time": "2026-11-06T09:59:00Z", "total": 3.0 },
                { "resourceId": "/subscriptions/aaaaaaaa-1111-2222-3333-444444444444/resourceGroups/x/providers/Microsoft.Compute/virtualMachines/unknown",
                  "metricName": "Percentage CPU", "timeGrain": "PT1M", "time": "2026-11-06T09:59:00Z", "average": 1.0 }
            ]}))],
            &context(),
            "eastus",
            1_766_000_000_000,
        );
        assert_eq!((decoded.datapoints, decoded.left_to_read), (1, 3));
        assert_eq!(decoded.resource_metrics.len(), 1);
        let resource = &decoded.resource_metrics[0].resource;
        assert_eq!(
            attribute(
                &resource["resource"]["attributes"],
                "azuremonitor.subscription_id"
            ),
            Some(&json!({ "stringValue": "aaaaaaaa-1111-2222-3333-444444444444" }))
        );
        let metric = &resource["scopeMetrics"][0]["metrics"][0];
        assert_eq!(metric["name"], "azure_percentage_cpu_average");
        let point = &metric["gauge"]["dataPoints"][0];
        assert_eq!(point["asDouble"], 12.5);
        assert_eq!(point["timeUnixNano"], "1793959140000000000");
        assert_eq!(
            attribute(&point["attributes"], "azuremonitor.resource_id"),
            Some(&json!({ "stringValue": VM }))
        );
        assert_eq!(
            decoded.sightings,
            vec![StreamSighting {
                account_id: "aaaaaaaa-1111-2222-3333-444444444444".to_string(),
                region: "westeurope".to_string(),
                namespaces: Some(vec!["Microsoft.Compute/virtualMachines".to_string()]),
                log_groups: None,
            }]
        );
    }

    #[test]
    fn logs_are_one_resource_each_with_security_records_kept_whole() {
        let administrative = json!({
            "time": "2026-11-06T10:00:00Z", "category": "Administrative",
            "resourceId": "/subscriptions/aaaaaaaa-1111-2222-3333-444444444444/resourceGroups/old",
            "operationName": "MICROSOFT.RESOURCES/SUBSCRIPTIONS/RESOURCEGROUPS/DELETE",
            "resultType": "Success", "level": "Informational"
        });
        let decoded = decode_azure_diagnostic_events(
            &[
                event(json!({ "records": [
                    { "time": "2026-11-06T10:00:01Z", "resourceId": VAULT, "category": "AuditEvent",
                      "operationName": "SecretGet", "resultType": "Success", "level": "Warning",
                      "callerIpAddress": "203.0.113.7", "durationMs": "12",
                      "properties": { "httpStatusCode": 200, "id": "https://kv-payments.vault.azure.net/secrets/db" } },
                    { "time": "2026-11-06T10:00:02Z", "resourceId": format!("{ACCOUNT}/blobServices/default"),
                      "category": "StorageRead", "operationName": "GetBlob", "location": "North Europe",
                      "properties": { "message": "read a blob" } },
                    administrative
                ]})),
                KafkaRecord {
                    offset: 1,
                    timestamp_ms: 0,
                    value: Some(b"not json".to_vec()),
                },
            ],
            &context(),
            "eastus",
            1_766_000_000_000,
        );
        assert_eq!((decoded.log_records, decoded.unrecognized), (3, 1));
        assert_eq!(decoded.resource_logs.len(), 3);
        let vault = &decoded.resource_logs[0].resource;
        assert_eq!(
            attribute(&vault["resource"]["attributes"], "cloud.region"),
            Some(&json!({ "stringValue": "eastus" }))
        );
        assert_eq!(
            attribute(
                &vault["resource"]["attributes"],
                CLOUD_RESOURCE_ID_ATTRIBUTE
            ),
            None
        );
        let record = &vault["scopeLogs"][0]["logRecords"][0];
        assert_eq!(record["severityText"], "WARN");
        assert_eq!(
            attribute(&record["attributes"], AZURE_DURATION_ATTRIBUTE),
            Some(&json!({ "intValue": "12" }))
        );
        assert_eq!(
            attribute(&record["attributes"], "azure.properties.httpStatusCode"),
            Some(&json!({ "intValue": "200" }))
        );
        // A key vault's audit log is kept whole, for Security Events to read.
        let body: Value =
            serde_json::from_str(record["body"]["stringValue"].as_str().unwrap_or(""))
                .unwrap_or(Value::Null);
        assert_eq!(body["operationName"], "SecretGet");

        // A storage service's log is filed under its account.
        let storage = &decoded.resource_logs[1].resource;
        assert_eq!(
            attribute(
                &storage["resource"]["attributes"],
                CLOUD_RESOURCE_ID_ATTRIBUTE
            ),
            Some(&json!({ "stringValue": ACCOUNT }))
        );
        assert_eq!(
            attribute(
                &storage["resource"]["attributes"],
                AZURE_RESOURCE_ID_ATTRIBUTE
            ),
            Some(&json!({ "stringValue": format!("{ACCOUNT}/blobServices/default") }))
        );
        assert_eq!(
            attribute(&storage["resource"]["attributes"], "cloud.region"),
            Some(&json!({ "stringValue": "northeurope" }))
        );

        // A resource group deleted names no resource, and is kept as the Activity Log wrote it.
        let deleted = &decoded.resource_logs[2].resource["scopeLogs"][0]["logRecords"][0];
        let body: Value =
            serde_json::from_str(deleted["body"]["stringValue"].as_str().unwrap_or(""))
                .unwrap_or(Value::Null);
        assert_eq!(body["category"], "Administrative");
        assert_eq!(
            decoded
                .sightings
                .iter()
                .map(|sighting| sighting.log_groups.clone().unwrap_or_default())
                .collect::<Vec<_>>(),
            vec![
                vec!["AuditEvent".to_string(), "Administrative".to_string()],
                vec!["StorageRead".to_string()],
            ]
        );
    }

    #[test]
    fn a_logs_body_is_what_it_says() {
        let record = json!({ "operationName": "VaultGet", "resultType": "Success", "resultSignature": "OK" });
        assert_eq!(
            read_azure_log_body(record.as_object().unwrap_or(&Map::new())),
            "VaultGet: Success (OK)"
        );
        let record = json!({ "Properties": { "Msg": "hello" }, "operationName": "x" });
        assert_eq!(
            read_azure_log_body(record.as_object().unwrap_or(&Map::new())),
            "hello"
        );
        assert_eq!(
            azure_log_owner_resource_id(&format!("{ACCOUNT}/queueServices/default")),
            ACCOUNT
        );
        assert_eq!(
            azure_log_owner_resource_id(&format!("{ACCOUNT}/queueServices/default/queues/q")),
            format!("{ACCOUNT}/queueServices/default/queues/q")
        );
        assert_eq!(
            azure_stored_metric_name("Network In Total", "Total"),
            "azure_network_in_total_total"
        );
        assert!(is_azure_streamed_key_metric(
            "microsoft.compute/virtualmachines",
            "percentage cpu"
        ));
        assert!(!is_azure_streamed_key_metric(
            "Microsoft.Compute/virtualMachines",
            "Network In Total"
        ));
    }
}
