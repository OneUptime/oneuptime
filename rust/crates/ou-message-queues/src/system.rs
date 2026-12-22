//! The messaging systems (brokers) the Queues product knows, as Node's
//! `Common/Types/MessageQueue/MessagingSystem.ts` holds them: one value per system for the
//! spellings instrumentations really send across the generations of the messaging semantic
//! conventions (`AmazonSQS`, `aws.sqs`, `azure_servicebus`, ...), whether a queue's identity
//! carries its broker's Azure namespace, the identity family a system is keyed on, and which
//! components emit a broker's own metrics. A well-formed value nothing here knows (`ibmmq`)
//! is kept as it came, so a long-tail broker still gets queues.
//!
//! What only the Dashboard and the docs show of a system (its notes, its docs anchor) stays
//! in the TypeScript file the Dashboard reads.

use crate::text;

/// What, besides the destination, a queue's identity carries (`MessagingBrokerScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrokerScope {
    /// The system and the destination are the identity: two Kafka clusters with a topic
    /// called "orders" share one queue, since a span rarely names its cluster.
    None,
    /// The Azure Service Bus / Event Hubs namespace the entity lives in, which both a span
    /// (the namespace's host) and Azure Monitor (the resource's name) say.
    AzureNamespace,
}

/// Where a system's broker health metrics come from (`MessagingBrokerMetricsSource`), as far
/// as the server reads it: which components emit them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrokerMetricsSource {
    /// A collector-contrib receiver, by its component name.
    Receiver(&'static str),
    /// The broker, or an exporter beside it, serves Prometheus metrics.
    Prometheus,
    /// A managed service's monitoring API, read by a receiver or one of its alternatives.
    CloudMonitoring(&'static str, &'static [&'static str]),
    /// A program outside the collector pushes the metrics over OTLP.
    ExternalScraper(&'static str),
    /// No ready-made path.
    Nothing,
}

/// A system the catalog knows (`MessagingSystemDescriptor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemDescriptor {
    /// The canonical `messaging.system` value, lowercase.
    pub system: &'static str,
    /// "Apache Kafka".
    pub display_name: &'static str,
    /// Lowercased raw spellings that normalize to `system` (never `system` itself).
    pub aliases: &'static [&'static str],
    /// One of the semantic conventions' well-known `messaging.system` values.
    pub is_semconv_value: bool,
    /// What a queue's identity carries besides its destination.
    pub broker_scope: BrokerScope,
    /// Where its broker's metrics come from.
    pub broker_metrics: BrokerMetricsSource,
    /// The system a queue's identity is keyed on when it is not `system` itself: an ActiveMQ
    /// queue's JMS clients say "jms", while its broker's metrics can only say "activemq".
    pub identity_family: Option<&'static str>,
}

const AZURE_MONITOR_RECEIVER: &str = "azure_monitor";

/// `MESSAGING_SYSTEMS`.
pub const MESSAGING_SYSTEMS: [SystemDescriptor; 14] = [
    SystemDescriptor {
        system: "kafka",
        display_name: "Apache Kafka",
        aliases: &[],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::Receiver("kafka_metrics"),
        identity_family: None,
    },
    SystemDescriptor {
        system: "rabbitmq",
        display_name: "RabbitMQ",
        aliases: &[],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::Receiver("rabbitmq"),
        identity_family: None,
    },
    SystemDescriptor {
        system: "activemq",
        display_name: "Apache ActiveMQ",
        // ActiveMQ Artemis, as some instrumentations and users spell it.
        aliases: &["artemis", "activemq_artemis"],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::ExternalScraper("OpenTelemetry JMX Scraper"),
        identity_family: Some("jms"),
    },
    SystemDescriptor {
        system: "jms",
        display_name: "JMS",
        aliases: &[],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::Nothing,
        identity_family: None,
    },
    SystemDescriptor {
        system: "aws_sqs",
        display_name: "Amazon SQS",
        aliases: &["aws.sqs", "amazonsqs", "sqs"],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::CloudMonitoring("aws_cloudwatch", &["awsfirehose"]),
        identity_family: None,
    },
    SystemDescriptor {
        system: "aws.sns",
        display_name: "Amazon SNS",
        // `aws_sns`: Go otelaws, which does not follow the spec's dot here.
        aliases: &["aws_sns", "amazonsns", "sns"],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::CloudMonitoring("aws_cloudwatch", &["awsfirehose"]),
        identity_family: None,
    },
    SystemDescriptor {
        system: "gcp_pubsub",
        display_name: "Google Cloud Pub/Sub",
        aliases: &["gcp.pubsub", "pubsub", "google_pubsub"],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::CloudMonitoring("googlecloudmonitoring", &[]),
        identity_family: None,
    },
    SystemDescriptor {
        system: "servicebus",
        display_name: "Azure Service Bus",
        aliases: &[
            "azure_servicebus",
            "azure.servicebus",
            "microsoft.servicebus",
        ],
        is_semconv_value: true,
        broker_scope: BrokerScope::AzureNamespace,
        broker_metrics: BrokerMetricsSource::CloudMonitoring(AZURE_MONITOR_RECEIVER, &[]),
        identity_family: None,
    },
    SystemDescriptor {
        system: "eventhubs",
        display_name: "Azure Event Hubs",
        aliases: &["azure_eventhubs", "azure.eventhubs", "microsoft.eventhub"],
        is_semconv_value: true,
        broker_scope: BrokerScope::AzureNamespace,
        broker_metrics: BrokerMetricsSource::CloudMonitoring(AZURE_MONITOR_RECEIVER, &[]),
        identity_family: None,
    },
    SystemDescriptor {
        system: "eventgrid",
        display_name: "Azure Event Grid",
        aliases: &["azure_eventgrid", "azure.eventgrid", "microsoft.eventgrid"],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::CloudMonitoring(AZURE_MONITOR_RECEIVER, &[]),
        identity_family: None,
    },
    SystemDescriptor {
        system: "pulsar",
        display_name: "Apache Pulsar",
        aliases: &["apache_pulsar"],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::Prometheus,
        identity_family: None,
    },
    SystemDescriptor {
        system: "rocketmq",
        display_name: "Apache RocketMQ",
        aliases: &[],
        is_semconv_value: true,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::Prometheus,
        identity_family: None,
    },
    SystemDescriptor {
        system: "nats",
        display_name: "NATS",
        aliases: &["jetstream"],
        is_semconv_value: false,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::Prometheus,
        identity_family: None,
    },
    SystemDescriptor {
        system: "bullmq",
        display_name: "BullMQ",
        aliases: &[],
        is_semconv_value: false,
        broker_scope: BrokerScope::None,
        broker_metrics: BrokerMetricsSource::Nothing,
        identity_family: None,
    },
];

/// `EXCLUDED_MESSAGING_SYSTEMS`: values that never name a broker. Spring Integration's channels
/// are in-process method calls: a "queue" for each would be noise.
const EXCLUDED_MESSAGING_SYSTEMS: [&str; 1] = ["spring_integration"];

/// `WELL_FORMED_SYSTEM_PATTERN` (`^[a-z0-9][a-z0-9._-]{0,63}$`): what an unknown system may
/// keep - the shape of every value above.
fn is_well_formed_system(value: &str) -> bool {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && value.chars().count() <= 64
        && characters.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '.' | '_' | '-')
        })
}

/// `canonicalRaw`: trimmed and lowercased.
fn canonical_raw(raw: &str) -> String {
    text::canonical(raw)
}

/// The descriptor of a system or one of its aliases (`DESCRIPTOR_BY_NAME`).
fn descriptor_by_name(canonical: &str) -> Option<&'static SystemDescriptor> {
    MESSAGING_SYSTEMS.iter().find(|descriptor| {
        descriptor.system == canonical || descriptor.aliases.contains(&canonical)
    })
}

/// `isExcludedMessagingSystem`: whether a raw value deliberately names no broker.
pub fn is_excluded_messaging_system(raw: &str) -> bool {
    EXCLUDED_MESSAGING_SYSTEMS.contains(&canonical_raw(raw).as_str())
}

/// `normalizeMessagingSystem`: trimmed and lowercased, a known alias mapped to its system
/// ("AmazonSQS" is "aws_sqs"), and an unknown but well-formed value kept ("ibmmq"). None for
/// an excluded value, an empty one, and one that cannot be a system's name.
pub fn normalize_messaging_system(raw: &str) -> Option<String> {
    let canonical = canonical_raw(raw);
    if canonical.is_empty() || EXCLUDED_MESSAGING_SYSTEMS.contains(&canonical.as_str()) {
        return None;
    }
    if let Some(descriptor) = descriptor_by_name(&canonical) {
        return Some(descriptor.system.to_string());
    }
    is_well_formed_system(&canonical).then_some(canonical)
}

/// `getMessagingSystemDescriptor`: the system's descriptor, aliases accepted.
pub fn messaging_system_descriptor(system: &str) -> Option<&'static SystemDescriptor> {
    descriptor_by_name(&canonical_raw(system))
}

/// `isKnownMessagingSystem`.
pub fn is_known_messaging_system(system: &str) -> bool {
    messaging_system_descriptor(system).is_some()
}

/// `getMessagingSystemDisplayName`: "Apache Kafka" for a known system, the trimmed raw value
/// for an unknown one.
pub fn messaging_system_display_name(system: &str) -> String {
    match messaging_system_descriptor(system) {
        Some(descriptor) => descriptor.display_name.to_string(),
        None => text::trim(system).to_string(),
    }
}

/// `getMessagingBrokerScope`: what a queue's identity carries besides its destination; none
/// for an unknown system.
pub fn messaging_broker_scope(system: &str) -> BrokerScope {
    messaging_system_descriptor(system)
        .map_or(BrokerScope::None, |descriptor| descriptor.broker_scope)
}

/// `getMessagingIdentitySystem`: the system a queue's identity is keyed on - its identity
/// family ("activemq" is keyed on "jms"), else the normalized system.
pub fn messaging_identity_system(system: &str) -> Option<String> {
    let normalized = normalize_messaging_system(system)?;
    let family = descriptor_by_name(&normalized).and_then(|descriptor| descriptor.identity_family);
    Some(family.map_or(normalized, str::to_string))
}

/// `getMoreSpecificMessagingSystem`: the system a queue shows once `candidate` was seen on it
/// as well as `current` - the more specific member of one identity family ("activemq" over
/// "jms", never the reverse), else `current`. A sighting never moves a row to another family.
pub fn more_specific_messaging_system(current: &str, candidate: &str) -> Option<String> {
    let current_system = normalize_messaging_system(current);
    let candidate_system = normalize_messaging_system(candidate);
    let Some(current_system) = current_system else {
        return candidate_system;
    };
    let Some(candidate_system) = candidate_system.filter(|system| *system != current_system) else {
        return Some(current_system);
    };
    let family =
        descriptor_by_name(&candidate_system).and_then(|descriptor| descriptor.identity_family);
    Some(if family == Some(current_system.as_str()) {
        candidate_system
    } else {
        current_system
    })
}

/// `getMessagingBrokerMetricsSource`: where a system's broker metrics come from; nothing
/// ready-made for an unknown system.
pub fn messaging_broker_metrics_source(system: &str) -> BrokerMetricsSource {
    messaging_system_descriptor(system).map_or(BrokerMetricsSource::Nothing, |descriptor| {
        descriptor.broker_metrics
    })
}

/// `getMessagingBrokerMetricsReceivers`: the components that emit a source's metrics, as a
/// curated metric's `receiver` names them.
pub fn messaging_broker_metrics_receivers(source: BrokerMetricsSource) -> Vec<&'static str> {
    match source {
        BrokerMetricsSource::Receiver(receiver) => vec![receiver],
        BrokerMetricsSource::Prometheus => vec!["prometheus"],
        BrokerMetricsSource::CloudMonitoring(receiver, alternatives) => std::iter::once(receiver)
            .chain(alternatives.iter().copied())
            .collect(),
        BrokerMetricsSource::ExternalScraper(scraper) => vec![scraper],
        BrokerMetricsSource::Nothing => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The semconv registry's well-known `messaging.system` values.
    const SEMCONV_MESSAGING_SYSTEMS: [&str; 12] = [
        "activemq",
        "aws.sns",
        "aws_sqs",
        "eventgrid",
        "eventhubs",
        "servicebus",
        "gcp_pubsub",
        "jms",
        "kafka",
        "rabbitmq",
        "rocketmq",
        "pulsar",
    ];

    /// Every spelling seen emitted, and the system it lands on (Node's `SPELLINGS_SEEN`).
    const SPELLINGS_SEEN: [(&str, &str); 20] = [
        ("kafka", "kafka"),
        ("rabbitmq", "rabbitmq"),
        ("jms", "jms"),
        ("activemq", "activemq"),
        ("aws_sqs", "aws_sqs"),
        ("AmazonSQS", "aws_sqs"),
        ("aws.sqs", "aws_sqs"),
        ("aws.sns", "aws.sns"),
        ("aws_sns", "aws.sns"),
        ("azure_servicebus", "servicebus"),
        ("azure_eventhubs", "eventhubs"),
        ("azure_eventgrid", "eventgrid"),
        ("servicebus", "servicebus"),
        ("eventhubs", "eventhubs"),
        ("eventgrid", "eventgrid"),
        ("gcp_pubsub", "gcp_pubsub"),
        ("rocketmq", "rocketmq"),
        ("pulsar", "pulsar"),
        ("nats", "nats"),
        ("bullmq", "bullmq"),
    ];

    #[test]
    fn every_semconv_value_is_a_catalog_system() {
        for system in SEMCONV_MESSAGING_SYSTEMS {
            let descriptor = messaging_system_descriptor(system);
            assert_eq!(descriptor.map(|d| d.system), Some(system), "{system}");
            assert_eq!(
                descriptor.map(|d| d.is_semconv_value),
                Some(true),
                "{system}"
            );
        }
        assert_eq!(MESSAGING_SYSTEMS.len(), 14);
    }

    #[test]
    fn every_spelling_seen_lands_on_its_system() {
        for (raw, system) in SPELLINGS_SEEN {
            assert_eq!(
                normalize_messaging_system(raw).as_deref(),
                Some(system),
                "{raw}"
            );
        }
        assert_eq!(
            normalize_messaging_system("  KAFKA ").as_deref(),
            Some("kafka")
        );
        assert_eq!(
            normalize_messaging_system("ibmmq").as_deref(),
            Some("ibmmq")
        );
        assert_eq!(
            normalize_messaging_system("Microsoft.ServiceBus").as_deref(),
            Some("servicebus")
        );
        for not_one in [
            "",
            "   ",
            "spring_integration",
            " Spring_Integration ",
            "my queue",
            "a/b",
            "-kafka",
        ] {
            assert_eq!(normalize_messaging_system(not_one), None, "{not_one:?}");
        }
        assert_eq!(
            normalize_messaging_system(&"a".repeat(64)).map(|s| s.len()),
            Some(64)
        );
        assert_eq!(normalize_messaging_system(&"a".repeat(65)), None);
        assert!(is_excluded_messaging_system("SPRING_INTEGRATION"));
    }

    #[test]
    fn a_system_s_identity_family_scope_and_display_name() {
        assert_eq!(
            messaging_identity_system("activemq").as_deref(),
            Some("jms")
        );
        assert_eq!(messaging_identity_system("artemis").as_deref(), Some("jms"));
        assert_eq!(
            messaging_identity_system("AmazonSQS").as_deref(),
            Some("aws_sqs")
        );
        assert_eq!(messaging_identity_system("ibmmq").as_deref(), Some("ibmmq"));
        assert_eq!(messaging_identity_system(""), None);
        assert_eq!(
            messaging_broker_scope("azure_servicebus"),
            BrokerScope::AzureNamespace
        );
        assert_eq!(
            messaging_broker_scope("eventhubs"),
            BrokerScope::AzureNamespace
        );
        assert_eq!(messaging_broker_scope("eventgrid"), BrokerScope::None);
        assert_eq!(messaging_broker_scope("ibmmq"), BrokerScope::None);
        assert_eq!(messaging_system_display_name("aws.sqs"), "Amazon SQS");
        assert_eq!(messaging_system_display_name(" IBM MQ "), "IBM MQ");
        assert!(is_known_messaging_system("jetstream"));
        assert!(!is_known_messaging_system("ibmmq"));
    }

    #[test]
    fn a_sighting_refines_a_row_only_within_its_family() {
        assert_eq!(
            more_specific_messaging_system("jms", "activemq").as_deref(),
            Some("activemq")
        );
        assert_eq!(
            more_specific_messaging_system("activemq", "jms").as_deref(),
            Some("activemq")
        );
        assert_eq!(
            more_specific_messaging_system("kafka", "activemq").as_deref(),
            Some("kafka")
        );
        assert_eq!(
            more_specific_messaging_system("", "rabbitmq").as_deref(),
            Some("rabbitmq")
        );
        assert_eq!(
            more_specific_messaging_system("rabbitmq", "").as_deref(),
            Some("rabbitmq")
        );
        assert_eq!(more_specific_messaging_system("", ""), None);
    }

    #[test]
    fn the_broker_metrics_come_from_the_components_node_names() {
        let receivers = |system: &str| {
            messaging_broker_metrics_receivers(messaging_broker_metrics_source(system))
        };
        assert_eq!(receivers("kafka"), vec!["kafka_metrics"]);
        assert_eq!(receivers("aws_sqs"), vec!["aws_cloudwatch", "awsfirehose"]);
        assert_eq!(receivers("pulsar"), vec!["prometheus"]);
        assert_eq!(receivers("activemq"), vec!["OpenTelemetry JMX Scraper"]);
        assert_eq!(receivers("servicebus"), vec!["azure_monitor"]);
        assert!(receivers("bullmq").is_empty());
        assert!(receivers("ibmmq").is_empty());
        assert!(!is_well_formed_system(""));
    }
}
