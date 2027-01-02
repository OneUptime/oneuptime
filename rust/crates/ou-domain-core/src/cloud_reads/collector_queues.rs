//! A queue a collector reads is the collector's (Node's `CloudCollectorQueues` and
//! `CloudCollectorQueuesReader`).
//!
//! An Azure connection reads every Service Bus and Event Hubs namespace of its subscriptions
//! split by `EntityName`: a series per queue, topic and event hub, filed on the queue, exactly as
//! the collector's `azure_monitor` receiver writes them. A project can run both, and two copies
//! of one queue's series would count its messages twice - on its page, in a monitor of it, and in
//! the namespace's own totals.
//!
//! So the collector wins, per queue and per metric: before a read writes, it asks which of the
//! metrics it read a collector delivered for which queues in the last
//! [`COLLECTOR_QUEUE_LOOKBACK_MS`] - the stored series without a cloud connection's id - and
//! leaves those out of what it writes ([`without_collector_queues`]). Every other queue of the
//! namespace the read still writes, and a collector that stops is replaced within that look-back.
//!
//! A collector can also send a namespace's own total of a metric, split by nothing. The
//! namespace's totals add up every series on its resource id, so for each metric of a namespace
//! a collector sent a total of, the read still writes each queue's series, filed on its queue,
//! but without the namespace's resource id: the namespace's totals are then the collector's
//! alone.
//!
//! The read still judges the namespace's health from everything it read: the readings are read
//! from the read's own payloads.

use super::azure_catalog::{key_metrics, AZURE_DIMENSION_ATTRIBUTE_PREFIX};
use super::payload::CLOUD_CONNECTION_ID_ATTRIBUTE;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError, ParamOptions,
    QuerySettings, Statement,
};
use serde_json::Value;
use std::borrow::Borrow;
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

/// How long a collector's last series of a queue keeps the queue its own
/// (`COLLECTOR_QUEUE_LOOKBACK_MS`).
pub const COLLECTOR_QUEUE_LOOKBACK_MS: i64 = 30 * 60 * 1000;

/// Groups one lookup lists at most; past it, whole namespaces are the collector's
/// (`COLLECTOR_QUEUE_LOOKUP_LIMIT`).
pub const COLLECTOR_QUEUE_LOOKUP_LIMIT: usize = 10_000;

/// What a read says when it could not tell which queues a collector reads
/// (`COLLECTOR_QUEUES_UNKNOWN_WARNING`).
pub const COLLECTOR_QUEUES_UNKNOWN_WARNING: &str =
    "Could not tell which queues and topics a collector already reads, so this read wrote all of them.";

/// The metric store's table (`AnalyticsTableName.Metric`).
const METRIC_TABLE: &str = "MetricItemV3";

/// The attribute a datapoint is filed on its Azure resource by
/// (`AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE`).
const AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE: &str = "azuremonitor.resource_id";

/// A datapoint's ARM type and its namespace's name (`AZURE_RESOURCE_TYPE_ATTRIBUTE`,
/// `AZURE_NAMESPACE_ATTRIBUTE`).
const TYPE_ATTRIBUTE: &str = "type";
const NAMESPACE_ATTRIBUTE: &str = "name";

/// The receiver's spellings of a queue's or topic's attribute: Azure answers dimension names in
/// lower case, but the documented PascalCase is read too (`COLLECTOR_ENTITY_ATTRIBUTES`).
fn entity_attributes() -> [String; 2] {
    [
        format!("{AZURE_DIMENSION_ATTRIBUTE_PREFIX}entityname"),
        format!("{AZURE_DIMENSION_ATTRIBUTE_PREFIX}EntityName"),
    ]
}

/// One metric of one queue, topic or event hub of one namespace (`MessagingQueueSeriesKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessagingQueueSeries {
    /// The stored metric name.
    pub metric_name: String,
    /// The ARM type: `Microsoft.ServiceBus/namespaces`, `Microsoft.EventHub/namespaces`.
    pub resource_type: String,
    /// The namespace's name.
    pub namespace: String,
    /// The queue's, topic's or event hub's name.
    pub entity: String,
}

/// What a collector delivered lately, of the metrics and namespaces asked about
/// (`CollectorMessagingQueues`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CollectorQueues {
    /// Each queue's metric a collector delivered ([`queue_series_key`]).
    pub series: HashSet<String>,
    /// When the stored series could not all be listed: each metric of each namespace
    /// ([`namespace_series_key`]) a collector delivered any queue of, all of whose queues are
    /// then the collector's - never a queue counted twice.
    pub whole_namespaces: HashSet<String>,
    /// Each metric of each namespace a collector delivered the namespace's own total of: the
    /// read's queues' series of it stay off the namespace's totals.
    pub namespace_totals: HashSet<String>,
}

impl CollectorQueues {
    /// Whether nothing is the collector's.
    pub fn is_empty(&self) -> bool {
        self.series.is_empty()
            && self.whole_namespaces.is_empty()
            && self.namespace_totals.is_empty()
    }
}

/// A metric of a namespace, as a key (`getMessagingNamespaceSeriesKey`).
pub fn namespace_series_key(metric_name: &str, resource_type: &str, namespace: &str) -> String {
    [metric_name, resource_type, namespace]
        .iter()
        .map(|part| part.trim().to_lowercase())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A metric of a queue, as a key (`getMessagingQueueSeriesKey`).
pub fn queue_series_key(series: &MessagingQueueSeries) -> String {
    format!(
        "{}\n{}",
        namespace_series_key(
            &series.metric_name,
            &series.resource_type,
            &series.namespace
        ),
        series.entity.trim().to_lowercase()
    )
}

/// Whether the read splits this ARM type's metrics per queue and topic
/// (`isSplitMessagingType`).
pub fn is_split_messaging_type(resource_type: &str) -> bool {
    key_metrics(resource_type).is_some_and(|entry| entry.split_by_dimension.is_some())
}

/// A string attribute of an OTLP attribute list: empty when it is not there, or not text.
fn string_attribute(attributes: Option<&Value>, key: &str) -> String {
    attributes
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|attribute| attribute.get("key").and_then(Value::as_str) == Some(key))
        .and_then(|attribute| attribute.get("value"))
        .and_then(|value| value.get("stringValue"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The queue's metric a datapoint of a split Service Bus or Event Hubs read is, or none for any
/// other datapoint (`readMessagingQueueSeriesKey`).
pub fn read_queue_series(
    metric_name: &str,
    point_attributes: Option<&Value>,
) -> Option<MessagingQueueSeries> {
    let resource_type = string_attribute(point_attributes, TYPE_ATTRIBUTE);
    if metric_name.is_empty() || !is_split_messaging_type(&resource_type) {
        return None;
    }
    let entity = entity_attributes()
        .iter()
        .map(|key| string_attribute(point_attributes, key))
        .find(|entity| !entity.is_empty())
        .unwrap_or_default();
    let namespace = string_attribute(point_attributes, NAMESPACE_ATTRIBUTE);
    if entity.is_empty() || namespace.is_empty() {
        return None;
    }
    Some(MessagingQueueSeries {
        metric_name: metric_name.to_string(),
        resource_type,
        namespace,
        entity,
    })
}

/// A metric's series shape: `gauge` or `sum`, else none (`metricShapeOf`).
fn shape_of(metric: &Value) -> Option<&'static str> {
    ["gauge", "sum"]
        .into_iter()
        .find(|shape| metric.get(*shape).is_some_and(|series| !series.is_null()))
}

/// Each metric of a payload, with its name.
fn metrics_of(payload: &Value) -> impl Iterator<Item = &Value> {
    payload
        .get("resourceMetrics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|resource| {
            resource
                .get("scopeMetrics")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .flat_map(|scope| {
            scope
                .get("metrics")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
}

/// The stored names of the metrics a read wrote split queue and topic series of: what the
/// collector's are looked up by. Empty when it wrote none, and nothing is looked up
/// (`getSplitMessagingMetricNames`).
pub fn split_messaging_metric_names<P: Borrow<Value>>(
    payloads: impl IntoIterator<Item = P>,
) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for payload in payloads {
        add_split_names(payload.borrow(), &mut names);
    }
    names.into_iter().collect()
}

fn add_split_names(payload: &Value, names: &mut BTreeSet<String>) {
    for metric in metrics_of(payload) {
        let name = metric.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(shape) = shape_of(metric) else {
            continue;
        };
        if name.is_empty() || names.contains(name) {
            continue;
        }
        let is_split = metric[shape]
            .get("dataPoints")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|point| read_queue_series(name, point.get("attributes")).is_some());
        if is_split {
            names.insert(name.to_string());
        }
    }
}

/// What becomes of one datapoint (`placeOf`).
enum Place {
    Write,
    Collector,
    OffNamespace,
}

/// A datapoint without the attribute that files it on its Azure resource (`withoutResourceId`).
fn without_resource_id(point: &Value) -> Value {
    let mut point = point.clone();
    if let Some(attributes) = point.get_mut("attributes").and_then(Value::as_array_mut) {
        attributes.retain(|attribute| {
            attribute.get("key").and_then(Value::as_str)
                != Some(AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE)
        });
    }
    point
}

/// What a read writes of one payload: the payload, or none when nothing is left; the datapoints
/// left to a collector; and those written off their namespace.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectorFiltered {
    /// What is left to write.
    pub payload: Option<Value>,
    /// Datapoints a collector writes.
    pub left_out: usize,
    /// Queue datapoints kept off their namespace's totals.
    pub off_namespace: usize,
}

/// One read payload without the queues' metrics a collector delivered lately; each queue's
/// series of a metric a collector sent the namespace's total of is kept off the namespace
/// (`withoutCollectorQueues`).
pub fn without_collector_queues(payload: &Value, collector: &CollectorQueues) -> CollectorFiltered {
    if collector.is_empty() {
        return CollectorFiltered {
            payload: Some(payload.clone()),
            left_out: 0,
            off_namespace: 0,
        };
    }
    let place_of = |metric_name: &str, point: &Value| -> Place {
        let Some(series) = read_queue_series(metric_name, point.get("attributes")) else {
            return Place::Write;
        };
        let namespace_key = namespace_series_key(
            &series.metric_name,
            &series.resource_type,
            &series.namespace,
        );
        if collector.series.contains(&queue_series_key(&series))
            || collector.whole_namespaces.contains(&namespace_key)
        {
            return Place::Collector;
        }
        if collector.namespace_totals.contains(&namespace_key) {
            Place::OffNamespace
        } else {
            Place::Write
        }
    };
    let mut left_out = 0;
    let mut off_namespace = 0;
    let mut kept_resources: Vec<Value> = Vec::new();
    for resource_metrics in payload
        .get("resourceMetrics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let mut kept_scopes: Vec<Value> = Vec::new();
        for scope in resource_metrics
            .get("scopeMetrics")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let mut kept_metrics: Vec<Value> = Vec::new();
            for metric in scope
                .get("metrics")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let name = metric.get("name").and_then(Value::as_str).unwrap_or("");
                let Some(shape) = shape_of(metric) else {
                    kept_metrics.push(metric.clone());
                    continue;
                };
                let points: Vec<Value> = metric[shape]
                    .get("dataPoints")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut kept_points: Vec<Value> = Vec::new();
                for point in &points {
                    match place_of(name, point) {
                        Place::Write => kept_points.push(point.clone()),
                        Place::OffNamespace => {
                            kept_points.push(without_resource_id(point));
                            off_namespace += 1;
                        }
                        Place::Collector => {}
                    }
                }
                left_out += points.len() - kept_points.len();
                if kept_points.is_empty() {
                    continue;
                }
                let mut kept = metric.clone();
                kept[shape]["dataPoints"] = Value::Array(kept_points);
                kept_metrics.push(kept);
            }
            if !kept_metrics.is_empty() {
                let mut kept = scope.clone();
                kept["metrics"] = Value::Array(kept_metrics);
                kept_scopes.push(kept);
            }
        }
        if !kept_scopes.is_empty() {
            let mut kept = resource_metrics.clone();
            kept["scopeMetrics"] = Value::Array(kept_scopes);
            kept_resources.push(kept);
        }
    }
    let payload = (!kept_resources.is_empty()).then(|| {
        let mut kept = payload.clone();
        kept["resourceMetrics"] = Value::Array(kept_resources);
        kept
    });
    CollectorFiltered {
        payload,
        left_out,
        off_namespace,
    }
}

/// One grouped count of what a collector sent lately of `names`, the series that carry no cloud
/// connection's id, by metric name, resource type, namespace and entity
/// (`findCollectorMessagingQueues`' `aggregateBy`).
pub fn collector_queues_statement(
    project_id: Uuid,
    names: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Statement {
    let [entity, entity_pascal] = entity_attributes();
    let connection_key = format!("resource.{CLOUD_CONNECTION_ID_ATTRIBUTE}");
    let mut statement = Statement::from_sql("SELECT name, attributes[".to_string());
    statement.push_text_param(TYPE_ATTRIBUTE, ParamOptions::plain());
    statement.push_sql("] AS type, attributes[");
    statement.push_text_param(NAMESPACE_ATTRIBUTE, ParamOptions::plain());
    statement.push_sql("] AS namespace, attributes[");
    statement.push_text_param(&entity, ParamOptions::plain());
    statement.push_sql("] AS entity, attributes[");
    statement.push_text_param(&entity_pascal, ParamOptions::plain());
    statement.push_sql(&format!(
        "] AS entityPascal, count() AS points FROM {METRIC_TABLE} WHERE projectId = "
    ));
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND name IN ");
    statement.push_text_in_list(names, false);
    statement.push_sql(" AND time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(" AND time <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    statement.push_sql(" AND ((NOT mapContains(attributes, ");
    statement.push_text_param(&connection_key, ParamOptions::plain());
    statement.push_sql(")) OR attributes[");
    statement.push_text_param(&connection_key, ParamOptions::plain());
    statement.push_sql(&format!(
        "] = '') GROUP BY name, type, namespace, entity, entityPascal LIMIT {COLLECTOR_QUEUE_LOOKUP_LIMIT}"
    ));
    statement
}

fn text_of(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// What a collector delivered, from the lookup's rows (`readCollectorQueuesFromRows`): a group
/// with no entity is the namespace's own total of the metric; when the rows are not all there,
/// each namespace a collector delivered a queue of is the collector's whole.
pub fn read_collector_queues(rows: &[Value], is_complete: bool) -> CollectorQueues {
    let mut queues = CollectorQueues::default();
    for row in rows {
        let metric_name = text_of(row, "name");
        let resource_type = text_of(row, "type");
        let namespace = text_of(row, "namespace");
        let entity = [text_of(row, "entity"), text_of(row, "entityPascal")]
            .into_iter()
            .find(|entity| !entity.is_empty())
            .unwrap_or_default();
        if metric_name.is_empty()
            || namespace.is_empty()
            || !is_split_messaging_type(&resource_type)
        {
            continue;
        }
        let namespace_key = namespace_series_key(&metric_name, &resource_type, &namespace);
        // The namespace's own total, split by no queue: the collector's to count.
        if entity.is_empty() {
            queues.namespace_totals.insert(namespace_key);
            continue;
        }
        queues
            .series
            .insert(queue_series_key(&MessagingQueueSeries {
                metric_name,
                resource_type,
                namespace,
                entity,
            }));
        if !is_complete {
            queues.whole_namespaces.insert(namespace_key);
        }
    }
    queues
}

/// `findCollectorMessagingQueues`: what a collector delivered of `names` in `[since, until]`.
pub async fn find_collector_queues(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    names: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<CollectorQueues, ClickHouseError> {
    if names.is_empty() {
        return Ok(CollectorQueues::default());
    }
    let rows = clickhouse
        .query_statement_json_values(
            &collector_queues_statement(project_id, names, since, until),
            &QuerySettings::default(),
        )
        .await?;
    let is_complete = rows.len() < COLLECTOR_QUEUE_LOOKUP_LIMIT;
    Ok(read_collector_queues(&rows, is_complete))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SUBSCRIPTION: &str = "11111111-aaaa-4aaa-8aaa-111111111111";
    const SERVICE_BUS: &str = "Microsoft.ServiceBus/namespaces";
    const EVENT_HUBS: &str = "Microsoft.EventHub/namespaces";

    fn attribute(key: &str, value: &str) -> Value {
        json!({ "key": key, "value": { "stringValue": value } })
    }

    /// A series' points, as a read writes a namespace's, a queue's when `entity` names one.
    fn points(namespace: &str, resource_type: &str, entity: Option<(&str, &str)>) -> Vec<Value> {
        let mut attributes = vec![
            attribute(
                "azuremonitor.resource_id",
                &format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/rg/providers/{resource_type}/{namespace}"),
            ),
            attribute("name", namespace),
            attribute("type", resource_type),
            attribute("resource_group", "rg"),
            attribute("location", "westeurope"),
            attribute("timegrain", "PT1M"),
        ];
        if let Some((key, entity)) = entity {
            attributes.push(attribute(key, entity));
        }
        [1.0, 2.0]
            .iter()
            .map(|value| json!({ "asDouble": value, "timeUnixNano": "1762683600000000000", "attributes": attributes }))
            .collect()
    }

    fn queue(namespace: &str, resource_type: &str, entity: &str) -> Vec<Value> {
        points(
            namespace,
            resource_type,
            Some(("metadata_entityname", entity)),
        )
    }

    fn payload(metrics: Vec<(&str, Vec<Vec<Value>>)>) -> Value {
        let metrics: Vec<Value> = metrics
            .into_iter()
            .map(|(name, sets)| {
                json!({ "name": name, "unit": "Count", "gauge": { "dataPoints": sets.concat() } })
            })
            .collect();
        json!({ "resourceMetrics": [{
            "resource": { "attributes": [attribute("azuremonitor.subscription_id", SUBSCRIPTION)] },
            "scopeMetrics": [{ "scope": { "name": "oneuptime-cloud-connection" }, "metrics": metrics }],
        }]})
    }

    fn read() -> Value {
        payload(vec![
            (
                "azure_incomingmessages_total",
                vec![
                    queue("sb-orders", SERVICE_BUS, "orders"),
                    queue("sb-orders", SERVICE_BUS, "invoices"),
                    queue("eh-clicks", EVENT_HUBS, "clicks"),
                ],
            ),
            (
                "azure_activemessages_average",
                vec![
                    queue("sb-orders", SERVICE_BUS, "orders"),
                    queue("sb-orders", SERVICE_BUS, "invoices"),
                ],
            ),
            // A virtual machine: never split, never a collector's queue.
            (
                "azure_percentage_cpu_average",
                vec![points(
                    "vm-web-1",
                    "Microsoft.Compute/virtualMachines",
                    None,
                )],
            ),
        ])
    }

    /// Each written series as metric|namespace|entity, with its point count, and whether its
    /// points keep their resource id.
    fn written(payload: &Value) -> Vec<(String, usize, bool)> {
        let mut found: Vec<(String, usize, bool)> = Vec::new();
        for metric in metrics_of(payload) {
            let name = metric["name"].as_str().unwrap_or_default();
            for point in metric["gauge"]["dataPoints"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                let attributes = point.get("attributes");
                let key = format!(
                    "{name}|{}|{}",
                    string_attribute(attributes, "name"),
                    string_attribute(attributes, "metadata_entityname")
                );
                let on_namespace =
                    !string_attribute(attributes, "azuremonitor.resource_id").is_empty();
                match found.iter_mut().find(|(seen, _, _)| *seen == key) {
                    Some(entry) => entry.1 += 1,
                    None => found.push((key, 1, on_namespace)),
                }
            }
        }
        found
    }

    fn collector(series: &[(&str, &str, &str, &str)]) -> CollectorQueues {
        CollectorQueues {
            series: series
                .iter()
                .map(|(metric_name, resource_type, namespace, entity)| {
                    queue_series_key(&MessagingQueueSeries {
                        metric_name: metric_name.to_string(),
                        resource_type: resource_type.to_string(),
                        namespace: namespace.to_string(),
                        entity: entity.to_string(),
                    })
                })
                .collect(),
            ..CollectorQueues::default()
        }
    }

    #[test]
    fn a_queue_s_metric_is_a_key_whatever_its_case_or_spaces_and_only_messaging_namespaces_split() {
        let series = |metric: &str, namespace: &str, entity: &str| MessagingQueueSeries {
            metric_name: metric.to_string(),
            resource_type: SERVICE_BUS.to_string(),
            namespace: namespace.to_string(),
            entity: entity.to_string(),
        };
        assert_eq!(
            queue_series_key(&series(
                " Azure_IncomingMessages_Total ",
                "SB-Orders",
                "Orders "
            )),
            queue_series_key(&series(
                "azure_incomingmessages_total",
                "sb-orders",
                "orders"
            ))
        );
        assert!(is_split_messaging_type(SERVICE_BUS));
        assert!(is_split_messaging_type("microsoft.eventhub/namespaces"));
        assert!(!is_split_messaging_type(
            "Microsoft.Compute/virtualMachines"
        ));
        // The receiver's documented PascalCase spelling is read too.
        let pascal = json!([
            attribute("type", SERVICE_BUS),
            attribute("name", "sb-orders"),
            attribute("metadata_EntityName", "orders"),
        ]);
        assert_eq!(
            read_queue_series("azure_incomingmessages_total", Some(&pascal))
                .map(|series| series.entity),
            Some("orders".to_string())
        );
        // A namespace's own series, split by no queue, is no queue's.
        let total = json!([
            attribute("type", SERVICE_BUS),
            attribute("name", "sb-orders")
        ]);
        assert_eq!(
            read_queue_series("azure_incomingmessages_total", Some(&total)),
            None
        );
    }

    #[test]
    fn the_metrics_a_read_split_per_queue_are_named_once_sorted_and_none_for_nothing_split() {
        assert_eq!(
            split_messaging_metric_names(&[read(), read()]),
            vec![
                "azure_activemessages_average".to_string(),
                "azure_incomingmessages_total".to_string()
            ]
        );
        let unsplit = payload(vec![(
            "azure_percentage_cpu_average",
            vec![points(
                "vm-web-1",
                "Microsoft.Compute/virtualMachines",
                None,
            )],
        )]);
        assert!(split_messaging_metric_names(&[unsplit]).is_empty());
    }

    #[test]
    fn each_queue_s_metric_a_collector_delivered_is_left_out_and_nothing_else() {
        let filtered = without_collector_queues(
            &read(),
            &collector(&[(
                "azure_incomingmessages_total",
                SERVICE_BUS,
                "sb-orders",
                "orders",
            )]),
        );
        assert_eq!((filtered.left_out, filtered.off_namespace), (2, 0));
        assert_eq!(
            written(&filtered.payload.unwrap_or_default()),
            vec![
                (
                    "azure_incomingmessages_total|sb-orders|invoices".to_string(),
                    2,
                    true
                ),
                (
                    "azure_incomingmessages_total|eh-clicks|clicks".to_string(),
                    2,
                    true
                ),
                (
                    "azure_activemessages_average|sb-orders|orders".to_string(),
                    2,
                    true
                ),
                (
                    "azure_activemessages_average|sb-orders|invoices".to_string(),
                    2,
                    true
                ),
                (
                    "azure_percentage_cpu_average|vm-web-1|".to_string(),
                    2,
                    true
                ),
            ]
        );
    }

    #[test]
    fn a_whole_namespace_s_metric_is_the_collector_s_when_its_queues_could_not_all_be_listed() {
        let queues = CollectorQueues {
            whole_namespaces: HashSet::from([namespace_series_key(
                "azure_incomingmessages_total",
                SERVICE_BUS,
                "sb-orders",
            )]),
            ..CollectorQueues::default()
        };
        let filtered = without_collector_queues(&read(), &queues);
        assert_eq!(filtered.left_out, 4);
        assert!(!written(&filtered.payload.unwrap_or_default())
            .iter()
            .any(|(key, _, _)| key.starts_with("azure_incomingmessages_total|sb-orders|")));
    }

    #[test]
    fn a_payload_left_with_nothing_is_nothing_and_with_no_collector_it_is_written_as_it_is() {
        let only = payload(vec![(
            "azure_incomingmessages_total",
            vec![queue("sb-orders", SERVICE_BUS, "orders")],
        )]);
        let filtered = without_collector_queues(
            &only,
            &collector(&[(
                "azure_incomingmessages_total",
                SERVICE_BUS,
                "sb-orders",
                "orders",
            )]),
        );
        assert_eq!((filtered.payload, filtered.left_out), (None, 2));
        let unchanged = without_collector_queues(&read(), &CollectorQueues::default());
        assert_eq!(unchanged.payload, Some(read()));
        assert_eq!((unchanged.left_out, unchanged.off_namespace), (0, 0));
    }

    #[test]
    fn a_namespace_s_own_total_a_collector_sent_keeps_the_read_s_queues_off_the_namespace() {
        let mut queues = collector(&[(
            "azure_incomingmessages_total",
            SERVICE_BUS,
            "SB-Orders",
            "Orders",
        )]);
        queues.namespace_totals.insert(namespace_series_key(
            "azure_incomingmessages_total",
            "microsoft.servicebus/namespaces",
            "SB-ORDERS",
        ));
        let filtered = without_collector_queues(&read(), &queues);
        // The queue the collector delivered is still left out; its namespace's other queue is
        // written on its queue, off the namespace; every other metric and namespace stays.
        assert_eq!((filtered.left_out, filtered.off_namespace), (2, 2));
        let kept = filtered.payload.unwrap_or_default();
        assert_eq!(
            written(&kept),
            vec![
                (
                    "azure_incomingmessages_total|sb-orders|invoices".to_string(),
                    2,
                    false
                ),
                (
                    "azure_incomingmessages_total|eh-clicks|clicks".to_string(),
                    2,
                    true
                ),
                (
                    "azure_activemessages_average|sb-orders|orders".to_string(),
                    2,
                    true
                ),
                (
                    "azure_activemessages_average|sb-orders|invoices".to_string(),
                    2,
                    true
                ),
                (
                    "azure_percentage_cpu_average|vm-web-1|".to_string(),
                    2,
                    true
                ),
            ]
        );
        // Only the resource id goes: every other attribute and every value stays.
        let point =
            &kept["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0]["gauge"]["dataPoints"][0];
        assert_eq!(point["asDouble"], 1.0);
        assert_eq!(point["attributes"].as_array().map(Vec::len), Some(6));
    }

    #[test]
    fn what_a_collector_delivered_is_read_from_the_grouped_rows() {
        let row = |name: &str, resource_type: &str, namespace: &str, entity: &str, pascal: &str| {
            json!({ "name": name, "type": resource_type, "namespace": namespace,
                    "entity": entity, "entityPascal": pascal, "points": "3" })
        };
        let rows = vec![
            row(
                "azure_incomingmessages_total",
                SERVICE_BUS,
                "sb-orders",
                "orders",
                "",
            ),
            row(
                "azure_incomingmessages_total",
                SERVICE_BUS,
                "sb-orders",
                "",
                "Invoices",
            ),
            // The namespace's own total, split by no queue.
            row(
                "azure_activemessages_average",
                SERVICE_BUS,
                "sb-orders",
                "",
                "",
            ),
            // Another type sharing a name is no queue of a namespace the read splits.
            row(
                "azure_incomingmessages_total",
                "Microsoft.Web/sites",
                "web",
                "x",
                "",
            ),
            row("", SERVICE_BUS, "sb-orders", "orders", ""),
        ];
        let queues = read_collector_queues(&rows, true);
        assert_eq!(
            queues.series,
            HashSet::from([
                queue_series_key(&MessagingQueueSeries {
                    metric_name: "azure_incomingmessages_total".to_string(),
                    resource_type: SERVICE_BUS.to_string(),
                    namespace: "sb-orders".to_string(),
                    entity: "orders".to_string(),
                }),
                queue_series_key(&MessagingQueueSeries {
                    metric_name: "azure_incomingmessages_total".to_string(),
                    resource_type: SERVICE_BUS.to_string(),
                    namespace: "sb-orders".to_string(),
                    entity: "invoices".to_string(),
                }),
            ])
        );
        assert_eq!(
            queues.namespace_totals,
            HashSet::from([namespace_series_key(
                "azure_activemessages_average",
                SERVICE_BUS,
                "sb-orders"
            )])
        );
        assert!(queues.whole_namespaces.is_empty());
        // Past the lookup's limit: each namespace a collector sent a queue of is its whole.
        let incomplete = read_collector_queues(&rows, false);
        assert_eq!(
            incomplete.whole_namespaces,
            HashSet::from([namespace_series_key(
                "azure_incomingmessages_total",
                SERVICE_BUS,
                "sb-orders"
            )])
        );
        assert!(read_collector_queues(&[], true).is_empty());
    }

    #[test]
    fn the_lookup_counts_the_series_no_connection_wrote_by_metric_type_namespace_and_queue() {
        let since = DateTime::<Utc>::UNIX_EPOCH;
        let statement = collector_queues_statement(
            Uuid::nil(),
            &["azure_incomingmessages_total".to_string()],
            since,
            since + chrono::Duration::minutes(30),
        );
        assert!(
            statement.sql.starts_with("SELECT name, attributes["),
            "{}",
            statement.sql
        );
        assert!(
            statement
                .sql
                .contains("count() AS points FROM MetricItemV3 WHERE projectId = "),
            "{}",
            statement.sql
        );
        assert!(
            statement
                .sql
                .contains(" AND ((NOT mapContains(attributes, "),
            "{}",
            statement.sql
        );
        assert!(
            statement.sql.ends_with(
                "] = '') GROUP BY name, type, namespace, entity, entityPascal LIMIT 10000"
            ),
            "{}",
            statement.sql
        );
        let values: Vec<&str> = statement.params.values().map(String::as_str).collect();
        assert!(
            values.contains(&"resource.oneuptime.cloud.connection.id"),
            "{values:?}"
        );
        assert!(values.contains(&"metadata_entityname"), "{values:?}");
        assert!(values.contains(&"metadata_EntityName"), "{values:?}");
    }
}
