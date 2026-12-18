//! The crate beside what Node's own code answered for the same inputs:
//! `tests/fixtures/node_messaging.json` was written by `Common/Types/MessageQueue` of the Node
//! server (`9d77202ce4e`): `MessagingSystem.ts`, `MessageQueueIdentity.ts` and
//! `MessagingTelemetryResolver.ts`, over the inputs of its own fixtures
//! (`Tests/Types/MessageQueue/MessagingTelemetryFixtures.ts`) and the cases listed in the
//! generator. The sections of the resolver (`spans`, `metrics`, `temporary`, `spanKinds`)
//! wait for its port.

use ou_message_queues::identity::{
    azure_namespace_from_host, build_message_queue_display_name, build_message_queue_identifier,
    canonicalize_broker_scope, parse_message_queue_identifier, to_message_queue_identity,
    MessageQueueIdentity,
};
use ou_message_queues::system::{
    is_excluded_messaging_system, is_known_messaging_system, messaging_broker_scope,
    messaging_identity_system, messaging_system_display_name, more_specific_messaging_system,
    normalize_messaging_system, BrokerScope,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("fixtures/node_messaging.json");

/// One section of what Node answered.
fn section(name: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_str(NODE)?;
    let cases = node[name].as_array().cloned().unwrap_or_default();
    if cases.is_empty() {
        return Err(format!("the fixture has no {name}").into());
    }
    Ok(cases)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn identity_json(identity: Option<MessageQueueIdentity>) -> Value {
    identity.map_or(Value::Null, |identity| {
        json!({
            "system": identity.system,
            "brokerScope": identity.broker_scope,
            "destination": identity.destination,
        })
    })
}

#[test]
fn every_system_spelling_reads_as_node_read_it() -> TestResult {
    for case in section("systems")? {
        let raw = text(&case["raw"]);
        assert_eq!(
            json!(normalize_messaging_system(raw)),
            case["normalized"],
            "normalized {raw:?}"
        );
        assert_eq!(
            json!(messaging_identity_system(raw)),
            case["identitySystem"],
            "identity system {raw:?}"
        );
        let scope = match messaging_broker_scope(raw) {
            BrokerScope::None => "none",
            BrokerScope::AzureNamespace => "azure-namespace",
        };
        assert_eq!(json!(scope), case["brokerScope"], "scope {raw:?}");
        assert_eq!(
            json!(messaging_system_display_name(raw)),
            case["displayName"],
            "display name {raw:?}"
        );
        assert_eq!(
            json!(is_excluded_messaging_system(raw)),
            case["isExcluded"],
            "excluded {raw:?}"
        );
        assert_eq!(
            json!(is_known_messaging_system(raw)),
            case["isKnown"],
            "known {raw:?}"
        );
    }
    for case in section("moreSpecific")? {
        let (current, candidate) = (text(&case["current"]), text(&case["candidate"]));
        assert_eq!(
            json!(more_specific_messaging_system(current, candidate)),
            case["system"],
            "{current:?} then {candidate:?}"
        );
    }
    Ok(())
}

#[test]
fn every_queue_s_identity_and_identifier_are_node_s() -> TestResult {
    for case in section("identities")? {
        let (system, destination) = (text(&case["system"]), text(&case["destination"]));
        let scope = case["scope"].as_str();
        let identity = to_message_queue_identity(system, scope, destination);
        assert_eq!(
            identity_json(identity.clone()),
            case["identity"],
            "identity of {system:?} {scope:?} {destination:?}"
        );
        let identifier = match identity {
            Some(identity) => build_message_queue_identifier(&identity),
            None => build_message_queue_identifier(&MessageQueueIdentity {
                system: system.to_string(),
                broker_scope: scope.unwrap_or_default().to_string(),
                destination: destination.to_string(),
            }),
        };
        assert_eq!(
            json!(identifier),
            case["identifier"],
            "identifier of {system:?} {scope:?} {destination:?}"
        );
        assert_eq!(
            json!(canonicalize_broker_scope(system, scope)),
            case["canonicalScope"],
            "scope of {system:?} {scope:?}"
        );
    }
    for case in section("identifiers")? {
        let identifier = text(&case["identifier"]);
        assert_eq!(
            identity_json(parse_message_queue_identifier(identifier)),
            case["identity"],
            "{identifier:?}"
        );
    }
    for case in section("hosts")? {
        let host = text(&case["host"]);
        assert_eq!(
            json!(azure_namespace_from_host(host)),
            case["namespace"],
            "{host:?}"
        );
    }
    for case in section("displayNames")? {
        let destination = text(&case["destination"]);
        assert_eq!(
            json!(build_message_queue_display_name(destination)),
            case["name"],
            "{destination:?}"
        );
    }
    Ok(())
}
