//! The curated broker metrics (Node's `MessageQueueMetricCatalog.ts`): for each, the system
//! that reports it, which way its messages count, how its series combine into a queue's value,
//! and where its datapoints name their queue. The data is [`crate::metric_catalog_data`],
//! written from Node's own catalog.

use crate::metric_catalog_data::MESSAGE_QUEUE_METRICS;
use crate::system::normalize_messaging_system;
use crate::text;

/// What a metric measures of a queue (`MessageQueueSignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    /// Messages waiting.
    Backlog,
    /// Messages dead-lettered.
    DeadLetter,
    /// How far a consumer group is behind.
    ConsumerLag,
    /// Messages published.
    Published,
    /// Messages consumed.
    Consumed,
    /// Errors.
    Errors,
    /// Requests throttled.
    Throttled,
    /// The oldest message's age.
    OldestMessageAge,
    /// Consumers.
    Consumers,
    /// Messages scheduled for later delivery.
    Scheduled,
    /// The storage its messages take.
    Size,
    /// How long the broker took to accept a send.
    Latency,
}

/// A gauge or a counter (`MessageQueueMetricKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricKind {
    /// A level.
    Gauge,
    /// A count that only grows.
    Counter,
}

/// How the samples of one series combine inside a time bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Aggregation {
    /// The mean.
    Avg,
    /// The total.
    Sum,
    /// The largest.
    Max,
    /// The smallest.
    Min,
}

/// How the series of a bucket combine into the queue's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeriesCombine {
    /// Added.
    Sum,
    /// The largest.
    Max,
    /// The mean.
    Avg,
}

/// A curated broker metric (`MessageQueueMetricDescriptor`), as the server reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricDescriptor {
    /// The canonical system it belongs to.
    pub system: &'static str,
    /// Lowercase, as stored.
    pub metric_name: &'static str,
    /// Its display unit.
    pub unit: &'static str,
    /// What it measures.
    pub signal: Signal,
    /// A gauge or a counter.
    pub kind: MetricKind,
    /// How one series' samples combine in a bucket.
    pub aggregation: Aggregation,
    /// How a bucket's series combine.
    pub series_combine: SeriesCombine,
    /// The stored keys holding the destination, the first there winning.
    pub destination_attributes: &'static [&'static str],
    /// The stored keys holding the broker scope (Azure: the namespace).
    pub scope_attributes: &'static [&'static str],
    /// Stored key and its accepted values, case aside: each must be there with one of them.
    pub required_attributes: &'static [(&'static str, &'static [&'static str])],
    /// Gauges: the keys whose values are separate series.
    pub series_keys: &'static [&'static str],
    /// The keys that mark a finer-grained repeat, which counts toward no queue.
    pub exclude_series_with_attributes: &'static [&'static str],
    /// The component that emits it.
    pub receiver: &'static str,
    /// Whether it emits it without more configuration.
    pub enabled_by_default: bool,
}

/// `MESSAGING_SDK_METRIC_SYSTEMS`: the SDK metrics only their name says the system of.
pub fn messaging_sdk_metric_system(metric_name: &str) -> Option<&'static str> {
    match metric_name {
        "messaging.servicebus.messages.sent"
        | "messaging.servicebus.receiver.lag"
        | "messaging.servicebus.settlement.request.duration"
        | "messaging.servicebus.settlement.sequence_number" => Some("servicebus"),
        _ => None,
    }
}

/// `MESSAGING_CLIENT_METRIC_NAMES`: what instrumented applications report of their own sends
/// and receives - each datapoint names its own destination, so it resolves like a span.
pub const MESSAGING_CLIENT_METRIC_NAMES: [&str; 14] = [
    "messaging.client.sent.messages",
    "messaging.client.consumed.messages",
    "messaging.client.operation.duration",
    "messaging.process.duration",
    "messaging.publish.duration",
    "messaging.receive.duration",
    "messaging.publish.messages",
    "messaging.receive.messages",
    "messaging.process.messages",
    "messaging.client.published.messages",
    "messaging.servicebus.messages.sent",
    "messaging.servicebus.receiver.lag",
    "messaging.servicebus.settlement.request.duration",
    "messaging.servicebus.settlement.sequence_number",
];

/// `MESSAGE_QUEUE_BROKER_METRIC_NAMES`: every curated broker metric's name, each once, in
/// the catalog's order.
pub fn message_queue_broker_metric_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for descriptor in &MESSAGE_QUEUE_METRICS {
        if !names.contains(&descriptor.metric_name) {
            names.push(descriptor.metric_name);
        }
    }
    names
}

/// `getMessageQueueMetricsForSystem`: a system's curated metrics in display order, aliases
/// accepted.
pub fn message_queue_metrics_for_system(system: &str) -> Vec<&'static MetricDescriptor> {
    let Some(normalized) = normalize_messaging_system(system) else {
        return Vec::new();
    };
    MESSAGE_QUEUE_METRICS
        .iter()
        .filter(|descriptor| descriptor.system == normalized)
        .collect()
}

/// `getMessageQueueMetricDescriptorsByName`: every entry for a metric name - several when
/// systems share it - trimmed and lowercased first, as ingest stores names.
pub fn message_queue_metric_descriptors_by_name(
    metric_name: &str,
) -> Vec<&'static MetricDescriptor> {
    let name = text::trim(metric_name).to_lowercase();
    MESSAGE_QUEUE_METRICS
        .iter()
        .filter(|descriptor| descriptor.metric_name == name)
        .collect()
}

/// `getMessageQueueMetricId`: `system:metricName`.
pub fn message_queue_metric_id(descriptor: &MetricDescriptor) -> String {
    format!("{}:{}", descriptor.system, descriptor.metric_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_metric_system_and_per_system_catalog_queries_cover_aliases_and_unknowns() {
        assert_eq!(
            messaging_sdk_metric_system("messaging.servicebus.settlement.sequence_number"),
            Some("servicebus")
        );
        assert_eq!(messaging_sdk_metric_system("unknown.metric"), None);

        let kafka_metrics = message_queue_metrics_for_system("KAFKA");
        assert!(!kafka_metrics.is_empty());
        assert!(kafka_metrics.iter().all(|m| m.system == "kafka"));
        assert!(message_queue_metrics_for_system("not a valid system!").is_empty());

        let first = kafka_metrics[0];
        assert_eq!(
            message_queue_metric_id(first),
            format!("{}:{}", first.system, first.metric_name)
        );
    }
}
