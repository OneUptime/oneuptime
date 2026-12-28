//! What discovery makes of a window's messaging telemetry (the fold of Node's
//! `MessageQueueDiscovery.ts`): each grouped row of the span or metric query goes back through
//! the resolver ingest ran on each of its spans or datapoints, rows that land on one identity
//! are merged, and the create policy and a row's address are read from the evidence.

use crate::identity::{
    build_message_queue_identifier, to_message_queue_identity, MessageQueueIdentity,
};
use crate::metric_catalog::message_queue_metric_descriptors_by_name;
use crate::resolver::{
    messaging_metric_resolver_input_attributes, messaging_resolver_input_attributes,
    resolve_messaging_metric_datapoint, resolve_messaging_span, MessagingDirection,
    ResolvedMessagingDestination,
};
use crate::system::more_specific_messaging_system;
use crate::text;
use std::collections::HashMap;

/// `MESSAGE_QUEUE_MIN_SPANS_ENV`.
pub const MESSAGE_QUEUE_MIN_SPANS_ENV: &str = "MESSAGE_QUEUE_MIN_SPANS";

/// `DEFAULT_MESSAGE_QUEUE_MIN_SPANS`.
pub const DEFAULT_MESSAGE_QUEUE_MIN_SPANS: i64 = 3;

/// `MESSAGE_QUEUE_AUTO_CREATE_BUDGET`.
pub const MESSAGE_QUEUE_AUTO_CREATE_BUDGET_ENV: &str = "MESSAGE_QUEUE_AUTO_CREATE_BUDGET";

/// `DEFAULT_AUTO_CREATE_BUDGET` of `MessageQueueService`.
pub const DEFAULT_MESSAGE_QUEUE_AUTO_CREATE_BUDGET: i64 = 500;

/// The spans or datapoints of a window per direction (`MessageQueueDirectionCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectionCounts {
    /// Published.
    pub publish: u64,
    /// Consumed.
    pub consume: u64,
    /// Settled.
    pub settle: u64,
    /// Nothing said.
    pub unknown: u64,
}

impl DirectionCounts {
    fn add(&mut self, direction: MessagingDirection, count: u64) {
        let slot = match direction {
            MessagingDirection::Publish => &mut self.publish,
            MessagingDirection::Consume => &mut self.consume,
            MessagingDirection::Settle => &mut self.settle,
            MessagingDirection::Unknown => &mut self.unknown,
        };
        *slot += count;
    }
}

/// What one kind of telemetry told discovery of a queue in the window (`MessageQueueEvidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// Spans or datapoints.
    pub count: u64,
    /// Of the spans, how many failed; 0 for datapoints.
    pub error_count: u64,
    /// Per direction they were resolved to.
    pub directions: DirectionCounts,
    /// The broker address the most of them named, display only.
    pub broker_address: Option<String>,
    /// When the newest of them was taken, in epoch milliseconds.
    pub last_seen_unix_ms: Option<i64>,
}

/// A queue a window's telemetry names (`DiscoveredMessageQueue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredMessageQueue {
    /// Canonical and keyed on its family.
    pub identity: MessageQueueIdentity,
    /// What its row is unique on.
    pub identifier: String,
    /// The most specific system the evidence named, within the identity's family.
    pub system: String,
    /// The destination as the most evidence spelled it.
    pub destination: String,
    /// Application spans: the creation minimum counts these.
    pub spans: Option<Evidence>,
    /// Curated broker metrics: a single datapoint may create the queue.
    pub broker_metrics: Option<Evidence>,
    /// Messaging client metrics: they sight a queue that exists, never create one.
    pub client_metrics: Option<Evidence>,
}

/// A row of the span query: its kind, the texts of the span resolver's input attributes in
/// their order ("" for a key the spans lack), and what it counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpanDiscoveryRow {
    /// The kind's text.
    pub kind: Option<String>,
    /// [`messaging_resolver_input_attributes`]' values, in order.
    pub attributes: Vec<String>,
    /// Spans.
    pub span_count: u64,
    /// Of them, failed.
    pub error_count: u64,
    /// The newest one's time, in epoch milliseconds; 0 when unknown.
    pub last_seen_unix_ms: i64,
}

/// A row of the metric query: its metric's name, the texts of the datapoint resolver's input
/// attributes in their order, and what it counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricDiscoveryRow {
    /// The metric's name.
    pub name: String,
    /// [`messaging_metric_resolver_input_attributes`]' values, in order.
    pub attributes: Vec<String>,
    /// Datapoints.
    pub point_count: u64,
    /// The newest one's time, in epoch milliseconds; 0 when unknown.
    pub last_seen_unix_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum EvidenceKind {
    Spans,
    BrokerMetrics,
    ClientMetrics,
}

#[derive(Debug, Default)]
struct EvidenceAccumulator {
    count: u64,
    error_count: u64,
    directions: DirectionCounts,
    addresses: HashMap<String, u64>,
    last_seen_ms: i64,
}

#[derive(Debug)]
struct QueueAccumulator {
    identity: MessageQueueIdentity,
    identifier: String,
    systems: HashMap<String, u64>,
    destinations: HashMap<String, u64>,
    evidence: HashMap<EvidenceKind, EvidenceAccumulator>,
}

/// `compareByWeightThenKey`: heaviest first, then by value - every choice order-independent.
fn by_weight_then_key(weights: &HashMap<String, u64>) -> Vec<(&String, u64)> {
    let mut sorted: Vec<(&String, u64)> = weights.iter().map(|(key, w)| (key, *w)).collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| js_compare(a.0, b.0)));
    sorted
}

/// JavaScript's `<` on two strings: by UTF-16 code units.
fn js_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `heaviest`.
fn heaviest(weights: &HashMap<String, u64>) -> Option<String> {
    by_weight_then_key(weights)
        .first()
        .map(|(key, _)| (*key).clone())
}

fn queue_for<'a>(
    queues: &'a mut Vec<QueueAccumulator>,
    identity: &MessageQueueIdentity,
    identifier: &str,
) -> &'a mut QueueAccumulator {
    if let Some(at) = queues
        .iter()
        .position(|queue| queue.identifier == identifier)
    {
        return &mut queues[at];
    }
    queues.push(QueueAccumulator {
        identity: identity.clone(),
        identifier: identifier.to_string(),
        systems: HashMap::new(),
        destinations: HashMap::new(),
        evidence: HashMap::new(),
    });
    let last = queues.len() - 1;
    &mut queues[last]
}

/// `addResolved`: one resolved row into its queue - keyed exactly as ingest keys the row, and
/// only when that identity builds an identifier.
fn add_resolved(
    queues: &mut Vec<QueueAccumulator>,
    kind: EvidenceKind,
    resolved: &ResolvedMessagingDestination,
    count: u64,
    error_count: u64,
    last_seen_ms: i64,
) {
    let Some(identity) = to_message_queue_identity(
        &resolved.system,
        Some(&resolved.broker_scope),
        &resolved.destination,
    ) else {
        return;
    };
    let Some(identifier) = build_message_queue_identifier(&identity) else {
        return;
    };
    let queue = queue_for(queues, &identity, &identifier);
    *queue.systems.entry(resolved.system.clone()).or_default() += count;
    *queue
        .destinations
        .entry(resolved.destination.clone())
        .or_default() += count;
    let evidence = queue.evidence.entry(kind).or_default();
    evidence.count += count;
    evidence.error_count += error_count;
    evidence.directions.add(resolved.direction, count);
    if let Some(address) = &resolved.broker_address {
        *evidence.addresses.entry(address.clone()).or_default() += count;
    }
    evidence.last_seen_ms = evidence.last_seen_ms.max(last_seen_ms);
}

/// `mostSpecificSystem`: the evidence's systems folded with the rule a row's own system is
/// refined by, busiest first.
fn most_specific_system(queue: &QueueAccumulator) -> String {
    let mut system = String::new();
    for (candidate, _) in by_weight_then_key(&queue.systems) {
        system = more_specific_messaging_system(&system, candidate).unwrap_or(system);
    }
    if system.is_empty() {
        queue.identity.system.clone()
    } else {
        system
    }
}

fn to_evidence(accumulator: Option<&EvidenceAccumulator>) -> Option<Evidence> {
    let accumulator = accumulator?;
    Some(Evidence {
        count: accumulator.count,
        error_count: accumulator.error_count,
        directions: accumulator.directions,
        broker_address: heaviest(&accumulator.addresses),
        last_seen_unix_ms: (accumulator.last_seen_ms > 0).then_some(accumulator.last_seen_ms),
    })
}

/// `getDiscoveredMessageQueueEvidenceCount`: every span and datapoint behind a queue.
pub fn discovered_message_queue_evidence_count(discovered: &DiscoveredMessageQueue) -> u64 {
    [
        &discovered.spans,
        &discovered.broker_metrics,
        &discovered.client_metrics,
    ]
    .iter()
    .map(|evidence| evidence.as_ref().map_or(0, |evidence| evidence.count))
    .sum()
}

/// `finish`: the queues, busiest first, then by identifier.
fn finish(queues: Vec<QueueAccumulator>) -> Vec<DiscoveredMessageQueue> {
    let mut discovered: Vec<DiscoveredMessageQueue> = queues
        .iter()
        .map(|queue| DiscoveredMessageQueue {
            identity: queue.identity.clone(),
            identifier: queue.identifier.clone(),
            system: most_specific_system(queue),
            destination: heaviest(&queue.destinations)
                .unwrap_or_else(|| queue.identity.destination.clone()),
            spans: to_evidence(queue.evidence.get(&EvidenceKind::Spans)),
            broker_metrics: to_evidence(queue.evidence.get(&EvidenceKind::BrokerMetrics)),
            client_metrics: to_evidence(queue.evidence.get(&EvidenceKind::ClientMetrics)),
        })
        .collect();
    discovered.sort_by(|a, b| {
        discovered_message_queue_evidence_count(b)
            .cmp(&discovered_message_queue_evidence_count(a))
            .then_with(|| js_compare(&a.identifier, &b.identifier))
    });
    discovered
}

/// A getter over a row's attribute values, by the input attribute list they follow.
fn row_getter<'a>(
    keys: &'a [&'static str],
    values: &'a [String],
) -> impl Fn(&str) -> Option<String> + 'a {
    move |key: &str| {
        keys.iter()
            .position(|candidate| *candidate == key)
            .and_then(|at| values.get(at).cloned())
    }
}

/// `resolveMessagingSpanDiscoveryRows`: span query rows into the queues they name - each row
/// back through the span resolver, rows of one identity merged. Busiest first.
pub fn resolve_messaging_span_discovery_rows(
    rows: &[SpanDiscoveryRow],
) -> Vec<DiscoveredMessageQueue> {
    let keys = messaging_resolver_input_attributes();
    let mut queues: Vec<QueueAccumulator> = Vec::new();
    for row in rows {
        let get = row_getter(&keys, &row.attributes);
        let Some(resolved) = resolve_messaging_span(&get, row.kind.as_deref()) else {
            continue;
        };
        add_resolved(
            &mut queues,
            EvidenceKind::Spans,
            &resolved,
            row.span_count,
            row.error_count,
            row.last_seen_unix_ms.max(0),
        );
    }
    finish(queues)
}

/// `resolveMessagingMetricDiscoveryRows`: metric query rows into the queues they name. A
/// curated broker metric's datapoints are broker evidence, any other client evidence.
pub fn resolve_messaging_metric_discovery_rows(
    rows: &[MetricDiscoveryRow],
) -> Vec<DiscoveredMessageQueue> {
    let keys = messaging_metric_resolver_input_attributes();
    let mut queues: Vec<QueueAccumulator> = Vec::new();
    for row in rows {
        let get = row_getter(&keys, &row.attributes);
        let Some(resolved) = resolve_messaging_metric_datapoint(&row.name, &get) else {
            continue;
        };
        let kind = if message_queue_metric_descriptors_by_name(&row.name).is_empty() {
            EvidenceKind::ClientMetrics
        } else {
            EvidenceKind::BrokerMetrics
        };
        add_resolved(
            &mut queues,
            kind,
            &resolved,
            row.point_count,
            0,
            row.last_seen_unix_ms.max(0),
        );
    }
    finish(queues)
}

/// `mergeDiscoveredMessageQueues`: queues from several sources merged into one entry per
/// identity - every kind of evidence summed, the newest time kept, the system folded to the
/// most specific, the spelling and address the most evidence carried. Busiest first.
pub fn merge_discovered_message_queues(
    lists: &[Vec<DiscoveredMessageQueue>],
) -> Vec<DiscoveredMessageQueue> {
    let mut queues: Vec<QueueAccumulator> = Vec::new();
    for discovered in lists.iter().flatten() {
        if discovered.identifier.is_empty() {
            continue;
        }
        let weight = discovered_message_queue_evidence_count(discovered);
        let queue = queue_for(&mut queues, &discovered.identity, &discovered.identifier);
        *queue.systems.entry(discovered.system.clone()).or_default() += weight;
        *queue
            .destinations
            .entry(discovered.destination.clone())
            .or_default() += weight;
        for (kind, source) in [
            (EvidenceKind::Spans, &discovered.spans),
            (EvidenceKind::BrokerMetrics, &discovered.broker_metrics),
            (EvidenceKind::ClientMetrics, &discovered.client_metrics),
        ] {
            let Some(source) = source else {
                continue;
            };
            let target = queue.evidence.entry(kind).or_default();
            target.count += source.count;
            target.error_count += source.error_count;
            target.directions.publish += source.directions.publish;
            target.directions.consume += source.directions.consume;
            target.directions.settle += source.directions.settle;
            target.directions.unknown += source.directions.unknown;
            if let Some(address) = &source.broker_address {
                *target.addresses.entry(address.clone()).or_default() += source.count;
            }
            target.last_seen_ms = target
                .last_seen_ms
                .max(source.last_seen_unix_ms.unwrap_or(0));
        }
    }
    finish(queues)
}

/// `getMessageQueueMinSpans`: the spans a destination needs inside one window before traces
/// may create a queue for it on their own (`MESSAGE_QUEUE_MIN_SPANS`, default 3, at least 1).
pub fn message_queue_min_spans(raw: Option<&str>) -> i64 {
    read_integer_setting(raw, DEFAULT_MESSAGE_QUEUE_MIN_SPANS, 1)
}

/// `MessageQueueService.getAutoCreateBudget`: how many discovered queues a project may hold
/// before discovery makes no more on its own (`MESSAGE_QUEUE_AUTO_CREATE_BUDGET`, default
/// 500, at least 0; 0 turns auto-creation off).
pub fn message_queue_auto_create_budget(raw: Option<&str>) -> i64 {
    read_integer_setting(raw, DEFAULT_MESSAGE_QUEUE_AUTO_CREATE_BUDGET, 0)
}

/// `readIntegerEnv`: unset, blank or not a whole number is the default, below the floor the
/// floor.
pub fn read_integer_setting(raw: Option<&str>, default: i64, min: i64) -> i64 {
    let Some(raw) = raw.filter(|raw| !text::trim(raw).is_empty()) else {
        return default;
    };
    match text::js_number(raw) {
        Some(parsed) if parsed.is_finite() && parsed.fract() == 0.0 => (parsed as i64).max(min),
        _ => default,
    }
}

/// `spansMeetMinimum`.
fn spans_meet_minimum(discovered: &DiscoveredMessageQueue, min_spans: i64) -> bool {
    let minimum = min_spans.max(1);
    discovered
        .spans
        .as_ref()
        .is_some_and(|spans| i64::try_from(spans.count).unwrap_or(i64::MAX) >= minimum)
}

/// `isMessageQueueAutoCreateCandidate`: at least `min_spans` spans in the window, or any
/// curated broker metric datapoint. Client metrics alone never create one.
pub fn is_message_queue_auto_create_candidate(
    discovered: &DiscoveredMessageQueue,
    min_spans: i64,
) -> bool {
    discovered.broker_metrics.is_some() || spans_meet_minimum(discovered, min_spans)
}

/// `getMessageQueueCreationSource`: "traces" when its spans meet the minimum, else
/// "broker-metrics" when the broker reported it.
pub fn message_queue_creation_source(
    discovered: &DiscoveredMessageQueue,
    min_spans: i64,
) -> &'static str {
    if !spans_meet_minimum(discovered, min_spans) && discovered.broker_metrics.is_some() {
        "broker-metrics"
    } else {
        "traces"
    }
}

/// `getDiscoveredMessageQueueBrokerAddress`: the address the application's own evidence named
/// (its spans', else its client metrics'), else the broker metrics', else none.
pub fn discovered_message_queue_broker_address(
    discovered: &DiscoveredMessageQueue,
) -> Option<String> {
    [
        &discovered.spans,
        &discovered.client_metrics,
        &discovered.broker_metrics,
    ]
    .iter()
    .find_map(|evidence| {
        evidence
            .as_ref()
            .and_then(|evidence| evidence.broker_address.clone())
            .filter(|address| !address.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::MessageQueueIdentity;
    use crate::resolver::{MessagingDirection, ResolvedMessagingDestination};
    use std::collections::HashMap;

    #[test]
    fn auto_create_budget_invalid_resolved_and_empty_identifier_edges() {
        assert_eq!(
            message_queue_auto_create_budget(None),
            DEFAULT_MESSAGE_QUEUE_AUTO_CREATE_BUDGET
        );
        assert_eq!(message_queue_auto_create_budget(Some("0")), 0);
        assert_eq!(message_queue_auto_create_budget(Some("-5")), 0);
        assert_eq!(message_queue_auto_create_budget(Some("25")), 25);
        assert_eq!(
            message_queue_auto_create_budget(Some("not-an-int")),
            DEFAULT_MESSAGE_QUEUE_AUTO_CREATE_BUDGET
        );

        // add_resolved skips destinations that cannot form a valid identity.
        let mut queues = Vec::new();
        let blank_dest = ResolvedMessagingDestination {
            system: "kafka".to_string(),
            destination: "   ".to_string(),
            broker_scope: String::new(),
            broker_address: None,
            direction: MessagingDirection::Publish,
            consumer_group: None,
            is_dead_letter: false,
        };
        add_resolved(&mut queues, EvidenceKind::Spans, &blank_dest, 1, 0, 100);
        assert!(queues.is_empty());

        // most_specific_system & finish fall back to identity fields when maps are empty.
        let identity = MessageQueueIdentity {
            system: "kafka".to_string(),
            broker_scope: String::new(),
            destination: "orders".to_string(),
        };
        let empty_acc = QueueAccumulator {
            identity: identity.clone(),
            identifier: "kafka||orders".to_string(),
            systems: HashMap::new(),
            destinations: HashMap::new(),
            evidence: HashMap::new(),
        };
        let finished = finish(vec![empty_acc]);
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].system, "kafka");
        assert_eq!(finished[0].destination, "orders");

        // merge_discovered_message_queues skips entries with an empty identifier.
        let skipped = DiscoveredMessageQueue {
            identity,
            identifier: String::new(),
            system: "kafka".to_string(),
            destination: "orders".to_string(),
            spans: None,
            broker_metrics: None,
            client_metrics: None,
        };
        assert!(merge_discovered_message_queues(&[vec![skipped]]).is_empty());
    }
}
