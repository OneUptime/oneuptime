//! A queue a person names in the form or through the API: the identity its traces and its
//! broker's metrics find it by, or what to enter instead (`MessageQueueManualIdentity`).

use crate::identity::{
    build_message_queue_identifier, canonicalize_broker_scope, to_message_queue_identity,
};
use crate::resolver::{
    resolve_messaging_span, MESSAGE_QUEUE_DESTINATION_MAX_LENGTH, MESSAGING_SYSTEM_ATTRIBUTE,
    RABBITMQ_ROUTING_KEY_ATTRIBUTES,
};
use crate::system::{is_excluded_messaging_system, normalize_messaging_system};
use crate::text;

const RABBITMQ: &str = "rabbitmq";
/// RabbitMQ's exchange that delivers a message to the queue its routing key names.
const RABBITMQ_DEFAULT_EXCHANGE: &str = "amq.default";
const MAX_QUOTED_LENGTH: usize = 100;

/// A queue a person named (`ManualMessageQueue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualMessageQueue {
    pub system: String,
    pub destination: String,
    pub broker_scope: String,
    pub queue_identifier: String,
}

/// `quoteManualMessageQueueInput`: what somebody typed as a sentence repeats it.
pub fn quote_typed(value: &str) -> String {
    if value.encode_utf16().count() <= MAX_QUOTED_LENGTH {
        return format!("\"{value}\"");
    }
    let clipped = text::truncate_to_length(value, MAX_QUOTED_LENGTH);
    format!("\"{clipped}…\"")
}

/// `resolveManualMessageQueue`: the queue somebody means, or why there is none, in words for
/// whoever typed it.
pub fn resolve_manual_message_queue(
    messaging_system: &str,
    destination_name: &str,
    broker_scope: &str,
) -> Result<ManualMessageQueue, String> {
    let typed_system = text::trim(messaging_system);
    if typed_system.is_empty() {
        return Err("Messaging system is required. Choose the broker this queue lives on, for example Apache Kafka, RabbitMQ or Amazon SQS.".to_string());
    }
    if is_excluded_messaging_system(typed_system) {
        return Err(format!(
            "{} does not name a message broker - its channels are in-process calls - so it has no queues.",
            quote_typed(typed_system)
        ));
    }
    let system = normalize_messaging_system(typed_system).ok_or_else(|| {
        format!(
            "{} is not a messaging system. Choose one from the list, or enter the messaging.system value your applications report: lowercase letters, digits, \".\", \"_\" and \"-\", at most 64 characters.",
            quote_typed(typed_system)
        )
    })?;
    let broker_scope = canonicalize_broker_scope(&system, Some(broker_scope)).ok_or_else(|| {
        format!(
            "{} is not an Azure namespace name. Enter the namespace - the first part of <namespace>.servicebus.windows.net - or that whole host name.",
            quote_typed(text::trim(broker_scope))
        )
    })?;
    let typed_destination = text::trim(destination_name);
    if typed_destination.is_empty() {
        return Err("Destination is required: the queue, topic or subscription name, as your applications and the broker name it.".to_string());
    }
    let destination = if system == RABBITMQ {
        rabbitmq_queue(typed_destination).ok_or_else(|| {
            format!(
                "{} is RabbitMQ's default exchange, not a queue: it delivers each message to the queue its routing key names. Enter that queue's name.",
                quote_typed(typed_destination)
            )
        })?
    } else {
        typed_destination
    };

    // Read as a span that names it, so that what is typed and what is traced are one queue.
    let destination_attribute = if system == RABBITMQ {
        RABBITMQ_ROUTING_KEY_ATTRIBUTES[0]
    } else {
        "messaging.destination.name"
    };
    let resolved = resolve_messaging_span(
        &|attribute| match attribute {
            MESSAGING_SYSTEM_ATTRIBUTE => Some(system.clone()),
            _ if attribute == destination_attribute => Some(destination.to_string()),
            _ => None,
        },
        None,
    )
    .ok_or_else(|| {
        format!(
            "{} cannot be a queue: OneUptime never keeps a queue for a temporary, generated or placeholder destination (a reply queue, an inbox, a bare UUID), a list of names, a name with control characters or a name longer than {MESSAGE_QUEUE_DESTINATION_MAX_LENGTH} characters.",
            quote_typed(typed_destination)
        )
    })?;
    to_message_queue_identity(&resolved.system, Some(&broker_scope), &resolved.destination)
        .and_then(|identity| {
            Some(ManualMessageQueue {
                queue_identifier: build_message_queue_identifier(&identity)?,
                broker_scope: identity.broker_scope,
                system: resolved.system,
                destination: resolved.destination,
            })
        })
        .ok_or_else(|| "This queue's identity - its system, namespace and destination together - is too long to store. Shorten the destination.".to_string())
}

/// The queue a RabbitMQ name means: the default exchange's deliveries are named
/// `amq.default:<queue>`, and the exchange itself is no queue.
fn rabbitmq_queue(typed: &str) -> Option<&str> {
    let is_exchange = |name: &str| name.eq_ignore_ascii_case(RABBITMQ_DEFAULT_EXCHANGE);
    match typed.split_once(':') {
        Some((exchange, queue)) if is_exchange(exchange) => {
            Some(text::trim(queue)).filter(|queue| !queue.is_empty())
        }
        _ if is_exchange(typed) => None,
        _ => Some(typed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node's own cases (`MessageQueueManualIdentity.test.ts`).
    #[test]
    fn a_queue_typed_by_hand_gets_the_identity_its_traces_have() {
        for (system, destination, scope, as_saved, identifier) in [
            (
                "kafka",
                "  Orders.Created  ",
                "",
                ["kafka", "Orders.Created", ""],
                "kafka||orders.created",
            ),
            (
                "AmazonSQS",
                "https://sqs.us-east-1.amazonaws.com/123456789012/orders",
                "",
                ["aws_sqs", "orders", ""],
                "aws_sqs||orders",
            ),
            (
                "aws.sns",
                "arn:aws:sns:us-east-1:123456789012:order-events",
                "",
                ["aws.sns", "order-events", ""],
                "aws.sns||order-events",
            ),
            (
                "pulsar",
                "orders",
                "",
                ["pulsar", "persistent://public/default/orders", ""],
                "pulsar||persistent://public/default/orders",
            ),
            (
                "activemq",
                "queue://orders",
                "",
                ["activemq", "orders", ""],
                "jms||orders",
            ),
            (
                "azure_servicebus",
                "orders/subscriptions/billing",
                " Orders-Prod.servicebus.windows.net ",
                ["servicebus", "orders", "orders-prod"],
                "servicebus|orders-prod|orders",
            ),
            (
                "kafka",
                "orders",
                "ignored-scope",
                ["kafka", "orders", ""],
                "kafka||orders",
            ),
            (
                "rabbitmq",
                "amq.default:orders",
                "",
                ["rabbitmq", "orders", ""],
                "rabbitmq||orders",
            ),
            (
                "kafka",
                "jobs-550e8400-e29b-41d4-a716-446655440000",
                "",
                ["kafka", "jobs-{uuid}", ""],
                "kafka||jobs-{uuid}",
            ),
            (
                "ibmmq",
                "DEV.QUEUE.1",
                "",
                ["ibmmq", "DEV.QUEUE.1", ""],
                "ibmmq||dev.queue.1",
            ),
        ] {
            let queue = resolve_manual_message_queue(system, destination, scope);
            let [system, destination, broker_scope] = as_saved.map(str::to_string);
            let expected = ManualMessageQueue {
                system,
                destination,
                broker_scope,
                queue_identifier: identifier.to_string(),
            };
            assert_eq!(queue, Ok(expected), "{identifier}");
        }
    }

    #[test]
    fn what_is_no_queue_is_refused_with_what_to_enter() {
        for (system, destination, scope, refusal) in [
            ("  ", "orders", "", "Messaging system is required. "),
            (
                "Our broker!",
                "orders",
                "",
                "\"Our broker!\" is not a messaging system. ",
            ),
            (
                "servicebus",
                "orders",
                "a b",
                "\"a b\" is not an Azure namespace name. ",
            ),
            ("kafka", " ", "", "Destination is required: "),
            (
                "rabbitmq",
                "amq.default",
                "",
                "\"amq.default\" is RabbitMQ's default exchange, not a queue: ",
            ),
            (
                "rabbitmq",
                "AMQ.default: ",
                "",
                "\"AMQ.default:\" is RabbitMQ's default exchange, not a queue: ",
            ),
            (
                "kafka",
                "550e8400-e29b-41d4-a716-446655440000",
                "",
                "\"550e8400-e29b-41d4-a716-446655440000\" cannot be a queue: ",
            ),
        ] {
            let refused = resolve_manual_message_queue(system, destination, scope);
            let refused = refused.err().unwrap_or_default();
            assert!(refused.starts_with(refusal), "{refused}");
        }
        assert_eq!(
            quote_typed(&"a".repeat(101)),
            format!("\"{}…\"", "a".repeat(100))
        );
    }
}
