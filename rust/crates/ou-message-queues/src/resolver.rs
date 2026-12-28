//! Turning telemetry into a message queue (Node's `MessagingTelemetryResolver.ts`): the one
//! pure gate ingest (which stamps the queue's entity key on a row) and discovery (which
//! creates the queue's row) both run, so the two never disagree. [`resolve_messaging_span`]
//! answers "which destination does this messaging span publish to, consume from or settle
//! on?", [`resolve_messaging_metric_datapoint`] "which destination does this broker or
//! messaging-client datapoint describe?".
//!
//! Every messaging attribute is still "development", so real telemetry mixes five naming
//! generations and each concept is read from several keys, newest first. Span names are
//! never parsed. Conservative on purpose: anything temporary, generated or ambiguous resolves
//! to nothing, since a wrong destination makes a queue nobody has. Values are read as the
//! telemetry store keeps them (an attribute's text: a number or boolean as JavaScript writes
//! it, an array as its JSON), so a row resolved at ingest and read back from the table give
//! the same answer.

use crate::identity::{
    azure_namespace_from_host, canonicalize_broker_scope, has_control_character,
};
use crate::metric_catalog::{
    message_queue_metric_descriptors_by_name, messaging_sdk_metric_system, MetricDescriptor, Signal,
};
use crate::metric_catalog_data::MESSAGE_QUEUE_METRICS;
use crate::system::{
    is_excluded_messaging_system, messaging_broker_scope, normalize_messaging_system, BrokerScope,
};
use crate::text;

/// Which way a span's messages go (`MessagingDirection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessagingDirection {
    /// It publishes.
    Publish,
    /// It consumes.
    Consume,
    /// It settles (acknowledges).
    Settle,
    /// Nothing says.
    Unknown,
}

impl MessagingDirection {
    /// Node's name of it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Publish => "publish",
            Self::Consume => "consume",
            Self::Settle => "settle",
            Self::Unknown => "unknown",
        }
    }
}

/// What a messaging span or datapoint names (`ResolvedMessagingDestination`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMessagingDestination {
    /// The canonical system.
    pub system: String,
    /// The destination for display: its case kept, the system's normalizers applied and
    /// UUIDs templated to `{uuid}`.
    pub destination: String,
    /// "" unless the system's broker scope is an Azure namespace and an address names one.
    pub broker_scope: String,
    /// host[:port] as reported, display only.
    pub broker_address: Option<String>,
    /// Which way its messages go.
    pub direction: MessagingDirection,
    /// The consumer group or subscription, display only.
    pub consumer_group: Option<String>,
    /// The destination is a dead-letter (sub-)queue, display only.
    pub is_dead_letter: bool,
}

/// The text an attribute is kept as, or none when absent.
pub type AttributeGetter<'a> = &'a dyn Fn(&str) -> Option<String>;

/// `MESSAGE_QUEUE_DESTINATION_MAX_LENGTH`: a longer destination is no queue's name.
pub const MESSAGE_QUEUE_DESTINATION_MAX_LENGTH: usize = 255;

/// `DISPLAY_VALUE_MAX_LENGTH`.
const DISPLAY_VALUE_MAX_LENGTH: usize = 255;

/// `MESSAGING_TRIGGER_ATTRIBUTES`: the presence of any of these makes a span a candidate.
pub const MESSAGING_TRIGGER_ATTRIBUTES: [&str; 9] = [
    "messaging.system",
    "messaging.destination.name",
    "messaging.destination",
    "message_bus.destination",
    "az.namespace",
    "azure.resource_provider.namespace",
    "aws.sqs.queue.url",
    "aws.queue_url",
    "aws.sns.topic.arn",
];

/// `MESSAGING_SYSTEM_ATTRIBUTE`.
pub const MESSAGING_SYSTEM_ATTRIBUTE: &str = "messaging.system";

/// `AZURE_RESOURCE_PROVIDER_ATTRIBUTES`.
pub const AZURE_RESOURCE_PROVIDER_ATTRIBUTES: [&str; 2] =
    ["az.namespace", "azure.resource_provider.namespace"];

/// `AZURE_PROVIDER_SYSTEMS`: the resource provider namespaces that name a messaging service.
fn azure_provider_system(lower: &str) -> Option<&'static str> {
    match lower {
        "microsoft.servicebus" => Some("servicebus"),
        "microsoft.eventhub" => Some("eventhubs"),
        _ => None,
    }
}

/// `AZURE_MESSAGING_PROVIDER_NAMESPACES`, sorted.
pub const AZURE_MESSAGING_PROVIDER_NAMESPACES: [&str; 2] =
    ["microsoft.eventhub", "microsoft.servicebus"];

const AZURE_LEGACY_COMPONENT_ATTRIBUTE: &str = "component";
const AZURE_LEGACY_COMPONENT_EVIDENCE: [&str; 2] = ["message_bus.destination", "peer.address"];

/// `RPC_SYSTEM_ATTRIBUTES`.
pub const RPC_SYSTEM_ATTRIBUTES: [&str; 2] = ["rpc.system", "rpc.system.name"];
const RPC_SERVICE_ATTRIBUTE: &str = "rpc.service";

/// `MESSAGING_DESTINATION_ATTRIBUTES`: the template first, then the name, the consumer-side
/// names of 1.17-1.20, the pre-1.17 name and the Azure SDKs' legacy key.
pub const MESSAGING_DESTINATION_ATTRIBUTES: [&str; 6] = [
    "messaging.destination.template",
    "messaging.destination.name",
    "messaging.source.template",
    "messaging.source.name",
    "messaging.destination",
    "message_bus.destination",
];

/// `MESSAGING_TEMPORARY_FLAG_ATTRIBUTES`. The pre-1.17 `messaging.temp_destination` is not
/// read: pika sets it on every publish.
pub const MESSAGING_TEMPORARY_FLAG_ATTRIBUTES: [&str; 4] = [
    "messaging.destination.temporary",
    "messaging.destination.anonymous",
    "messaging.source.temporary",
    "messaging.source.anonymous",
];

/// `SQS_QUEUE_URL_ATTRIBUTES`.
pub const SQS_QUEUE_URL_ATTRIBUTES: [&str; 2] = ["aws.sqs.queue.url", "aws.queue_url"];

/// `SQS_QUEUE_URL_FALLBACK_ATTRIBUTES`: keys that hold a queue URL only in some
/// instrumentations, so they count only when they are one.
const SQS_QUEUE_URL_FALLBACK_ATTRIBUTES: [&str; 3] =
    ["messaging.url", "server.address", "net.peer.name"];

/// `SNS_TOPIC_ARN_ATTRIBUTES`.
pub const SNS_TOPIC_ARN_ATTRIBUTES: [&str; 1] = ["aws.sns.topic.arn"];

/// `RABBITMQ_ROUTING_KEY_ATTRIBUTES`.
pub const RABBITMQ_ROUTING_KEY_ATTRIBUTES: [&str; 2] = [
    "messaging.rabbitmq.destination.routing_key",
    "messaging.rabbitmq.routing_key",
];

/// `MESSAGING_PROTOCOL_NAME_ATTRIBUTE`: RabbitMQ.Client for .NET stamps "amqp" here.
pub const MESSAGING_PROTOCOL_NAME_ATTRIBUTE: &str = "network.protocol.name";
const RABBITMQ_DOTNET_CLIENT_PROTOCOL: &str = "amqp";

/// An address key and its port key (`MessagingAddressAttribute`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressAttribute {
    /// The address's key.
    pub address: &'static str,
    /// Its port's key, when it has one.
    pub port: Option<&'static str>,
}

/// `MESSAGING_ADDRESS_ATTRIBUTES`: the broker's address, display only.
pub const MESSAGING_ADDRESS_ATTRIBUTES: [AddressAttribute; 7] = [
    AddressAttribute {
        address: "server.address",
        port: Some("server.port"),
    },
    AddressAttribute {
        address: "net.peer.name",
        port: Some("net.peer.port"),
    },
    AddressAttribute {
        address: "network.peer.address",
        port: Some("network.peer.port"),
    },
    AddressAttribute {
        address: "net.sock.peer.addr",
        port: None,
    },
    AddressAttribute {
        address: "server.socket.address",
        port: None,
    },
    AddressAttribute {
        address: "peer.address",
        port: None,
    },
    AddressAttribute {
        address: "messaging.url",
        port: None,
    },
];

/// `MESSAGING_BROKER_SCOPE_ADDRESS_ATTRIBUTES`: where an Azure namespace-scoped span names its
/// namespace's host.
pub const MESSAGING_BROKER_SCOPE_ADDRESS_ATTRIBUTES: [&str; 4] = [
    "server.address",
    "net.peer.name",
    "peer.address",
    "network.peer.address",
];

const OPERATION_TYPE_ATTRIBUTE: &str = "messaging.operation.type";
const LEGACY_OPERATION_ATTRIBUTE: &str = "messaging.operation";
const OPERATION_NAME_ATTRIBUTE: &str = "messaging.operation.name";
const RPC_METHOD_ATTRIBUTE: &str = "rpc.method";

/// `MESSAGING_DIRECTION_ATTRIBUTES`.
pub const MESSAGING_DIRECTION_ATTRIBUTES: [&str; 4] = [
    OPERATION_TYPE_ATTRIBUTE,
    LEGACY_OPERATION_ATTRIBUTE,
    OPERATION_NAME_ATTRIBUTE,
    RPC_METHOD_ATTRIBUTE,
];

/// `MESSAGING_CONSUMER_GROUP_ATTRIBUTES`.
pub const MESSAGING_CONSUMER_GROUP_ATTRIBUTES: [&str; 8] = [
    "messaging.consumer.group.name",
    "messaging.destination.subscription.name",
    "messaging.kafka.consumer.group",
    "messaging.kafka.consumer_group",
    "messaging.rocketmq.client_group",
    "messaging.eventhubs.consumer.group",
    "messaging.servicebus.destination.subscription_name",
    "messaging.servicebus.subscription_name",
];

/// `MESSAGING_RESOLVER_INPUT_ATTRIBUTES`: every key [`resolve_messaging_span`] reads, in Node's
/// order, each once - what discovery selects from each stored span and groups by.
pub fn messaging_resolver_input_attributes() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = Vec::new();
    let mut add = |list: &[&'static str]| {
        for key in list {
            if !keys.contains(key) {
                keys.push(key);
            }
        }
    };
    add(&MESSAGING_TRIGGER_ATTRIBUTES);
    add(&[MESSAGING_SYSTEM_ATTRIBUTE]);
    add(&AZURE_RESOURCE_PROVIDER_ATTRIBUTES);
    add(&[AZURE_LEGACY_COMPONENT_ATTRIBUTE]);
    add(&AZURE_LEGACY_COMPONENT_EVIDENCE);
    add(&RPC_SYSTEM_ATTRIBUTES);
    add(&[RPC_SERVICE_ATTRIBUTE]);
    add(&MESSAGING_DESTINATION_ATTRIBUTES);
    add(&MESSAGING_TEMPORARY_FLAG_ATTRIBUTES);
    add(&SQS_QUEUE_URL_ATTRIBUTES);
    add(&SQS_QUEUE_URL_FALLBACK_ATTRIBUTES);
    add(&SNS_TOPIC_ARN_ATTRIBUTES);
    add(&RABBITMQ_ROUTING_KEY_ATTRIBUTES);
    add(&[MESSAGING_PROTOCOL_NAME_ATTRIBUTE]);
    let addresses: Vec<&'static str> = MESSAGING_ADDRESS_ATTRIBUTES
        .iter()
        .flat_map(|attribute| std::iter::once(attribute.address).chain(attribute.port))
        .collect();
    add(&addresses);
    add(&MESSAGING_BROKER_SCOPE_ADDRESS_ATTRIBUTES);
    add(&MESSAGING_DIRECTION_ATTRIBUTES);
    add(&MESSAGING_CONSUMER_GROUP_ATTRIBUTES);
    keys
}

/// `MESSAGE_QUEUE_METRIC_ADDRESS_ATTRIBUTES`: the reporting broker of a curated metric, when a
/// Prometheus scrape stamps its target on the resource.
pub const MESSAGE_QUEUE_METRIC_ADDRESS_ATTRIBUTES: [AddressAttribute; 1] = [AddressAttribute {
    address: "resource.server.address",
    port: Some("resource.server.port"),
}];

/// `MESSAGING_METRIC_RESOLVER_INPUT_ATTRIBUTES`: every key
/// [`resolve_messaging_metric_datapoint`] reads to find a datapoint's queue - the span keys,
/// each curated metric's destination, scope and required keys, and the reporting broker's
/// address. What discovery groups by.
pub fn messaging_metric_resolver_input_attributes() -> Vec<&'static str> {
    let mut keys = messaging_resolver_input_attributes();
    let mut add = |key: &'static str| {
        if !keys.contains(&key) {
            keys.push(key);
        }
    };
    for descriptor in &MESSAGE_QUEUE_METRICS {
        descriptor
            .destination_attributes
            .iter()
            .for_each(|key| add(key));
        descriptor.scope_attributes.iter().for_each(|key| add(key));
        descriptor
            .required_attributes
            .iter()
            .for_each(|(key, _)| add(key));
    }
    for attribute in MESSAGE_QUEUE_METRIC_ADDRESS_ATTRIBUTES {
        add(attribute.address);
        if let Some(port) = attribute.port {
            add(port);
        }
    }
    keys
}

/// `MESSAGE_QUEUE_METRIC_EXCLUDED_SERIES_ATTRIBUTES`: the keys that mark a curated metric's
/// finer-grained repeat - read only to drop a datapoint, never grouped by.
pub fn message_queue_metric_excluded_series_attributes() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = Vec::new();
    for descriptor in &MESSAGE_QUEUE_METRICS {
        for key in descriptor.exclude_series_with_attributes {
            if !keys.contains(key) {
                keys.push(key);
            }
        }
    }
    keys
}

// ---- reading attributes ------------------------------------------------------------------

/// `readText`: the attribute's text, trimmed; none when absent or blank.
fn read_text(get: AttributeGetter, key: &str) -> Option<String> {
    let value = get(key)?;
    let trimmed = text::trim(&value);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// `readFirstText`: the first of `keys` there.
fn read_first_text(get: AttributeGetter, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| read_text(get, key))
}

/// `AZURE_PROVIDER_TRIGGER_MAX_LENGTH`.
const AZURE_PROVIDER_TRIGGER_MAX_LENGTH: usize = 32;

/// `isTriggerValue`: present with something in it - an Azure resource provider key only when
/// it names a messaging provider.
fn is_trigger_value(key: &str, value: Option<String>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let trimmed = text::trim(&value);
    if !AZURE_RESOURCE_PROVIDER_ATTRIBUTES.contains(&key) {
        return !trimmed.is_empty();
    }
    trimmed.encode_utf16().count() <= AZURE_PROVIDER_TRIGGER_MAX_LENGTH
        && azure_provider_system(&trimmed.to_lowercase()).is_some()
}

/// `hasMessagingTrigger`: whether a row's attributes carry a messaging trigger - the cheap
/// gate ingest runs on every span before anything else.
pub fn has_messaging_trigger(get: AttributeGetter) -> bool {
    MESSAGING_TRIGGER_ATTRIBUTES
        .iter()
        .any(|key| is_trigger_value(key, get(key)))
}

// ---- span kind ------------------------------------------------------------------------------

/// A span's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpanKind {
    Internal,
    Server,
    Client,
    Producer,
    Consumer,
}

/// `normalizeSpanKind`: a span's kind from the text kept for it - a run of ASCII digits is the
/// OTLP number it names (1 internal ... 5 consumer), any other text a name, "SPAN_KIND_"
/// optional, any case.
fn normalize_span_kind(kind: Option<&str>) -> Option<SpanKind> {
    let trimmed = text::trim(kind?);
    if !trimmed.is_empty() && trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        let number = trimmed.trim_start_matches('0');
        return match number {
            "1" => Some(SpanKind::Internal),
            "2" => Some(SpanKind::Server),
            "3" => Some(SpanKind::Client),
            "4" => Some(SpanKind::Producer),
            "5" => Some(SpanKind::Consumer),
            _ => None,
        };
    }
    let upper = trimmed.to_uppercase();
    match upper.strip_prefix("SPAN_KIND_").unwrap_or(&upper) {
        "INTERNAL" => Some(SpanKind::Internal),
        "SERVER" => Some(SpanKind::Server),
        "CLIENT" => Some(SpanKind::Client),
        "PRODUCER" => Some(SpanKind::Producer),
        "CONSUMER" => Some(SpanKind::Consumer),
        _ => None,
    }
}

// ---- system -----------------------------------------------------------------------------------

/// `resolveSystem`: `messaging.system`; the Azure resource provider; the Azure legacy
/// `component` beside its other legacy keys; an AWS SDK span naming SQS or SNS; the SQS queue
/// URL or SNS topic ARN keys. An excluded `messaging.system` stops here; a malformed one falls
/// through to the other evidence.
fn resolve_system(get: AttributeGetter) -> Option<String> {
    if let Some(raw) = read_text(get, MESSAGING_SYSTEM_ATTRIBUTE) {
        if is_excluded_messaging_system(&raw) {
            return None;
        }
        if let Some(normalized) = normalize_messaging_system(&raw) {
            return Some(normalized);
        }
    }
    if let Some(system) = read_first_text(get, &AZURE_RESOURCE_PROVIDER_ATTRIBUTES)
        .and_then(|provider| azure_provider_system(&provider.to_lowercase()))
    {
        return Some(system.to_string());
    }
    let component = read_text(get, AZURE_LEGACY_COMPONENT_ATTRIBUTE).map(|c| c.to_lowercase());
    if let Some(system) = component
        .as_deref()
        .filter(|component| matches!(*component, "servicebus" | "eventhubs"))
    {
        if read_first_text(get, &AZURE_LEGACY_COMPONENT_EVIDENCE).is_some() {
            return Some(system.to_string());
        }
    }
    let rpc_system = read_first_text(get, &RPC_SYSTEM_ATTRIBUTES);
    if rpc_system.is_some_and(|system| system.to_lowercase() == "aws-api") {
        let service = read_text(get, RPC_SERVICE_ATTRIBUTE).map(|s| s.to_lowercase());
        let system = match service.as_deref() {
            Some("sqs" | "amazonsqs") => Some("aws_sqs"),
            Some("sns" | "amazonsns") => Some("aws.sns"),
            _ => None,
        };
        if let Some(system) = system {
            return Some(system.to_string());
        }
    }
    if read_first_text(get, &SQS_QUEUE_URL_ATTRIBUTES).is_some() {
        return Some("aws_sqs".to_string());
    }
    if read_first_text(get, &SNS_TOPIC_ARN_ATTRIBUTES).is_some() {
        return Some("aws.sns".to_string());
    }
    None
}

// ---- temporary destinations --------------------------------------------------------------

/// `isTrueFlag`.
fn is_true_flag(value: Option<String>) -> bool {
    value.is_some_and(|value| text::trim(&value).to_lowercase() == "true")
}

/// `hasTemporaryFlag`.
fn has_temporary_flag(get: AttributeGetter) -> bool {
    MESSAGING_TEMPORARY_FLAG_ATTRIBUTES
        .iter()
        .any(|key| is_true_flag(get(key)))
}

/// `PLACEHOLDER_DESTINATIONS`: names instrumentations emit instead of a destination.
const PLACEHOLDER_DESTINATIONS: [&str; 7] = [
    "(temporary)",
    "(anonymous)",
    "<generated>",
    "<default>",
    "unknown",
    "aws:sqs",
    "-namespaceonlymetric-",
];

/// `isScrubbedValue`: what OneUptime's scrubbers leave of a whole value - "[REDACTED]",
/// "[HASHED:<hex>]", a mask of asterisks.
fn is_scrubbed_value(lower: &str) -> bool {
    if lower == "[redacted]" {
        return true;
    }
    if let Some(hex) = lower
        .strip_prefix("[hashed:")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        if !hex.is_empty()
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return true;
        }
    }
    !lower.is_empty() && lower.chars().all(|c| c == '*')
}

/// A UUID's 36 characters at `text`, any case.
fn is_uuid(text: &[u8]) -> bool {
    text.len() == 36
        && text.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `CANONICAL_UUID_PATTERN`: a bare UUID.
fn is_canonical_uuid(value: &str) -> bool {
    is_uuid(value.as_bytes())
}

/// `templateDestination`: each UUID is `{uuid}`, so a per-request queue keys one queue.
fn template_destination(destination: &str) -> String {
    let bytes = destination.as_bytes();
    let mut out = String::with_capacity(destination.len());
    let mut at = 0usize;
    while at < bytes.len() {
        if at + 36 <= bytes.len() && is_uuid(&bytes[at..at + 36]) {
            out.push_str("{uuid}");
            at += 36;
            continue;
        }
        let Some(character) = destination[at..].chars().next() else {
            break;
        };
        out.push(character);
        at += character.len_utf8();
    }
    out
}

/// `RABBITMQ_ANONYMOUS_QUEUE_PATTERN` (`\.anonymous\.[A-Za-z0-9_-]{22}$`).
fn is_rabbitmq_anonymous_queue(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 11 + 22 {
        return false;
    }
    let (head, tail) = bytes.split_at(bytes.len() - 22);
    head.ends_with(b".anonymous.")
        && tail
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

/// A NewId in lowercase z-base-32: 26 characters of `ybndrfg8ejkmcpqxot1uwisza345h769`.
fn is_z_base_32_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|b| b"ybndrfg8ejkmcpqxot1uwisza345h769".contains(&b))
}

/// `isMassTransitProcessEndpoint`: MassTransit's per-process endpoints,
/// `{machine}_{process}_{tag}_{id}` and `instance_{id}` / `instance-{id}`, on the lowercased
/// name.
fn is_masstransit_process_endpoint(lower: &str) -> bool {
    if lower.encode_utf16().count() > MESSAGE_QUEUE_DESTINATION_MAX_LENGTH {
        return false;
    }
    if let Some(id) = lower
        .strip_prefix("instance_")
        .or_else(|| lower.strip_prefix("instance-"))
    {
        if is_z_base_32_id(id) {
            return true;
        }
    }
    // `^[a-z0-9]+_[a-z0-9]+_.+_<id>$`, where `.` is no line terminator.
    let Some(split) = lower.len().checked_sub(26) else {
        return false;
    };
    let (Some(head), Some(id)) = (lower.get(..split), lower.get(split..)) else {
        return false;
    };
    let Some(head) = head.strip_suffix('_') else {
        return false;
    };
    if !is_z_base_32_id(id) {
        return false;
    }
    let mut parts = head.splitn(3, '_');
    let machine = parts.next().unwrap_or_default();
    let process = parts.next().unwrap_or_default();
    let tag = parts.next().unwrap_or_default();
    let alphanumeric = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    };
    alphanumeric(machine)
        && alphanumeric(process)
        && !tag.is_empty()
        && !tag.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// `SNS_PHONE_NUMBER_PATTERN` (`^\+[0-9][0-9 ().-]{4,}$`).
fn is_phone_number(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('+') else {
        return false;
    };
    let mut characters = rest.chars();
    let starts_with_digit = characters.next().is_some_and(|c| c.is_ascii_digit());
    let tail: Vec<char> = characters.collect();
    starts_with_digit
        && tail.len() >= 4
        && tail
            .iter()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '(' | ')' | '.' | '-'))
}

/// `isNameOrChild`.
fn is_name_or_child(value: &str, names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| value == *name || value.starts_with(&format!("{name}.")))
}

/// `isTemporaryMessagingDestination`: whether a destination (normalized for its system) is
/// temporary, generated or a placeholder rather than a queue. Case aside; true for a blank one.
pub fn is_temporary_messaging_destination(system: &str, destination: &str) -> bool {
    let value = text::trim(destination);
    if value.is_empty() {
        return true;
    }
    let lower = value.to_lowercase();
    if PLACEHOLDER_DESTINATIONS.contains(&lower.as_str())
        || is_scrubbed_value(&lower)
        || is_canonical_uuid(value)
        || lower.starts_with("temp-queue://")
        || lower.starts_with("temp-topic://")
    {
        return true;
    }
    match normalize_messaging_system(system).as_deref() {
        Some("rabbitmq") => {
            ["amq.gen-", "spring.gen-", "amq.rabbitmq.reply-to"]
                .iter()
                .any(|prefix| lower.starts_with(prefix))
                || is_rabbitmq_anonymous_queue(value)
                || is_masstransit_process_endpoint(&lower)
        }
        Some("jms" | "activemq") => {
            lower.starts_with("$tmp$")
                || lower.starts_with("activemq.advisory.")
                || is_masstransit_process_endpoint(&lower)
        }
        Some("servicebus" | "aws_sqs") => is_masstransit_process_endpoint(&lower),
        Some("nats") => is_name_or_child(&lower, &["_inbox", "$js.ack"]),
        Some("pulsar") => {
            lower.contains("/__")
                || lower == "__change_events"
                || lower.starts_with("__transaction_")
        }
        Some("aws.sns") => {
            lower == "phone_number" || lower.starts_with("phone_number:") || is_phone_number(value)
        }
        _ => false,
    }
}

// ---- per-system destination normalization ------------------------------------------------

/// A destination as its system names it (`NormalizedDestination`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedDestination {
    destination: String,
    consumer_group: Option<String>,
    is_dead_letter: bool,
}

/// `isListText`: a value naming several destinations at once.
fn is_list_text(value: &str) -> bool {
    value.starts_with('[') && value.ends_with(']')
}

/// `hasScheme`.
fn has_scheme(value: &str) -> bool {
    value.find("://").is_some_and(|at| at > 0)
}

/// `lastUrlPathSegment`: the last non-empty path segment of a URL.
fn last_url_path_segment(value: &str) -> Option<String> {
    let scheme_end = value.find("://").filter(|at| *at > 0)?;
    let mut rest = &value[scheme_end + 3..];
    for terminator in ['?', '#'] {
        if let Some(at) = rest.find(terminator) {
            rest = &rest[..at];
        }
    }
    let path_start = rest.find('/')?;
    rest[path_start + 1..]
        .split('/')
        .rfind(|segment| !text::trim(segment).is_empty())
        .map(|segment| text::trim(segment).to_string())
}

/// `isArn`.
fn is_arn(value: &str) -> bool {
    value.to_lowercase().starts_with("arn:")
}

/// `arnResource`: an ARN's resource, or none for anything else - a truncated ARN included.
fn arn_resource(value: &str) -> Option<String> {
    if !is_arn(value) {
        return None;
    }
    let resource = value.split(':').nth(5)?;
    let trimmed = text::trim(resource);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// `sqsQueueName`: a queue URL or ARN is the queue's name; a plain name stays.
fn sqs_queue_name(value: &str) -> String {
    if has_scheme(value) {
        return last_url_path_segment(value).unwrap_or_default();
    }
    if is_arn(value) {
        return arn_resource(value).unwrap_or_default();
    }
    value.to_string()
}

/// `snsTopicName`: a topic ARN is the topic's name; a name with "/" is a mobile-push endpoint.
fn sns_topic_name(value: &str) -> String {
    let name = if is_arn(value) {
        arn_resource(value).unwrap_or_default()
    } else {
        value.to_string()
    };
    if name.contains('/') {
        String::new()
    } else {
        name
    }
}

/// `pubSubResourceId`: `projects/<p>/topics/<t>` (or `subscriptions/<s>`) is its short id.
fn pubsub_resource_id(value: &str) -> String {
    // `(?:^|/)projects/[^/]+/(?:topics|subscriptions)/([^/]+)$`
    let segments: Vec<&str> = value.split('/').collect();
    let count = segments.len();
    if count >= 4 {
        let (projects, project, kind, id) = (
            segments[count - 4],
            segments[count - 3],
            segments[count - 2],
            segments[count - 1],
        );
        if projects == "projects"
            && !project.is_empty()
            && matches!(kind, "topics" | "subscriptions")
            && !id.is_empty()
        {
            return id.to_string();
        }
    }
    value.to_string()
}

/// `splitAzureEntityPath`: a Service Bus / Event Hubs entity path, its dead-letter and
/// consumer parts split off whatever their case.
fn split_azure_entity_path(value: &str) -> NormalizedDestination {
    let mut entity = value.to_string();
    let mut is_dead_letter = false;
    let mut consumer_group = None;
    for marker in ["/$transfer/$deadletterqueue", "/$deadletterqueue"] {
        if let Some(at) = find_ignoring_case(&entity, marker) {
            entity.truncate(at);
            is_dead_letter = true;
            break;
        }
    }
    for marker in ["/subscriptions/", "/consumergroups/"] {
        if let Some(at) = find_ignoring_case(&entity, marker) {
            let rest = &entity[at + marker.len()..];
            let group = text::trim(rest.split('/').next().unwrap_or_default());
            consumer_group = (!group.is_empty()).then(|| group.to_string());
            entity.truncate(at);
            break;
        }
    }
    NormalizedDestination {
        destination: entity,
        consumer_group,
        is_dead_letter,
    }
}

/// Where `needle` (lowercase ASCII) first is in `haystack`, case aside - as Node finds it in
/// the lowercased text, at the same index while the text before it lowercases to its own
/// length.
fn find_ignoring_case(haystack: &str, needle: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let needle = needle.as_bytes();
    (0..=bytes.len().checked_sub(needle.len())?).find(|&at| {
        haystack.is_char_boundary(at)
            && bytes[at..at + needle.len()]
                .iter()
                .zip(needle)
                .all(|(byte, wanted)| byte.to_ascii_lowercase() == *wanted)
    })
}

/// `pulsarTopic`: a partition folds into its topic, and a name without a domain is expanded
/// as Pulsar does.
fn pulsar_topic(value: &str) -> String {
    let topic = strip_pulsar_partition(value);
    if topic.contains("://") {
        return topic.to_string();
    }
    if !topic.contains('/') {
        return format!("persistent://public/default/{topic}");
    }
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() == 3 && parts.iter().all(|part| !part.is_empty()) {
        return format!("persistent://{topic}");
    }
    topic.to_string()
}

/// `PULSAR_PARTITION_SUFFIX_PATTERN` (`-partition-\d+$`) removed.
fn strip_pulsar_partition(value: &str) -> &str {
    let digits = value.bytes().rev().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return value;
    }
    value[..value.len() - digits]
        .strip_suffix("-partition-")
        .unwrap_or(value)
}

/// `stripJmsPrefix`: "queue://orders" and "topic://orders" name "orders".
fn strip_jms_prefix(value: &str) -> &str {
    let lower = value.to_lowercase();
    for prefix in ["queue://", "topic://"] {
        if lower.starts_with(prefix) && value.is_char_boundary(prefix.len()) {
            return &value[prefix.len()..];
        }
    }
    value
}

/// `isActiveMqDeadLetterQueue`.
fn is_activemq_dead_letter_queue(value: &str) -> bool {
    let lower = value.to_lowercase();
    lower == "activemq.dlq" || lower.starts_with("dlq.")
}

/// `isRabbitMqDefaultExchange`: "", "amq.default" and "<default>".
fn is_rabbitmq_default_exchange(value: &str) -> bool {
    matches!(
        text::trim(value).to_lowercase().as_str(),
        "" | "amq.default" | "<default>"
    )
}

/// What parsing a RabbitMQ name needs to know of its span (`RabbitMqNaming`).
struct RabbitMqNaming<'a> {
    routing_key: Option<String>,
    consumer_side: bool,
    routing_key_reported: bool,
    has_joined_naming: &'a dyn Fn() -> bool,
}

/// `rabbitMqCommaName`: aio-pika's `{exchange},{routing key}`.
fn rabbitmq_comma_name(value: &str, routing_key: Option<&str>) -> String {
    let parts: Vec<&str> = value.split(',').collect();
    if parts.len() != 2 {
        return value.to_string();
    }
    let exchange = text::trim(parts[0]);
    let key = text::trim(parts[1]);
    if let Some(routing_key) = routing_key {
        if !key.is_empty() && key != routing_key {
            return value.to_string();
        }
    }
    if is_rabbitmq_default_exchange(exchange) {
        if !key.is_empty() {
            key.to_string()
        } else {
            routing_key.unwrap_or_default().to_string()
        }
    } else {
        exchange.to_string()
    }
}

/// `isJoinedRabbitMqConsumerName`.
fn is_joined_rabbitmq_consumer_name(middle: &str, naming: &RabbitMqNaming<'_>) -> bool {
    if !naming.consumer_side {
        return false;
    }
    match &naming.routing_key {
        Some(routing_key) => routing_key == middle,
        None => (naming.has_joined_naming)(),
    }
}

/// `rabbitMqQueue`: a RabbitMQ destination, where one name and semconv 1.30's joined
/// `{exchange}:{routing key}[:{queue}]` meet. A consumer resolves to its queue, a producer to
/// its exchange.
fn rabbitmq_queue(value: &str, naming: &RabbitMqNaming<'_>) -> String {
    let routing_key = naming.routing_key.as_deref();
    if is_rabbitmq_default_exchange(value) {
        return routing_key.unwrap_or_default().to_string();
    }
    if !value.contains(':') {
        return rabbitmq_comma_name(value, routing_key);
    }
    let mut parts: Vec<String> = value
        .split(':')
        .map(|part| text::trim(part).to_string())
        .collect();
    if parts.len() == 3 {
        let (exchange, key, queue) = (parts[0].clone(), parts[1].clone(), parts[2].clone());
        if !queue.is_empty() {
            return if is_joined_rabbitmq_consumer_name(&key, naming) {
                queue
            } else {
                value.to_string()
            };
        }
        parts = vec![exchange, key];
    }
    if parts.len() != 2 {
        return value.to_string();
    }
    let (first, second) = (parts[0].as_str(), parts[1].as_str());
    if second.is_empty() {
        return if is_rabbitmq_default_exchange(first) {
            routing_key.unwrap_or_default().to_string()
        } else {
            first.to_string()
        };
    }
    if is_rabbitmq_default_exchange(first) {
        return if routing_key.is_none() || routing_key == Some(second) {
            second.to_string()
        } else {
            value.to_string()
        };
    }
    if let Some(routing_key) = routing_key {
        if naming.consumer_side {
            return if routing_key == second || routing_key == first {
                second.to_string()
            } else {
                value.to_string()
            };
        }
        return if routing_key == second {
            first.to_string()
        } else {
            value.to_string()
        };
    }
    if naming.consumer_side {
        return if (naming.has_joined_naming)() {
            second.to_string()
        } else {
            value.to_string()
        };
    }
    if naming.routing_key_reported {
        return value.to_string();
    }
    if (naming.has_joined_naming)() {
        first.to_string()
    } else {
        value.to_string()
    }
}

/// `normalizeDestinationForSystem`.
fn normalize_destination_for_system(
    system: &str,
    raw: &str,
    rabbitmq_naming: Option<&RabbitMqNaming<'_>>,
) -> Option<NormalizedDestination> {
    let mut value = text::trim(raw).to_string();
    if value.is_empty() || is_list_text(&value) || is_scrubbed_value(&value.to_lowercase()) {
        return None;
    }
    let mut consumer_group = None;
    let mut is_dead_letter = false;
    match system {
        "rabbitmq" => {
            if let Some(naming) = rabbitmq_naming {
                value = rabbitmq_queue(&value, naming);
            }
        }
        "aws_sqs" => value = sqs_queue_name(&value),
        "aws.sns" => value = sns_topic_name(&value),
        "gcp_pubsub" => value = pubsub_resource_id(&value),
        "servicebus" | "eventhubs" => {
            let path = split_azure_entity_path(&value);
            value = path.destination;
            consumer_group = path.consumer_group;
            is_dead_letter = path.is_dead_letter;
        }
        "pulsar" => value = pulsar_topic(&value),
        "activemq" | "jms" => {
            value = strip_jms_prefix(&value).to_string();
            is_dead_letter = is_activemq_dead_letter_queue(text::trim(&value));
        }
        "rocketmq" => is_dead_letter = value.to_lowercase().starts_with("%dlq%"),
        _ => {}
    }
    let value = text::trim(&value);
    (!value.is_empty()).then(|| NormalizedDestination {
        destination: value.to_string(),
        consumer_group,
        is_dead_letter,
    })
}

/// `clampDisplay`: a display-only value, trimmed and clamped; none when blank or when it holds
/// a control character.
fn clamp_display(value: Option<&str>) -> Option<String> {
    let trimmed = text::trim(value?);
    if trimmed.is_empty() || has_control_character(trimmed) {
        return None;
    }
    Some(first_units(trimmed, DISPLAY_VALUE_MAX_LENGTH).to_string())
}

/// The first `max` UTF-16 units of `value`, never half a character (`substring`).
fn first_units(value: &str, max: usize) -> &str {
    let mut units = 0usize;
    for (at, character) in value.char_indices() {
        units += character.len_utf16();
        if units > max {
            return &value[..at];
        }
    }
    value
}

// ---- destination selection ---------------------------------------------------------------

/// `selectDestination`: the first destination key there wins - a placeholder there means no
/// queue - then only when none is, the system's own keys.
fn select_destination(system: &str, get: AttributeGetter) -> Option<(String, bool)> {
    if let Some(generic) = read_first_text(get, &MESSAGING_DESTINATION_ATTRIBUTES) {
        return Some((generic, true));
    }
    match system {
        "aws_sqs" => {
            if let Some(url) = read_first_text(get, &SQS_QUEUE_URL_ATTRIBUTES) {
                return Some((url, false));
            }
            SQS_QUEUE_URL_FALLBACK_ATTRIBUTES.iter().find_map(|key| {
                read_text(get, key)
                    .filter(|candidate| {
                        has_scheme(candidate) && last_url_path_segment(candidate).is_some()
                    })
                    .map(|candidate| (candidate, false))
            })
        }
        "aws.sns" => read_first_text(get, &SNS_TOPIC_ARN_ATTRIBUTES).map(|arn| (arn, false)),
        "rabbitmq" => {
            read_first_text(get, &RABBITMQ_ROUTING_KEY_ATTRIBUTES).map(|key| (key, false))
        }
        _ => None,
    }
}

// ---- addresses -----------------------------------------------------------------------------

/// `validPort`: 1-65535, as `Number` reads its digits.
fn valid_port(value: Option<&str>) -> Option<String> {
    let trimmed = text::trim(value?);
    if trimmed.is_empty() || trimmed.len() > 5 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u32 = trimmed.parse().ok()?;
    (1..=65535).contains(&port).then(|| port.to_string())
}

/// `stripQuotes`.
fn strip_quotes(value: &str) -> String {
    let text = text::trim(value);
    let mut characters = text.chars();
    let stripped = match characters.next() {
        Some(first @ ('"' | '\'')) if text.len() >= 2 && text.ends_with(first) => {
            &text[1..text.len() - 1]
        }
        Some(first @ ('"' | '\'')) if text.len() == 1 && text.ends_with(first) => "",
        _ => text,
    };
    text::trim(stripped).to_string()
}

/// `isAddressList`: a JSON or Python list of addresses, not `[::1]`.
fn is_address_list(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('[') else {
        return false;
    };
    matches!(text::trim(rest).chars().next(), Some('"' | '\'' | ']'))
}

/// `parseAddress`: host[:port] out of whatever an address key holds.
fn parse_address(raw: &str) -> Option<(String, Option<String>)> {
    let mut value = text::trim(raw).to_string();
    if is_address_list(&value) {
        let inner_end = if value.ends_with(']') {
            value.len() - 1
        } else {
            value.len()
        };
        let inner = value[1..inner_end.max(1)].to_string();
        value = strip_quotes(inner.split(',').next().unwrap_or_default());
    }
    if let Some(scheme_end) = value.find("://").filter(|at| *at > 0) {
        value = value[scheme_end + 3..].to_string();
        for terminator in ['/', '?', '#'] {
            if let Some(at) = value.find(terminator) {
                value.truncate(at);
            }
        }
    } else {
        if value.contains(',') {
            value = value.split(',').next().unwrap_or_default().to_string();
        }
        if let Some(slash) = value.find('/') {
            value.truncate(slash);
        }
    }
    if let Some(at) = value.rfind('@') {
        value = value[at + 1..].to_string();
    }
    let value = text::trim(&value).to_string();
    if value.is_empty() {
        return None;
    }
    if value.starts_with('[') {
        let close = value.find(']').filter(|close| *close > 1)?;
        let rest = &value[close + 1..];
        return Some((
            value[..=close].to_string(),
            rest.strip_prefix(':')
                .and_then(|port| valid_port(Some(port))),
        ));
    }
    match (value.find(':'), value.rfind(':')) {
        (Some(first), Some(last)) if first == last => {
            let host = text::trim(&value[..first]);
            (!host.is_empty()).then(|| (host.to_string(), valid_port(Some(&value[first + 1..]))))
        }
        // No port, or a bare IPv6 literal.
        _ => Some((value, None)),
    }
}

/// `formatAddress`.
fn format_address(host: &str, port: Option<&str>) -> String {
    match port {
        None | Some("") => host.to_string(),
        Some(port) if host.contains(':') && !host.starts_with('[') => format!("[{host}]:{port}"),
        Some(port) => format!("{host}:{port}"),
    }
}

/// `resolveBrokerAddress`: the first address there, with its port.
fn resolve_broker_address(get: AttributeGetter, attributes: &[AddressAttribute]) -> Option<String> {
    for attribute in attributes {
        let Some(raw) = read_text(get, attribute.address) else {
            continue;
        };
        let Some((host, port)) = parse_address(&raw) else {
            continue;
        };
        let port = port.or_else(|| {
            attribute
                .port
                .and_then(|key| valid_port(read_text(get, key).as_deref()))
        });
        return clamp_display(Some(&format_address(&host, port.as_deref())));
    }
    None
}

/// `resolveBrokerScope`: the Azure namespace a namespace-scoped system's span was sent to.
fn resolve_broker_scope(system: &str, get: AttributeGetter) -> String {
    if messaging_broker_scope(system) != BrokerScope::AzureNamespace {
        return String::new();
    }
    MESSAGING_BROKER_SCOPE_ADDRESS_ATTRIBUTES
        .iter()
        .find_map(|key| {
            let raw = read_text(get, key)?;
            let (host, _) = parse_address(&raw)?;
            azure_namespace_from_host(&host)
        })
        .unwrap_or_default()
}

// ---- direction -----------------------------------------------------------------------------

/// `OPERATION_TYPE_DIRECTIONS`.
fn operation_type_direction(value: &str) -> Option<MessagingDirection> {
    match value {
        "send" | "publish" | "create" => Some(MessagingDirection::Publish),
        "receive" | "process" | "deliver" => Some(MessagingDirection::Consume),
        "settle" => Some(MessagingDirection::Settle),
        _ => None,
    }
}

/// `OPERATION_NAME_DIRECTIONS`.
fn operation_name_direction(value: &str) -> Option<MessagingDirection> {
    match value {
        "send"
        | "publish"
        | "schedule"
        | "publish_input"
        | "publish_batch_input"
        | "create"
        | "event" => Some(MessagingDirection::Publish),
        "poll" | "receive" | "fetch" | "fetch (empty)" | "peek" | "receive_deferred"
        | "subscribe" | "deliver" | "consume" | "process" => Some(MessagingDirection::Consume),
        "ack" | "nack" | "modack" | "reject" | "complete" | "abandon" | "defer" | "dead_letter"
        | "delete" | "commit" | "checkpoint" | "term" | "nak" | "in-progress" => {
            Some(MessagingDirection::Settle)
        }
        _ => None,
    }
}

/// `AWS_RPC_METHOD_DIRECTIONS`.
fn aws_rpc_method_direction(value: &str) -> Option<MessagingDirection> {
    match value {
        "sendmessage" | "sendmessagebatch" | "publish" | "publishbatch" => {
            Some(MessagingDirection::Publish)
        }
        "receivemessage" => Some(MessagingDirection::Consume),
        "deletemessage"
        | "deletemessagebatch"
        | "changemessagevisibility"
        | "changemessagevisibilitybatch" => Some(MessagingDirection::Settle),
        _ => None,
    }
}

/// `resolveDirection`: `messaging.operation.type`; the span kind; the legacy
/// `messaging.operation`; `messaging.operation.name`; for SQS and SNS the AWS SDK operation.
fn resolve_direction(
    get: AttributeGetter,
    system: &str,
    kind: Option<SpanKind>,
) -> MessagingDirection {
    let lower = |key: &str| read_text(get, key).map(|value| value.to_lowercase());
    if let Some(direction) = lower(OPERATION_TYPE_ATTRIBUTE)
        .as_deref()
        .and_then(operation_type_direction)
    {
        return direction;
    }
    match kind {
        Some(SpanKind::Producer) => return MessagingDirection::Publish,
        Some(SpanKind::Consumer) => return MessagingDirection::Consume,
        _ => {}
    }
    if let Some(direction) = lower(LEGACY_OPERATION_ATTRIBUTE)
        .as_deref()
        .and_then(|value| {
            operation_type_direction(value).or_else(|| operation_name_direction(value))
        })
    {
        return direction;
    }
    if let Some(direction) = lower(OPERATION_NAME_ATTRIBUTE)
        .as_deref()
        .and_then(operation_name_direction)
    {
        return direction;
    }
    if matches!(system, "aws_sqs" | "aws.sns") {
        if let Some(direction) = read_text(get, RPC_METHOD_ATTRIBUTE)
            .map(|method| method.rsplit('/').next().unwrap_or_default().to_lowercase())
            .as_deref()
            .and_then(aws_rpc_method_direction)
        {
            return direction;
        }
    }
    MessagingDirection::Unknown
}

// ---- consumer group ------------------------------------------------------------------------

/// `resolveConsumerGroup`: the attribute keys, then the Azure entity path's, then - for
/// Pub/Sub - a consumer's destination, which is its subscription.
fn resolve_consumer_group(
    get: AttributeGetter,
    system: &str,
    direction: MessagingDirection,
    destination: &str,
    from_path: Option<&str>,
) -> Option<String> {
    if let Some(from_attribute) = read_first_text(get, &MESSAGING_CONSUMER_GROUP_ATTRIBUTES) {
        return clamp_display(Some(&from_attribute));
    }
    if from_path.is_some() {
        return clamp_display(from_path);
    }
    if system == "gcp_pubsub"
        && matches!(
            direction,
            MessagingDirection::Consume | MessagingDirection::Settle
        )
    {
        return clamp_display(Some(destination));
    }
    None
}

// ---- resolution -----------------------------------------------------------------------------

/// `finishDestination`: not temporary, no control character, UUIDs templated, not overlong.
fn finish_destination(system: &str, normalized: Option<&NormalizedDestination>) -> Option<String> {
    let normalized = normalized?;
    if has_control_character(&normalized.destination)
        || is_temporary_messaging_destination(system, &normalized.destination)
    {
        return None;
    }
    let destination = template_destination(&normalized.destination);
    (destination.encode_utf16().count() <= MESSAGE_QUEUE_DESTINATION_MAX_LENGTH)
        .then_some(destination)
}

/// What is being resolved (`MessagingSignal`): a span, or a metric datapoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Span,
    Datapoint,
}

/// `hasJoinedRabbitMqNaming`: it carries a 1.26+ operation key (a span the operation type, a
/// datapoint the operation name too), and it is not RabbitMQ.Client for .NET's, which names
/// the exchange alone.
fn has_joined_rabbitmq_naming(get: AttributeGetter, source: Source) -> bool {
    let evidence: &[&str] = match source {
        Source::Span => &[OPERATION_TYPE_ATTRIBUTE],
        Source::Datapoint => &[OPERATION_TYPE_ATTRIBUTE, OPERATION_NAME_ATTRIBUTE],
    };
    if read_first_text(get, evidence).is_none() {
        return false;
    }
    read_text(get, MESSAGING_PROTOCOL_NAME_ATTRIBUTE)
        .is_none_or(|protocol| protocol.to_lowercase() != RABBITMQ_DOTNET_CLIENT_PROTOCOL)
}

/// How to read one span's or datapoint's attributes (`AttributeResolution`).
struct AttributeResolution {
    kind: Option<SpanKind>,
    /// A datapoint's direction as its metric's name states it.
    direction_hint: MessagingDirection,
    source: Source,
    /// The system a metric's name implies, used only when it carries no `messaging.system`.
    system_hint: Option<&'static str>,
}

/// `resolveFromAttributes`.
fn resolve_from_attributes(
    get: AttributeGetter,
    resolution: &AttributeResolution,
) -> Option<ResolvedMessagingDestination> {
    if !has_messaging_trigger(get) {
        return None;
    }
    let system = resolve_system(get).or_else(|| {
        resolution
            .system_hint
            .filter(|_| read_text(get, MESSAGING_SYSTEM_ATTRIBUTE).is_none())
            .map(str::to_string)
    })?;
    if has_temporary_flag(get) {
        return None;
    }
    let (selected, parse_rabbitmq_addressing) = select_destination(&system, get)?;
    let direction = if resolution.direction_hint != MessagingDirection::Unknown {
        resolution.direction_hint
    } else {
        resolve_direction(get, &system, resolution.kind)
    };
    let joined = || has_joined_rabbitmq_naming(get, resolution.source);
    let naming = (system == "rabbitmq" && parse_rabbitmq_addressing).then(|| RabbitMqNaming {
        routing_key: read_first_text(get, &RABBITMQ_ROUTING_KEY_ATTRIBUTES),
        consumer_side: matches!(
            direction,
            MessagingDirection::Consume | MessagingDirection::Settle
        ),
        routing_key_reported: resolution.source == Source::Span,
        has_joined_naming: &joined,
    });
    let normalized = normalize_destination_for_system(&system, &selected, naming.as_ref());
    let destination = finish_destination(&system, normalized.as_ref())?;
    let normalized = normalized?;
    Some(ResolvedMessagingDestination {
        broker_scope: resolve_broker_scope(&system, get),
        broker_address: resolve_broker_address(get, &MESSAGING_ADDRESS_ATTRIBUTES),
        consumer_group: resolve_consumer_group(
            get,
            &system,
            direction,
            &destination,
            normalized.consumer_group.as_deref(),
        ),
        is_dead_letter: normalized.is_dead_letter,
        direction,
        destination,
        system,
    })
}

/// `resolveMessagingSpan`: the destination a messaging span publishes to, consumes from or
/// settles on, or none. `kind` is the text kept for its kind; a SERVER span is never a
/// queue's.
pub fn resolve_messaging_span(
    get: AttributeGetter,
    kind: Option<&str>,
) -> Option<ResolvedMessagingDestination> {
    let kind = normalize_span_kind(kind);
    if kind == Some(SpanKind::Server) {
        return None;
    }
    resolve_from_attributes(
        get,
        &AttributeResolution {
            kind,
            direction_hint: MessagingDirection::Unknown,
            source: Source::Span,
            system_hint: None,
        },
    )
}

/// `directionFromMetricName`: the words of a metric's name that say which way its messages go.
fn direction_from_metric_name(metric_name: &str) -> MessagingDirection {
    for word in metric_name.split(['.', '_', '/']) {
        match word {
            "sent" | "send" | "publish" | "published" => return MessagingDirection::Publish,
            "consumed" | "consume" | "receive" | "received" | "receiver" | "process"
            | "processed" => return MessagingDirection::Consume,
            "settle" | "settlement" => return MessagingDirection::Settle,
            _ => {}
        }
    }
    MessagingDirection::Unknown
}

/// `directionFromSignal`.
fn direction_from_signal(signal: Signal) -> MessagingDirection {
    match signal {
        Signal::Published => MessagingDirection::Publish,
        Signal::Consumed => MessagingDirection::Consume,
        _ => MessagingDirection::Unknown,
    }
}

/// `matchesRequiredAttributes`: every required attribute there with an accepted value.
fn matches_required_attributes(descriptor: &MetricDescriptor, get: AttributeGetter) -> bool {
    descriptor
        .required_attributes
        .iter()
        .all(|(key, accepted)| {
            read_text(get, key).is_some_and(|value| {
                let lower = value.to_lowercase();
                accepted
                    .iter()
                    .any(|candidate| candidate.to_lowercase() == lower)
            })
        })
}

/// `resolveCatalogDatapoint`: a curated broker metric's queue - its system's, its destination
/// keys', named exactly as the broker names it.
fn resolve_catalog_datapoint(
    descriptor: &MetricDescriptor,
    get: AttributeGetter,
) -> Option<ResolvedMessagingDestination> {
    if !matches_required_attributes(descriptor, get) {
        return None;
    }
    // A finer-grained repeat of the metric counts toward no queue.
    if read_first_text(get, descriptor.exclude_series_with_attributes).is_some() {
        return None;
    }
    let raw = read_first_text(get, descriptor.destination_attributes)?;
    // A broker names its queues exactly: no RabbitMQ exchange:key parsing.
    let normalized = normalize_destination_for_system(descriptor.system, &raw, None);
    let destination = finish_destination(descriptor.system, normalized.as_ref())?;
    let normalized = normalized?;
    let broker_scope = if descriptor.scope_attributes.is_empty() {
        String::new()
    } else {
        canonicalize_broker_scope(
            descriptor.system,
            read_first_text(get, descriptor.scope_attributes).as_deref(),
        )
        .unwrap_or_default()
    };
    Some(ResolvedMessagingDestination {
        system: descriptor.system.to_string(),
        destination,
        broker_scope,
        broker_address: resolve_broker_address(get, &MESSAGE_QUEUE_METRIC_ADDRESS_ATTRIBUTES),
        direction: direction_from_signal(descriptor.signal),
        consumer_group: clamp_display(normalized.consumer_group.as_deref()),
        is_dead_letter: normalized.is_dead_letter,
    })
}

/// `resolveMessagingMetricDatapoint`: the destination a broker or messaging-client datapoint
/// describes, or none. A curated broker metric is read by its catalog entries; any other by
/// its attributes, as a span is.
pub fn resolve_messaging_metric_datapoint(
    metric_name: &str,
    get: AttributeGetter,
) -> Option<ResolvedMessagingDestination> {
    let metric_name = text::trim(metric_name).to_lowercase();
    let descriptors = if metric_name.is_empty() {
        Vec::new()
    } else {
        message_queue_metric_descriptors_by_name(&metric_name)
    };
    if !descriptors.is_empty() {
        return descriptors
            .iter()
            .find_map(|descriptor| resolve_catalog_datapoint(descriptor, get));
    }
    resolve_from_attributes(
        get,
        &AttributeResolution {
            kind: None,
            direction_hint: direction_from_metric_name(&metric_name),
            source: Source::Datapoint,
            system_hint: messaging_sdk_metric_system(&metric_name),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn getter(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    #[test]
    fn resolver_edge_cases_cover_azure_aws_rabbitmq_pulsar_addresses_and_metrics() {
        // Azure provider mapping & excluded series attributes catalog.
        assert_eq!(
            azure_provider_system("microsoft.eventhub"),
            Some("eventhubs")
        );
        assert_eq!(azure_provider_system("microsoft.unknown"), None);
        let excluded = message_queue_metric_excluded_series_attributes();
        assert!(!excluded.is_empty());

        // SpanKind::Server parsing.
        assert_eq!(normalize_span_kind(Some("SERVER")), Some(SpanKind::Server));

        // AWS system inference from SQS URL, SNS ARN, and unknown rpc.service.
        let unknown_rpc = getter(&[("rpc.system", "aws-api"), ("rpc.service", "DynamoDB")]);
        assert_eq!(resolve_system(&unknown_rpc), None);
        let sqs_url = getter(&[(
            "aws.sqs.queue.url",
            "https://sqs.us-east-1.amazonaws.com/123456789012/orders?foo=1#bar",
        )]);
        assert_eq!(resolve_system(&sqs_url).as_deref(), Some("aws_sqs"));
        let sns_arn = getter(&[(
            "aws.sns.topic.arn",
            "arn:aws:sns:us-east-1:123456789012:events",
        )]);
        assert_eq!(resolve_system(&sns_arn).as_deref(), Some("aws.sns"));

        // Scrubbed hashed / wildcard destinations and UUID replacement.
        assert!(is_scrubbed_value("[hashed:0123456789abcdef]"));
        assert!(!is_scrubbed_value("[hashed:not-hex]"));
        assert!(is_scrubbed_value("***"));
        assert_eq!(
            template_destination("orders-550e8400-e29b-41d4-a716-446655440000-dlq"),
            "orders-{uuid}-dlq"
        );

        // MassTransit process endpoint edge checks.
        let oversized = "a".repeat(MESSAGE_QUEUE_DESTINATION_MAX_LENGTH + 5);
        assert!(!is_masstransit_process_endpoint(&oversized));
        assert!(!is_masstransit_process_endpoint("bus-host-notvalidid!"));
        assert!(!is_masstransit_process_endpoint(
            "host_app_svc_00000000000000000000000000"
        ));

        // URL query/fragment stripping & non-ARN resource rejection & Pulsar bare topic.
        let url_span = getter(&[
            ("messaging.system", "aws_sqs"),
            (
                "messaging.destination.name",
                "https://sqs.us-east-1.amazonaws.com/123456789012/orders?Version=1#frag",
            ),
        ]);
        let url_res = resolve_messaging_span(&url_span, Some("PRODUCER"));
        assert_eq!(
            url_res.as_ref().map(|r| r.destination.as_str()),
            Some("orders")
        );
        assert_eq!(arn_resource("not-an-arn"), None);
        let pulsar_two_part = getter(&[
            ("messaging.system", "pulsar"),
            ("messaging.destination.name", "tenant/topic"),
        ]);
        assert_eq!(
            resolve_messaging_span(&pulsar_two_part, Some("PRODUCER")).map(|r| r.destination),
            Some("tenant/topic".to_string())
        );

        // RabbitMQ comma & colon exchange+routing_key edge cases.
        assert_eq!(rabbitmq_comma_name("ex,other", Some("rk")), "ex,other");
        assert_eq!(rabbitmq_comma_name("amq.default,", Some("rk")), "rk");

        let mk_naming = |rk: Option<&str>, consumer: bool| RabbitMqNaming {
            routing_key: rk.map(str::to_string),
            consumer_side: consumer,
            routing_key_reported: false,
            has_joined_naming: &|| false,
        };
        assert_eq!(
            rabbitmq_queue("ex:rk:", &mk_naming(Some("rk"), false)),
            "ex"
        );
        assert_eq!(
            rabbitmq_queue("a:b:c:d", &mk_naming(None, false)),
            "a:b:c:d"
        );
        assert_eq!(
            rabbitmq_queue("amq.default:", &mk_naming(Some("rk"), false)),
            "rk"
        );
        assert_eq!(rabbitmq_queue("ex:", &mk_naming(None, false)), "ex");
        assert_eq!(
            rabbitmq_queue("amq.default:rk", &mk_naming(Some("rk"), false)),
            "rk"
        );
        assert_eq!(
            rabbitmq_queue("amq.default:rk", &mk_naming(Some("other"), false)),
            "amq.default:rk"
        );
        assert_eq!(
            rabbitmq_queue("ex:rk", &mk_naming(Some("other"), true)),
            "ex:rk"
        );
        assert_eq!(rabbitmq_queue("ex:rk", &mk_naming(None, false)), "ex:rk");

        // normalize_destination_for_system scrubbed/empty, clamp_display control chars & long UTF-16.
        assert!(normalize_destination_for_system("kafka", "   ", None).is_none());
        assert!(normalize_destination_for_system("kafka", "***", None).is_none());
        assert_eq!(clamp_display(Some("bad\x07value")), None);
        let long_display = "x".repeat(DISPLAY_VALUE_MAX_LENGTH + 20);
        assert_eq!(
            clamp_display(Some(&long_display)).map(|s| s.len()),
            Some(DISPLAY_VALUE_MAX_LENGTH)
        );

        // Address, port, quote, comma, slash, IPv6 bracket, and invalid address edge cases.
        assert_eq!(valid_port(Some("abc")), None);
        assert_eq!(valid_port(Some("123456")), None);
        assert_eq!(strip_quotes("\""), "");
        assert_eq!(strip_quotes("plain"), "plain");
        assert_eq!(
            parse_address("b1:9092,b2:9092"),
            Some(("b1".to_string(), Some("9092".to_string())))
        );
        assert_eq!(
            parse_address("broker:9092/vhost"),
            Some(("broker".to_string(), Some("9092".to_string())))
        );
        assert_eq!(parse_address("   "), None);
        assert_eq!(
            parse_address("[::1]:9092"),
            Some(("[::1]".to_string(), Some("9092".to_string())))
        );
        assert_eq!(parse_address("[broker:9092"), None);
        assert_eq!(
            parse_address("[\"broker:9092\""),
            Some(("broker".to_string(), Some("9092".to_string())))
        );
        let bad_addr = getter(&[("server.address", "   "), ("net.peer.name", "kafka.local")]);
        assert_eq!(
            resolve_broker_address(&bad_addr, &MESSAGING_ADDRESS_ATTRIBUTES).as_deref(),
            Some("kafka.local")
        );

        // Direction helpers: unknown op type, "event" op name, unknown AWS RPC, Unknown fallback.
        assert_eq!(operation_type_direction("custom_op"), None);
        assert_eq!(
            operation_name_direction("event"),
            Some(MessagingDirection::Publish)
        );
        assert_eq!(aws_rpc_method_direction("UnknownAction"), None);
        let no_dir = getter(&[("messaging.system", "kafka")]);
        assert_eq!(
            resolve_direction(&no_dir, "kafka", None),
            MessagingDirection::Unknown
        );

        // Metric datapoint resolution: empty metric name, settlement direction, system hint,
        // and excluded finer-grained series attribute dropping a curated datapoint.
        let empty_name_get = getter(&[
            ("messaging.system", "kafka"),
            ("messaging.destination.name", "orders"),
        ]);
        assert!(resolve_messaging_metric_datapoint("   ", &empty_name_get).is_some());

        let sb_settle = getter(&[("messaging.destination.name", "payments")]);
        let settled = resolve_messaging_metric_datapoint(
            "messaging.servicebus.settlement.sequence_number",
            &sb_settle,
        );
        assert_eq!(
            settled.as_ref().map(|r| (r.system.as_str(), r.direction)),
            Some(("servicebus", MessagingDirection::Settle))
        );

        let excluded_metric = getter(&[("topic", "orders"), ("consumer_name", "c1")]);
        assert!(
            resolve_messaging_metric_datapoint("pulsar_out_messages_total", &excluded_metric)
                .is_none()
        );
    }
}
