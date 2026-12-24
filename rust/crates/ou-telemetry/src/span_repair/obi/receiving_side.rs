//! Which side of a connection saw a message of Kafka, MQTT or NATS (Node's
//! `ObiReceivingSideMessagingSpan.ts`, which has every case with its source in OBI).
//!
//! A broker that handles a publish, and a subscriber that is handed a delivery, are on the
//! receiving side. OBI 0.13 called those spans SERVER. From 0.14 their kind is the operation's, so
//! a broker would be a producer and a consumer of every topic it serves. They are stored as SERVER
//! again, which every reader of a queue's spans passes over.
//!
//! Two attributes still say the side. `service.peer.name` is on the spans of the client side only,
//! and `network.peer.port` is the same port as `server.port` there, and the connection's other end
//! on the receiving side. Without both ports, `server.address` names the server's end: the process
//! itself, by its service's name, on the receiving side.

use super::{said, CLIENT, CONSUMER};
use std::collections::BTreeMap;

/// The first port that a client is given for its end of a connection.
const EPHEMERAL_PORTS_FROM: u16 = 32_768;

/// The kind that a span of OBI's is stored with, when it is another than it came with.
pub(super) fn stored_kind(
    kind: Option<&str>,
    attributes: &BTreeMap<String, String>,
) -> Option<&'static str> {
    let is_reported = matches!(
        kind,
        Some("SPAN_KIND_PRODUCER" | "SPAN_KIND_INTERNAL" | CLIENT | CONSUMER)
    );
    (is_reported && is_receiving_side(attributes)).then_some("SPAN_KIND_SERVER")
}

fn is_receiving_side(attributes: &BTreeMap<String, String>) -> bool {
    let system = said(attributes, "messaging.system").unwrap_or_default();
    if !matches!(system, "kafka" | "mqtt" | "nats") {
        return false;
    }
    let operation = said(attributes, "messaging.operation.type").unwrap_or_default();
    // Only a NATS server writes a message to a subscriber.
    let is_nats_delivery = system == "nats" && operation == "process";
    let server_port = port(attributes, "server.port");
    let peer_port = port(attributes, "network.peer.port");
    let names_a_peer = ["service.peer.name", "peer.service"]
        .iter()
        .any(|key| said(attributes, key).is_some());

    if names_a_peer || (server_port.is_some() && server_port == peer_port) {
        // The client's side, but for two that a broker writes: a delivery, and a publish to a
        // subscriber, whose end of the connection is at a port it was given.
        let is_brokers_publish = matches!(system, "mqtt" | "nats")
            && operation == "send"
            && server_port.is_some_and(|port| port >= EPHEMERAL_PORTS_FROM)
            && (peer_port.is_none() || peer_port == server_port);
        return is_nats_delivery || is_brokers_publish;
    }
    let (Some(server_port), Some(peer_port)) = (server_port, peer_port) else {
        return names_itself(attributes, false);
    };
    // A delivery that OBI split off a NATS client's own request names the broker, at the port that
    // the broker listens on, and stays the client's.
    !(is_nats_delivery
        && !names_itself(attributes, true)
        && server_port < EPHEMERAL_PORTS_FROM
        && peer_port >= EPHEMERAL_PORTS_FROM)
}

/// Whether the server's end of the connection is the process that the span is of, or the node it
/// runs on: OBI names the address of a pod on its node's network by the node.
fn names_itself(attributes: &BTreeMap<String, String>, or_its_node: bool) -> bool {
    let is_named = |key: &str, address: &str| attributes.get(key).is_some_and(|n| n == address);
    said(attributes, "server.address").is_some_and(|address| {
        is_named("resource.service.name", address)
            || (or_its_node && is_named("resource.k8s.node.name", address))
    })
}

/// A port as OBI writes one: digits, without a sign or a leading zero.
fn port(attributes: &BTreeMap<String, String>, key: &str) -> Option<u16> {
    said(attributes, key)
        .filter(|text| !text.starts_with(['0', '+']))
        .and_then(|text| text.parse().ok())
}
