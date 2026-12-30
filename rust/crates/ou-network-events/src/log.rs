//! A network event, as a log (`NetworkEventLog.ts`).
//!
//! An event is a log with two attributes: `event.name` says what happened and `event.domain` =
//! `network` says it is a network event (and not one an application sent under the same key).
//! Three more say what a search, a monitor or a list most often asks of it:
//!
//! - `event.kind`: `problem`, `recovery` or `info`. Always there, and always one of the three,
//!   so a list narrowed to a kind misses no event;
//! - `event.category`: `interface`, `vpn`, `ha`, `hardware`, ...;
//! - `event.device`: which device, in words - its name in OneUptime, else the name it gives
//!   itself, else its address. Always there, so a monitor can raise one alert per device
//!   whether or not the device has been added yet.
//!
//! The built-in parsers write the name, the kind and the category. A project names its own
//! events in a log pipeline - a Category Processor whose Target Attribute is `event.name` - and
//! only writes the name; [`mark_network_event`] adds the rest, so an event a project defines
//! shows up, searches and alerts like a built-in one.

use crate::attribute::{
    NetworkEventAttribute as A, MAX_NETWORK_EVENT_SUBJECT_LENGTH, NETWORK_EVENT_DOMAIN,
};
use crate::event_type::{is_valid_name, NetworkEventDefinition, NetworkEventKind};
use crate::text::{js_prefix, js_trim};
use serde_json::{Map, Value};

/// The event a log is, or `None`: its name, when the log is a network event
/// (`getNetworkEventName`).
pub fn network_event_name(attributes: &Map<String, Value>) -> Option<&str> {
    let name = attributes.get(A::Name.key())?.as_str()?;
    let domain = attributes.get(A::Domain.key()).and_then(Value::as_str);
    (domain == Some(NETWORK_EVENT_DOMAIN)).then_some(name)
}

/// What a built-in event is beside its name: its kind and its category, as attribute keys and
/// values. Empty for any other name - nothing here knows what a project's own event means
/// (`getNetworkEventClassAttributes`).
pub fn network_event_class_attributes(name: &str) -> Vec<(&'static str, &'static str)> {
    NetworkEventDefinition::of(name).map_or_else(Vec::new, |definition| {
        vec![
            (A::Kind.key(), definition.kind.as_str()),
            (A::Category.key(), definition.category.as_str()),
        ]
    })
}

fn is_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        _ => false,
    }
}

/// Completes the log of a network device as a network event, when it carries an event's name.
/// Returns whether it changed anything (`markNetworkEvent`).
///
/// - `event.domain` is set. Only a name of an event's shape counts (`ups.on_battery`): a
///   pipeline that files a category such as "Payment Error" under the same key is left alone.
///   A domain already there - another product's - is never replaced, and such a log is not
///   touched at all.
/// - `event.kind` and `event.category` are set to what a built-in name says they are. A
///   project's own name keeps the category it has, and the kind it has when that is one of
///   the three (a pipeline may say its event is a problem); with no kind, or one that is none
///   of them, it is `info`: something happened, and nothing here knows more.
/// - `event.device` is set to `device`, trimmed and cut to the length a subject may have,
///   when the log has none.
///
/// Calling it again changes nothing: ingest calls it before a project's drop filters and
/// pipelines, so they can use these attributes, and after them, for the events the pipelines
/// named.
pub fn mark_network_event(attributes: &mut Map<String, Value>, device: Option<&str>) -> bool {
    let Some(name) = attributes
        .get(A::Name.key())
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return false;
    };
    if !is_valid_name(&name) {
        return false;
    }

    let domain = attributes.get(A::Domain.key());
    let is_network = domain.and_then(Value::as_str) == Some(NETWORK_EVENT_DOMAIN);
    if !is_network && !domain.is_none_or(is_empty_value) {
        return false;
    }

    let mut changed = false;
    if !is_network {
        attributes.insert(
            A::Domain.key().to_string(),
            Value::String(NETWORK_EVENT_DOMAIN.to_string()),
        );
        changed = true;
    }

    for (key, value) in network_event_class_attributes(&name) {
        if attributes.get(key).and_then(Value::as_str) != Some(value) {
            attributes.insert(key.to_string(), Value::String(value.to_string()));
            changed = true;
        }
    }

    // Every event has a kind: a project's own, with none it can use, is info.
    let has_kind = attributes
        .get(A::Kind.key())
        .and_then(Value::as_str)
        .and_then(NetworkEventKind::from_name)
        .is_some();
    if !has_kind {
        attributes.insert(
            A::Kind.key().to_string(),
            Value::String(NetworkEventKind::Info.as_str().to_string()),
        );
        changed = true;
    }

    let device = device.map_or("", |device| {
        js_prefix(js_trim(device), MAX_NETWORK_EVENT_SUBJECT_LENGTH)
    });
    if !device.is_empty() && attributes.get(A::Device.key()).is_none_or(is_empty_value) {
        attributes.insert(
            A::Device.key().to_string(),
            Value::String(device.to_string()),
        );
        changed = true;
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_type::{NetworkEventType, NETWORK_EVENT_DEFINITIONS};
    use serde_json::json;

    fn map(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    #[test]
    fn every_built_in_event_has_a_kind_and_a_category_as_its_definition_says() {
        for definition in NETWORK_EVENT_DEFINITIONS {
            assert_eq!(
                network_event_class_attributes(definition.event_type.as_str()),
                vec![
                    ("event.kind", definition.kind.as_str()),
                    ("event.category", definition.category.as_str()),
                ]
            );
        }
        assert_eq!(
            network_event_class_attributes("ha.failover"),
            vec![("event.kind", "problem"), ("event.category", "ha")]
        );
        for name in ["ups.on_battery", "", "Interface.Down", "interface"] {
            assert!(network_event_class_attributes(name).is_empty(), "{name}");
        }
    }

    #[test]
    fn makes_a_network_event_of_a_log_a_pipeline_gave_an_event_name() {
        let mut attributes = map(json!({ "event.name": "ups.on_battery", "ups.id": "UPS-1" }));
        assert!(mark_network_event(&mut attributes, Some("rack-ups")));
        assert_eq!(
            Value::Object(attributes),
            json!({
                "event.name": "ups.on_battery",
                "ups.id": "UPS-1",
                "event.domain": "network",
                "event.kind": "info",
                "event.device": "rack-ups"
            })
        );
    }

    #[test]
    fn every_event_has_one_of_the_three_kinds() {
        // A project's own kind is kept when it is one of the three.
        let mut problem = map(json!({ "event.name": "ups.on_battery", "event.kind": "problem" }));
        mark_network_event(&mut problem, None);
        assert_eq!(problem["event.kind"], "problem");
        for kind in [json!("disaster"), json!(""), json!(3), json!(null)] {
            let mut attributes = map(json!({ "event.name": "ups.on_battery", "event.kind": kind }));
            assert!(mark_network_event(&mut attributes, None));
            assert_eq!(attributes["event.kind"], "info");
        }
        // A built-in event's kind is its own, whatever the log said.
        let mut built_in = map(json!({ "event.name": "interface.down", "event.kind": "info" }));
        assert!(mark_network_event(&mut built_in, None));
        assert_eq!(built_in["event.kind"], "problem");
        assert_eq!(built_in["event.category"], "interface");
    }

    #[test]
    fn marked_twice_is_marked_once() {
        let mut attributes = map(json!({ "event.name": "ups.on_battery" }));
        assert!(mark_network_event(&mut attributes, Some("ups")));
        let once = attributes.clone();
        assert!(!mark_network_event(&mut attributes, Some("ups")));
        assert_eq!(attributes, once);
    }

    #[test]
    fn takes_every_built_in_event_whole() {
        for definition in NETWORK_EVENT_DEFINITIONS {
            let name = definition.event_type.as_str();
            let mut attributes = map(json!({ "event.name": name }));
            assert!(mark_network_event(&mut attributes, Some("sw-1")));
            assert_eq!(
                Value::Object(attributes),
                json!({
                    "event.name": name,
                    "event.domain": "network",
                    "event.kind": definition.kind.as_str(),
                    "event.category": definition.category.as_str(),
                    "event.device": "sw-1"
                })
            );
        }
    }

    #[test]
    fn a_parsers_event_only_needs_its_device() {
        let mut attributes = map(json!({
            "event.domain": "network",
            "event.name": "interface.down",
            "event.kind": "problem",
            "event.category": "interface",
            "network.interface.name": "Gi0/1"
        }));
        assert!(mark_network_event(&mut attributes, Some("core-sw-1")));
        assert_eq!(attributes["event.device"], "core-sw-1");
        assert!(!mark_network_event(&mut attributes, Some("core-sw-1")));
    }

    #[test]
    fn one_built_in_event_turned_into_another_gets_the_others_kind_and_category() {
        let mut attributes = map(json!({
            "event.domain": "network",
            "event.name": "vpn.tunnel_up",
            "event.kind": "problem",
            "event.category": "interface"
        }));
        assert!(mark_network_event(&mut attributes, None));
        assert_eq!(attributes["event.kind"], "recovery");
        assert_eq!(attributes["event.category"], "vpn");
    }

    #[test]
    fn the_device_is_trimmed_cut_and_never_set_to_nothing() {
        let mut attributes = map(json!({ "event.name": "interface.down" }));
        mark_network_event(&mut attributes, Some(&format!("  {}  ", "d".repeat(300))));
        assert_eq!(attributes["event.device"].as_str().map(str::len), Some(256));

        for device in [None, Some(""), Some("   ")] {
            let mut attributes = map(json!({ "event.name": "interface.down" }));
            mark_network_event(&mut attributes, device);
            assert!(!attributes.contains_key("event.device"), "{device:?}");
        }

        // A device already on the log stays; an empty one is filled in.
        let mut kept = map(json!({ "event.name": "interface.down", "event.device": "a" }));
        mark_network_event(&mut kept, Some("b"));
        assert_eq!(kept["event.device"], "a");
        let mut filled = map(json!({ "event.name": "interface.down", "event.device": "" }));
        assert!(mark_network_event(&mut filled, Some("b")));
        assert_eq!(filled["event.device"], "b");
    }

    #[test]
    fn leaves_a_log_with_no_event_name_or_a_name_of_no_events_shape_alone() {
        for value in [
            json!({ "message": "x" }),
            json!({ "event.name": "Payment Error" }),
            json!({ "event.name": "" }),
            json!({ "event.name": 5 }),
            json!({ "event.name": "a".repeat(65) }),
        ] {
            let mut attributes = map(value.clone());
            assert!(
                !mark_network_event(&mut attributes, Some("sw-1")),
                "{value}"
            );
            assert_eq!(Value::Object(attributes), value);
        }
    }

    #[test]
    fn never_touches_a_log_of_another_domain_and_treats_an_empty_one_as_none() {
        let other = json!({ "event.name": "pod.restart", "event.domain": "k8s" });
        let mut attributes = map(other.clone());
        assert!(!mark_network_event(&mut attributes, Some("node-1")));
        assert_eq!(Value::Object(attributes), other);

        for domain in [json!(""), json!(null)] {
            let mut attributes =
                map(json!({ "event.name": "interface.up", "event.domain": domain }));
            assert!(mark_network_event(&mut attributes, None));
            assert_eq!(attributes["event.domain"], "network");
        }
    }

    #[test]
    fn the_name_of_a_log_that_is_a_network_event() {
        let attributes = map(json!({ "event.domain": "network", "event.name": "interface.down" }));
        assert_eq!(network_event_name(&attributes), Some("interface.down"));
        for value in [
            json!({ "event.domain": "k8s", "event.name": "interface.down" }),
            json!({ "event.name": "interface.down" }),
            json!({ "event.domain": "network", "event.name": 1 }),
            json!({ "event.domain": "network" }),
        ] {
            assert_eq!(network_event_name(&map(value.clone())), None, "{value}");
        }
    }

    #[test]
    fn a_recovery_and_the_problem_it_ends_are_of_one_category() {
        for definition in NETWORK_EVENT_DEFINITIONS {
            if let Some(recovery) = definition.cleared_by {
                assert_eq!(recovery.definition().category, definition.category);
                assert_eq!(recovery.kind(), NetworkEventKind::Recovery);
                assert_eq!(definition.kind, NetworkEventKind::Problem);
            }
        }
        assert_eq!(
            NetworkEventType::InterfaceUp.definition().subject_attribute,
            Some(A::InterfaceName)
        );
    }
}
