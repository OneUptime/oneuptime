//! What makes two sightings the same queue (Node's `MessageQueueIdentity.ts`): a destination
//! of one messaging system - plus, for Azure Service Bus and Event Hubs, the namespace it
//! lives in. Everything in it is canonical (trimmed, lowercased: the rule the entity key
//! applies), so the identity ingest stamps on a span, the one discovery creates a row under
//! and the one a person types in the create form are the same text. The broker's address, the
//! consumer group, partitions and dead-letter sub-queues are display only.

use crate::system::{
    messaging_broker_scope, messaging_identity_system, normalize_messaging_system, BrokerScope,
};
use crate::text;

/// A queue's identity (`MessageQueueIdentity`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MessageQueueIdentity {
    /// The canonical `messaging.system` it is keyed on: the system's identity family, so an
    /// ActiveMQ queue is "jms" here. The row's own system column keeps the specific broker.
    pub system: String,
    /// The lowercased Azure namespace for a namespace-scoped system, "" for every other
    /// system - and for an Azure entity whose namespace nothing named.
    pub broker_scope: String,
    /// The destination, canonical.
    pub destination: String,
}

/// `MESSAGE_QUEUE_IDENTIFIER_MAX_LENGTH`: the longest identifier a row may store.
pub const MESSAGE_QUEUE_IDENTIFIER_MAX_LENGTH: usize = 500;

/// `MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH`: a queue's name column is short text.
pub const MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH: usize = 100;

/// `AZURE_SERVICE_BUS_HOST_SUFFIXES`: the hosts every Azure SDK connects to a namespace at -
/// the public cloud, then the US Government, China and Germany sovereign clouds.
pub const AZURE_SERVICE_BUS_HOST_SUFFIXES: [&str; 4] = [
    ".servicebus.windows.net",
    ".servicebus.usgovcloudapi.net",
    ".servicebus.chinacloudapi.cn",
    ".servicebus.cloudapi.de",
];

/// `DNS_LABEL_PATTERN` (`^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$`): one DNS label, what an Azure
/// namespace name always is.
fn is_dns_label(value: &str) -> bool {
    let bytes = value.as_bytes();
    let edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    match bytes {
        [] => false,
        [only] => edge(only),
        [first, middle @ .., last] => {
            bytes.len() <= 63
                && edge(first)
                && edge(last)
                && middle.iter().all(|byte| edge(byte) || *byte == b'-')
        }
    }
}

/// `getAzureNamespaceFromHost`: the namespace a Service Bus / Event Hubs host names - the first
/// label of `<namespace>.servicebus.windows.net` or a sovereign cloud's - or none for any
/// other host. A bare host, a trailing dot accepted.
pub fn azure_namespace_from_host(host: &str) -> Option<String> {
    let lower = text::trim(host).to_lowercase();
    let value = lower.strip_suffix('.').unwrap_or(&lower);
    for suffix in AZURE_SERVICE_BUS_HOST_SUFFIXES {
        if value.len() > suffix.len() && value.ends_with(suffix) {
            let label = value.split('.').next().unwrap_or_default();
            return is_dns_label(label).then(|| label.to_string());
        }
    }
    None
}

/// `canonicalizeMessageQueueBrokerScope`: "" for a system whose identity carries none, else
/// the lowercased namespace - a namespace's host reduced to its namespace. None when a
/// namespace-scoped system is handed what cannot be a namespace.
pub fn canonicalize_broker_scope(system: &str, scope: Option<&str>) -> Option<String> {
    if messaging_broker_scope(system) != BrokerScope::AzureNamespace {
        return Some(String::new());
    }
    let value = text::trim(scope.unwrap_or_default()).to_lowercase();
    if value.is_empty() {
        return Some(String::new());
    }
    if let Some(namespace) = azure_namespace_from_host(&value) {
        return Some(namespace);
    }
    is_dns_label(&value).then_some(value)
}

/// `hasControlCharacter`: a C0 control character or DEL, which no queue name holds and
/// PostgreSQL refuses (U+0000) in any text column.
pub fn has_control_character(value: &str) -> bool {
    value.encode_utf16().any(|unit| unit < 0x20 || unit == 0x7f)
}

/// `toMessageQueueIdentity`: the canonical identity of a queue, or none when the system or the
/// destination is empty, the destination holds a control character, the system cannot be one,
/// or a namespace-scoped system gets a scope that cannot be a namespace.
pub fn to_message_queue_identity(
    system: &str,
    broker_scope: Option<&str>,
    destination: &str,
) -> Option<MessageQueueIdentity> {
    let specific = normalize_messaging_system(system)?;
    // Scope is decided by the specific system, the identity by its family.
    let family = messaging_identity_system(&specific)?;
    let destination = text::canonical(destination);
    if destination.is_empty() || has_control_character(&destination) {
        return None;
    }
    let broker_scope = canonicalize_broker_scope(&specific, broker_scope)?;
    Some(MessageQueueIdentity {
        system: family,
        broker_scope,
        destination,
    })
}

/// `buildMessageQueueIdentifier`: `system|brokerScope|destination`, a queue row's
/// project-unique identifier, from the canonical identity. None when the identity is not
/// valid or the identifier would be longer than [`MESSAGE_QUEUE_IDENTIFIER_MAX_LENGTH`].
pub fn build_message_queue_identifier(identity: &MessageQueueIdentity) -> Option<String> {
    let canonical = to_message_queue_identity(
        &identity.system,
        Some(&identity.broker_scope),
        &identity.destination,
    )?;
    let identifier = format!(
        "{}|{}|{}",
        canonical.system, canonical.broker_scope, canonical.destination
    );
    (identifier.encode_utf16().count() <= MESSAGE_QUEUE_IDENTIFIER_MAX_LENGTH).then_some(identifier)
}

/// `parseMessageQueueIdentifier`: the identity an identifier was built from - split on its
/// first two "|", then canonicalized. None for anything that is not one.
pub fn parse_message_queue_identifier(identifier: &str) -> Option<MessageQueueIdentity> {
    let (system, rest) = identifier.split_once('|')?;
    let (scope, destination) = rest.split_once('|')?;
    to_message_queue_identity(system, Some(scope), destination)
}

/// `buildMessageQueueDisplayName`: a queue's default name - its destination as resolved,
/// trimmed and, past [`MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH`] UTF-16 units, cut to fit with a
/// trailing "…", never through a surrogate pair nor leaving white space before it.
pub fn build_message_queue_display_name(destination: &str) -> String {
    let destination = text::trim(destination);
    if destination.encode_utf16().count() <= MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH {
        return destination.to_string();
    }
    let limit = MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH - 1;
    let mut units = 0usize;
    let mut end = 0usize;
    for (index, character) in destination.char_indices() {
        let width = character.len_utf16();
        if units + width > limit {
            break;
        }
        units += width;
        end = index + character.len_utf8();
    }
    format!("{}…", text::trim_end(&destination[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(system: &str, scope: &str, destination: &str) -> MessageQueueIdentity {
        MessageQueueIdentity {
            system: system.to_string(),
            broker_scope: scope.to_string(),
            destination: destination.to_string(),
        }
    }

    #[test]
    fn any_spelling_of_a_queue_is_one_identity() {
        assert_eq!(
            to_message_queue_identity("AmazonSQS", None, "  Orders "),
            Some(identity("aws_sqs", "", "orders"))
        );
        // Keyed on the identity family; a scope only for a namespace-scoped system.
        assert_eq!(
            to_message_queue_identity("activemq", Some("ignored"), "Q"),
            Some(identity("jms", "", "q"))
        );
        assert_eq!(
            to_message_queue_identity(
                "azure_servicebus",
                Some("Orders-Prod.servicebus.windows.net."),
                "Payments"
            ),
            Some(identity("servicebus", "orders-prod", "payments"))
        );
        assert_eq!(
            to_message_queue_identity("eventhubs", Some(" Telemetry "), "hub"),
            Some(identity("eventhubs", "telemetry", "hub"))
        );
        assert_eq!(
            to_message_queue_identity("servicebus", None, "q"),
            Some(identity("servicebus", "", "q"))
        );
    }

    #[test]
    fn what_cannot_be_a_queue_is_none() {
        assert_eq!(to_message_queue_identity("", None, "orders"), None);
        assert_eq!(to_message_queue_identity("kafka", None, "  "), None);
        assert_eq!(
            to_message_queue_identity("kafka", None, "or\u{0}ders"),
            None
        );
        assert_eq!(
            to_message_queue_identity("kafka", None, "or\u{7f}ders"),
            None
        );
        assert_eq!(
            to_message_queue_identity("spring_integration", None, "c"),
            None
        );
        assert_eq!(to_message_queue_identity("my system", None, "c"), None);
        assert_eq!(
            to_message_queue_identity("servicebus", Some("my namespace"), "q"),
            None
        );
    }

    #[test]
    fn an_identifier_holds_the_identity_and_is_split_back() {
        let built = build_message_queue_identifier(&identity("AmazonSQS", "", "Orders|EU"));
        assert_eq!(built.as_deref(), Some("aws_sqs||orders|eu"));
        assert_eq!(
            parse_message_queue_identifier("aws_sqs||orders|eu"),
            Some(identity("aws_sqs", "", "orders|eu"))
        );
        assert_eq!(
            parse_message_queue_identifier("servicebus|Prod|Q"),
            Some(identity("servicebus", "prod", "q"))
        );
        assert_eq!(parse_message_queue_identifier("kafka|orders"), None);
        assert_eq!(parse_message_queue_identifier("orders"), None);
        let long = "x".repeat(MESSAGE_QUEUE_IDENTIFIER_MAX_LENGTH);
        assert_eq!(
            build_message_queue_identifier(&identity("kafka", "", &long)),
            None
        );
    }

    #[test]
    fn an_azure_namespace_is_the_first_label_of_its_host() {
        assert_eq!(
            azure_namespace_from_host("orders.servicebus.usgovcloudapi.net").as_deref(),
            Some("orders")
        );
        assert_eq!(azure_namespace_from_host("servicebus.windows.net"), None);
        assert_eq!(azure_namespace_from_host("orders.example.com"), None);
        assert_eq!(
            azure_namespace_from_host("-bad.servicebus.windows.net"),
            None
        );
        assert!(!is_dns_label(""));
        assert!(is_dns_label("a"));
        assert!(is_dns_label(&"a".repeat(63)));
        assert!(!is_dns_label(&"a".repeat(64)));
        assert!(!is_dns_label("a-"));
    }

    #[test]
    fn a_long_destination_is_cut_to_a_name_with_an_ellipsis() {
        assert_eq!(build_message_queue_display_name("  Orders  "), "Orders");
        let exact = "a".repeat(MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH);
        assert_eq!(build_message_queue_display_name(&exact), exact);
        let long = format!("{} {}", "a".repeat(98), "b".repeat(10));
        let name = build_message_queue_display_name(&long);
        assert_eq!(name, format!("{}…", "a".repeat(98)));
        // Never through a surrogate pair.
        let emoji = format!("{}😀tail-more-text", "a".repeat(98));
        assert_eq!(
            build_message_queue_display_name(&emoji),
            format!("{}…", "a".repeat(98))
        );
    }
}
