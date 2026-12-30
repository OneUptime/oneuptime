//! What is plugged into what in a Meraki network (`/networks/{id}/topology/linkLayer`), as
//! Node's `Meraki/MerakiLinkLayer` reads it from LLDP and CDP.

use super::clients::{read_address, read_port};
use super::meraki::{meraki_text, normalize_mac};
use super::usage::{clean_mac, clean_serial};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// How much of a node's id is read.
const NODE_ID: usize = 128;
/// `TEXT_LIMITS.deviceName`.
const DEVICE_NAME: usize = 128;
/// `TEXT_LIMITS.model`.
const MODEL: usize = 32;

/// One end of a link (`NetworkControllerLinkEnd`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkEnd {
    /// The box's serial, when it is one of the organization's.
    pub serial: String,
    /// What it is called.
    pub name: String,
    /// The port.
    pub port: String,
    /// Its MAC.
    pub mac: String,
    /// Its address.
    pub ip: String,
    /// What it is.
    pub platform: String,
}

/// A link between two boxes (`NetworkControllerLink`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerLink {
    /// Its ends.
    pub ends: [LinkEnd; 2],
    /// What told of it: `lldp`, `cdp`.
    pub protocols: Vec<&'static str>,
}

type Object = Map<String, Value>;

fn object<'a>(parent: Option<&'a Object>, key: &str) -> Option<&'a Object> {
    parent?.get(key)?.as_object()
}

fn field<'a>(parent: Option<&'a Object>, key: &str) -> Option<&'a Value> {
    parent?.get(key)
}

/// `a || b`, as JavaScript reads the two: the first that is not empty.
fn either<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    let is_said = |value: &&Value| match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        _ => true,
    };
    first.filter(is_said).or(second)
}

fn first_text(values: &[Option<&Value>]) -> String {
    values
        .iter()
        .map(|value| meraki_text(*value, DEVICE_NAME))
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

fn read_mac(value: Option<&Value>) -> String {
    normalize_mac(&clean_mac(value)).unwrap_or_default()
}

fn first_of(values: [String; 3]) -> String {
    values
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

/// `readEnd`: an end that says nothing of what it is, is none.
fn read_end(value: Option<&Value>, nodes: &HashMap<String, &Object>) -> Option<LinkEnd> {
    let end = value?.as_object();
    let reference = object(end, "node");
    let node = nodes
        .get(&meraki_text(field(reference, "derivedId"), NODE_ID))
        .copied();
    let end_device = object(end, "device");
    let node_device = object(node, "device");
    let discovered = object(node, "discovered");
    let (lldp, cdp) = (object(discovered, "lldp"), object(discovered, "cdp"));
    let ports = object(end, "discovered");
    let (end_lldp, end_cdp) = (object(ports, "lldp"), object(ports, "cdp"));
    let model = meraki_text(field(node_device, "model"), MODEL);
    let read = LinkEnd {
        serial: clean_serial(either(
            field(end_device, "serial"),
            field(node_device, "serial"),
        )),
        name: first_text(&[
            field(end_device, "name"),
            field(node_device, "name"),
            field(lldp, "systemName"),
            field(cdp, "deviceId"),
        ]),
        port: read_port(either(field(end_lldp, "portId"), field(end_cdp, "portId"))),
        mac: first_of([
            read_mac(field(node, "mac")),
            read_mac(field(lldp, "chassisId")),
            String::new(),
        ]),
        ip: first_of([
            read_address(field(lldp, "managementAddress")),
            read_address(field(cdp, "managementAddress")),
            read_address(field(cdp, "address")),
        ]),
        platform: if model.is_empty() {
            first_text(&[field(cdp, "platform"), field(lldp, "systemDescription")])
        } else {
            format!("Meraki {model}")
        },
    };
    let says_something = [&read.serial, &read.name, &read.mac, &read.ip]
        .iter()
        .any(|text| !text.is_empty());
    says_something.then_some(read)
}

/// `readProtocols`: which of LLDP and CDP either end was found by.
fn read_protocols(ends: &[Value]) -> Vec<&'static str> {
    let mut protocols = Vec::new();
    for end in ends {
        let discovered = object(end.as_object(), "discovered");
        for protocol in ["lldp", "cdp"] {
            if object(discovered, protocol).is_some() && !protocols.contains(&protocol) {
                protocols.push(protocol);
            }
        }
    }
    protocols
}

/// What tells an end apart, with its port.
fn end_key(end: &LinkEnd) -> (String, String) {
    let who = [&end.serial, &end.mac, &end.name, &end.ip]
        .into_iter()
        .find(|text| !text.is_empty())
        .cloned()
        .unwrap_or_default();
    (who, end.port.clone())
}

/// `readMerakiLinks`: the links with one of the organization's boxes at an end, each once.
pub fn read_meraki_links(body: Option<&Value>) -> Vec<ControllerLink> {
    let answer = body.and_then(Value::as_object);
    let list = |key: &str| {
        field(answer, key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    };
    let mut nodes: HashMap<String, &Object> = HashMap::new();
    for node in list("nodes").iter().filter_map(Value::as_object) {
        let id = meraki_text(node.get("derivedId"), NODE_ID);
        if !id.is_empty() {
            nodes.entry(id).or_insert(node);
        }
    }
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for link in list("links").iter().filter_map(Value::as_object) {
        let ends = link
            .get("ends")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if ends.len() != 2 {
            continue;
        }
        let (Some(first), Some(second)) = (
            read_end(ends.first(), &nodes),
            read_end(ends.get(1), &nodes),
        ) else {
            continue;
        };
        let is_ours = !first.serial.is_empty() || !second.serial.is_empty();
        let is_same_box = !first.serial.is_empty() && first.serial == second.serial;
        if !is_ours || is_same_box {
            continue;
        }
        let mut key = [end_key(&first), end_key(&second)];
        key.sort();
        if !seen.insert(key) {
            continue;
        }
        links.push(ControllerLink {
            ends: [first, second],
            protocols: read_protocols(ends),
        });
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn topology() -> Value {
        json!({
            "nodes": [
                { "derivedId": "n1", "mac": "e0:55:3d:00:00:01",
                  "device": { "serial": "Q2SW-0001", "name": "Core", "model": "MS225-48" } },
                { "derivedId": "n2", "mac": "aa:bb:cc:00:00:02",
                  "discovered": {
                      "lldp": { "systemName": "esx-1", "systemDescription": "VMware ESX",
                                "managementAddress": "10.0.0.20" },
                      "cdp": null } },
                { "derivedId": "n3", "discovered": { "cdp": { "deviceId": "stranger" } } }
            ],
            "links": [
                { "ends": [
                    { "node": { "derivedId": "n1" }, "device": { "serial": "Q2SW-0001" },
                      "discovered": { "lldp": { "portId": "12" } } },
                    { "node": { "derivedId": "n2" }, "discovered": { "lldp": { "portId": "vmnic0" } } }
                ] },
                // The same link told from the other end.
                { "ends": [
                    { "node": { "derivedId": "n2" }, "discovered": { "lldp": { "portId": "vmnic0" } } },
                    { "node": { "derivedId": "n1" }, "discovered": { "lldp": { "portId": "12" } } }
                ] },
                // Between two boxes that are not the organization's, and a box to itself.
                { "ends": [ { "node": { "derivedId": "n2" } }, { "node": { "derivedId": "n3" } } ] },
                { "ends": [ { "node": { "derivedId": "n1" } }, { "node": { "derivedId": "n1" } } ] }
            ]
        })
    }

    #[test]
    fn a_link_is_read_once_with_both_its_ends() {
        let links = read_meraki_links(Some(&topology()));
        assert_eq!(links.len(), 1, "{links:?}");
        let link = links.first().cloned().unwrap_or_default();
        assert_eq!(link.protocols, vec!["lldp"]);
        let [core, host] = &link.ends;
        assert_eq!(
            (
                core.serial.as_str(),
                core.port.as_str(),
                core.platform.as_str()
            ),
            ("Q2SW-0001", "Port 12", "Meraki MS225-48")
        );
        assert_eq!(
            (host.name.as_str(), host.port.as_str(), host.mac.as_str()),
            ("esx-1", "vmnic0", "aa:bb:cc:00:00:02")
        );
        assert_eq!(
            (host.ip.as_str(), host.platform.as_str()),
            ("10.0.0.20", "VMware ESX")
        );
    }

    #[test]
    fn an_answer_that_is_no_topology_has_no_links() {
        assert!(read_meraki_links(None).is_empty());
        assert!(read_meraki_links(Some(&json!([]))).is_empty());
        assert!(read_meraki_links(Some(&json!({ "links": [ { "ends": [{}] } ] }))).is_empty());
    }
}
