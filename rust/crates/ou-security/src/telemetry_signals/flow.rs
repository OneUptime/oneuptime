//! What network flows say about an attack (`FlowSignals.ts`): one address reaching many service
//! ports of a host (a port scan) or one port on many hosts (a sweep), a lot of data sent from a
//! private address to the internet, and traffic with an address a threat intel feed knows.

use super::{
    build_telemetry_security_event, SecurityTelemetrySignal, SecurityTelemetrySourceKind,
    TelemetrySecurityEventInput,
};
use crate::log_parsers::client_address_trust::{get_security_address_scope, SecurityAddressScope};
use crate::log_parsers::js::{js_number_to_string, js_trim};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};

/// OCSF Network Activity, a flow's class.
pub const NETWORK_ACTIVITY_CLASS_UID: i32 = 4001;
/// Ports from here up are the ones a client connects from, never a service's.
pub const EPHEMERAL_PORT_START: u16 = 32768;
/// The service ports of one host that make a port scan.
pub const PORT_SCAN_MIN_PORTS: i64 = 25;
/// The hosts reached on one port that make a sweep.
pub const NETWORK_SWEEP_MIN_HOSTS: i64 = 30;
/// Ports clients reach many hosts on every day: DNS, the web and time.
pub const SWEEP_IGNORED_PORTS: [i64; 4] = [53, 80, 123, 443];
/// What one address sends another in one window to be a large transfer.
pub const LARGE_TRANSFER_MIN_BYTES: f64 = 1024.0 * 1024.0 * 1024.0;
/// The most rows of one signal a window makes events of.
pub const MAX_FLOW_ROWS_PER_SIGNAL: usize = 50;

/// The attributes of a flow's event (`FLOW_ATTRIBUTES`).
pub mod flow_attributes {
    /// Bytes sent.
    pub const BYTES: &str = "network.bytes";
    /// Packets sent.
    pub const PACKETS: &str = "network.packets";
    /// Flows counted.
    pub const FLOWS: &str = "network.flows";
    /// The transport protocol.
    pub const PROTOCOL: &str = "network.transport";
    /// How many ports.
    pub const DISTINCT_PORTS: &str = "network.distinct_ports";
    /// Some of them.
    pub const SAMPLE_PORTS: &str = "network.sample_ports";
    /// How many hosts.
    pub const DISTINCT_HOSTS: &str = "network.distinct_hosts";
    /// Some of them.
    pub const SAMPLE_HOSTS: &str = "network.sample_hosts";
    /// The network device that exported the flows.
    pub const DEVICE_ID: &str = "oneuptime.network_device.id";
    /// The window's start.
    pub const WINDOW_START: &str = "oneuptime.window.start";
    /// Its end.
    pub const WINDOW_END: &str = "oneuptime.window.end";
    /// The address a feed knows.
    pub const INDICATOR: &str = "oneuptime.threat_intel.address";
    /// How many additional matches were above the per-window signal limit.
    pub const OMITTED_COUNT: &str = "oneuptime.window.omitted_count";
    /// Sample of additional known-bad addresses omitted past the per-window limit.
    pub const OMITTED_ADDRESSES: &str = "oneuptime.threat_intel.omitted_addresses";
}

/// What every row of flows counts (`FlowRowBase`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlowRowBase {
    /// Bytes sent.
    pub bytes: f64,
    /// Packets sent.
    pub packets: f64,
    /// Flows counted.
    pub flows: f64,
    /// When the first started.
    pub first_seen: Option<DateTime<Utc>>,
    /// When the last ended.
    pub last_seen: Option<DateTime<Utc>>,
    /// The network device that exported them.
    pub device_id: String,
}

/// One address reaching many ports of another.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PortScanRow {
    /// What was counted.
    pub base: FlowRowBase,
    /// Who reached.
    pub src_ip: String,
    /// Whom.
    pub dst_ip: String,
    /// How many service ports.
    pub ports: i64,
    /// Some of them.
    pub sample_ports: Vec<i64>,
}

/// One address reaching one port on many hosts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NetworkSweepRow {
    /// What was counted.
    pub base: FlowRowBase,
    /// Who reached.
    pub src_ip: String,
    /// The port.
    pub dst_port: i64,
    /// How many hosts.
    pub hosts: i64,
    /// Some of them.
    pub sample_hosts: Vec<String>,
}

/// What one address sent another.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlowPairRow {
    /// What was counted.
    pub base: FlowRowBase,
    /// Who sent.
    pub src_ip: String,
    /// To whom.
    pub dst_ip: String,
    /// On which port.
    pub dst_port: i64,
    /// The IP protocol's number.
    pub protocol: i64,
}

/// The window flows were counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowWindow {
    /// Its start.
    pub from: DateTime<Utc>,
    /// Its end.
    pub to: DateTime<Utc>,
}

pub(super) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl FlowWindow {
    /// What an event's id names the window by (`getFlowWindowKey`).
    pub fn key(&self) -> String {
        iso(self.from)
    }
}

/// `getProtocolName`.
pub fn protocol_name(protocol: i64) -> String {
    match protocol {
        1 => "icmp".to_owned(),
        6 => "tcp".to_owned(),
        17 => "udp".to_owned(),
        58 => "ipv6-icmp".to_owned(),
        other if other > 0 => other.to_string(),
        _ => String::new(),
    }
}

/// `formatBytes`: "1.5 GB", "250 MB", "512 B".
pub fn format_bytes(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = if bytes.is_finite() {
        bytes.max(0.0)
    } else {
        0.0
    };
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 || value >= 100.0 {
        return format!("{} {}", js_number_to_string(value.round()), UNITS[unit]);
    }

    // toFixed(1), which rounds a half up.
    let tenths = (value * 10.0).round();
    format!(
        "{}.{} {}",
        js_number_to_string((tenths / 10.0).floor()),
        js_number_to_string(tenths % 10.0),
        UNITS[unit]
    )
}

/// `getFlowWindowAttributes`: what was counted, and in which window.
pub fn flow_window_attributes(window: &FlowWindow, row: &FlowRowBase) -> Map<String, Value> {
    let mut attributes = Map::new();
    let mut say = |key: &str, text: String| {
        attributes.insert(key.to_owned(), Value::String(text));
    };

    say(
        flow_attributes::BYTES,
        js_number_to_string(row.bytes.round()),
    );
    say(
        flow_attributes::PACKETS,
        js_number_to_string(row.packets.round()),
    );
    say(
        flow_attributes::FLOWS,
        js_number_to_string(row.flows.round()),
    );
    say(flow_attributes::WINDOW_START, iso(window.from));
    say(flow_attributes::WINDOW_END, iso(window.to));

    if !row.device_id.is_empty() {
        say(flow_attributes::DEVICE_ID, row.device_id.clone());
    }

    attributes
}

/// `getFlowEventTime`: when the first flow started, else the window's start.
pub fn flow_event_time(row: &FlowRowBase, window: &FlowWindow) -> DateTime<Utc> {
    row.first_seen.unwrap_or(window.from)
}

/// A port, as an event keeps it.
pub(super) fn event_port(port: i64) -> i32 {
    i32::try_from(port).unwrap_or(0)
}

/// The ports a message samples, in order.
pub(super) fn sample_ports_text(ports: &[i64]) -> String {
    let mut sample: Vec<i64> = ports.iter().copied().filter(|port| *port > 0).collect();
    sample.sort_unstable();
    sample
        .iter()
        .take(10)
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// The hosts a message samples, in order.
pub(super) fn sample_hosts_text(hosts: &[String]) -> String {
    let mut sample: Vec<&str> = hosts
        .iter()
        .map(String::as_str)
        .filter(|host| !host.is_empty())
        .collect();
    sample.sort_unstable();
    sample.truncate(10);
    sample.join(",")
}

/// What somebody who knows more of a flow's address says instead (`FlowEventStamp`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlowEventStamp {
    /// The message, when it is not the usual one.
    pub message: Option<String>,
    /// More attributes.
    pub attributes: Map<String, Value>,
}

/// `buildPortScanEvent`: one address reaching many service ports of one host.
pub fn build_port_scan_event(
    row: &PortScanRow,
    window: &FlowWindow,
    stamp: Option<FlowEventStamp>,
) -> Option<NormalizedEvent> {
    if row.ports < PORT_SCAN_MIN_PORTS || row.src_ip.is_empty() || row.dst_ip.is_empty() {
        return None;
    }

    let stamp = stamp.unwrap_or_default();
    let signal = SecurityTelemetrySignal::PortScan;
    let mut attributes = flow_window_attributes(window, &row.base);
    attributes.insert(
        flow_attributes::DISTINCT_PORTS.to_owned(),
        Value::String(row.ports.to_string()),
    );
    attributes.insert(
        flow_attributes::SAMPLE_PORTS.to_owned(),
        Value::String(sample_ports_text(&row.sample_ports)),
    );
    attributes.extend(stamp.attributes);

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: "Traffic".to_owned(),
            principal_ip: row.src_ip.clone(),
            target_ip: row.dst_ip.clone(),
            attributes,
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::NetworkFlows,
                signal,
                flow_event_time(&row.base, window),
                format!(
                    "flow:{}:{}:{}:{}",
                    signal.as_str(),
                    row.src_ip,
                    row.dst_ip,
                    window.key()
                ),
                NETWORK_ACTIVITY_CLASS_UID,
                OcsfSeverity::Medium,
                stamp.message.unwrap_or_else(|| {
                    format!(
                        "Port scan: {} reached {} ports on {}",
                        row.src_ip, row.ports, row.dst_ip
                    )
                }),
            )
        },
    ))
}

/// `buildNetworkSweepEvent`: one address reaching one service port on many hosts.
pub fn build_network_sweep_event(
    row: &NetworkSweepRow,
    window: &FlowWindow,
    stamp: Option<FlowEventStamp>,
) -> Option<NormalizedEvent> {
    if row.hosts < NETWORK_SWEEP_MIN_HOSTS
        || row.src_ip.is_empty()
        || SWEEP_IGNORED_PORTS.contains(&row.dst_port)
    {
        return None;
    }

    let stamp = stamp.unwrap_or_default();
    let signal = SecurityTelemetrySignal::NetworkSweep;
    let mut attributes = flow_window_attributes(window, &row.base);
    attributes.insert(
        flow_attributes::DISTINCT_HOSTS.to_owned(),
        Value::String(row.hosts.to_string()),
    );
    attributes.insert(
        flow_attributes::SAMPLE_HOSTS.to_owned(),
        Value::String(sample_hosts_text(&row.sample_hosts)),
    );
    attributes.extend(stamp.attributes);

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: "Traffic".to_owned(),
            principal_ip: row.src_ip.clone(),
            target_port: event_port(row.dst_port),
            attributes,
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::NetworkFlows,
                signal,
                flow_event_time(&row.base, window),
                format!(
                    "flow:{}:{}:{}:{}",
                    signal.as_str(),
                    row.src_ip,
                    row.dst_port,
                    window.key()
                ),
                NETWORK_ACTIVITY_CLASS_UID,
                OcsfSeverity::Medium,
                stamp.message.unwrap_or_else(|| {
                    format!(
                        "Network sweep: {} reached port {} on {} hosts",
                        row.src_ip, row.dst_port, row.hosts
                    )
                }),
            )
        },
    ))
}

/// `isOutboundPair`: from a private address to one on the internet, the way data leaves a network.
pub fn is_outbound_pair(src_ip: &str, dst_ip: &str) -> bool {
    get_security_address_scope(src_ip) == Some(SecurityAddressScope::Private)
        && get_security_address_scope(dst_ip) == Some(SecurityAddressScope::Public)
}

fn pair_attributes(row: &FlowPairRow, window: &FlowWindow) -> Map<String, Value> {
    let mut attributes = flow_window_attributes(window, &row.base);
    let protocol = protocol_name(row.protocol);

    if !protocol.is_empty() {
        attributes.insert(
            flow_attributes::PROTOCOL.to_owned(),
            Value::String(protocol),
        );
    }

    attributes
}

/// `buildLargeTransferEvent`: a private address sending a lot to a public one.
pub fn build_large_transfer_event(
    row: &FlowPairRow,
    window: &FlowWindow,
) -> Option<NormalizedEvent> {
    if row.base.bytes < LARGE_TRANSFER_MIN_BYTES || !is_outbound_pair(&row.src_ip, &row.dst_ip) {
        return None;
    }

    let signal = SecurityTelemetrySignal::LargeOutboundTransfer;
    let on_port = if row.dst_port == 0 {
        String::new()
    } else {
        format!(" on port {}", row.dst_port)
    };

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: "Traffic".to_owned(),
            principal_ip: row.src_ip.clone(),
            target_ip: row.dst_ip.clone(),
            target_port: event_port(row.dst_port),
            attributes: pair_attributes(row, window),
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::NetworkFlows,
                signal,
                flow_event_time(&row.base, window),
                format!(
                    "flow:{}:{}:{}:{}",
                    signal.as_str(),
                    row.src_ip,
                    row.dst_ip,
                    window.key()
                ),
                NETWORK_ACTIVITY_CLASS_UID,
                OcsfSeverity::Low,
                format!(
                    "Large transfer out: {} sent {} to {}{on_port}",
                    row.src_ip,
                    format_bytes(row.base.bytes),
                    row.dst_ip
                ),
            )
        },
    ))
}

/// `buildThreatIntelTrafficEvent`: traffic with an address a feed knows.
pub fn build_threat_intel_traffic_event(
    row: &FlowPairRow,
    window: &FlowWindow,
    known_address: &str,
) -> Option<NormalizedEvent> {
    if known_address.is_empty() || (row.src_ip != known_address && row.dst_ip != known_address) {
        return None;
    }

    let signal = SecurityTelemetrySignal::ThreatIntelTraffic;
    let mut attributes = pair_attributes(row, window);
    attributes.insert(
        flow_attributes::INDICATOR.to_owned(),
        Value::String(known_address.to_owned()),
    );
    let direction = if row.src_ip == known_address {
        "from"
    } else {
        "to"
    };
    let port = if row.dst_port == 0 {
        String::new()
    } else {
        format!(":{}", row.dst_port)
    };

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: "Traffic".to_owned(),
            principal_ip: row.src_ip.clone(),
            target_ip: row.dst_ip.clone(),
            target_port: event_port(row.dst_port),
            attributes,
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::NetworkFlows,
                signal,
                flow_event_time(&row.base, window),
                format!(
                    "flow:{}:{}:{}:{}:{}",
                    signal.as_str(),
                    row.src_ip,
                    row.dst_ip,
                    row.dst_port,
                    window.key()
                ),
                NETWORK_ACTIVITY_CLASS_UID,
                OcsfSeverity::High,
                format!(
                    "Traffic {direction} a known-bad address: {} → {}{port} ({})",
                    row.src_ip,
                    row.dst_ip,
                    format_bytes(row.base.bytes)
                ),
            )
        },
    ))
}

/// One summary event per window when traffic with known-bad addresses exceeded
/// [`MAX_FLOW_ROWS_PER_SIGNAL`], naming how many additional addresses or flow rows were left out
/// and carrying a sample of those addresses in attributes and observables so rules and analysts
/// still see them (#21792).
pub fn build_threat_intel_overflow_event(
    window: &FlowWindow,
    omitted_addresses: &[String],
    omitted_rows: u64,
) -> Option<NormalizedEvent> {
    if omitted_addresses.is_empty() && omitted_rows == 0 {
        return None;
    }

    let signal = SecurityTelemetrySignal::ThreatIntelTraffic;
    let omitted_count = (omitted_addresses.len() as u64).max(omitted_rows);
    let sample: Vec<String> = omitted_addresses.iter().take(20).cloned().collect();
    let mut attributes = Map::new();
    attributes.insert(
        flow_attributes::WINDOW_START.to_owned(),
        Value::String(iso(window.from)),
    );
    attributes.insert(
        flow_attributes::WINDOW_END.to_owned(),
        Value::String(iso(window.to)),
    );
    attributes.insert(
        flow_attributes::OMITTED_COUNT.to_owned(),
        Value::String(omitted_count.to_string()),
    );
    if !sample.is_empty() {
        attributes.insert(
            flow_attributes::OMITTED_ADDRESSES.to_owned(),
            Value::String(sample.join(",")),
        );
    }

    let message = if !omitted_addresses.is_empty() {
        let more = omitted_addresses.len().saturating_sub(sample.len());
        let tail = if more > 0 {
            format!(" (and {more} more)")
        } else {
            String::new()
        };
        let noun = if omitted_addresses.len() == 1 {
            "address"
        } else {
            "addresses"
        };
        format!(
            "Traffic with {} more known-bad {noun} (over the {MAX_FLOW_ROWS_PER_SIGNAL}-row window limit): {}{tail}",
            omitted_addresses.len(),
            sample.join(", ")
        )
    } else {
        format!(
            "Traffic with known-bad addresses exceeded the {MAX_FLOW_ROWS_PER_SIGNAL}-row window limit ({omitted_rows} more flow rows were left out)"
        )
    };

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: "Traffic".to_owned(),
            attributes,
            extra_observables: sample,
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::NetworkFlows,
                signal,
                window.from,
                format!("flow:{}:overflow:{}", signal.as_str(), window.key()),
                NETWORK_ACTIVITY_CLASS_UID,
                OcsfSeverity::High,
                message,
            )
        },
    ))
}

/// `selectThreatIntelCandidates`: the public addresses worth asking a feed about, each once, at
/// most `limit`.
pub fn select_threat_intel_candidates(addresses: &[String], limit: usize) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();

    for address in addresses {
        let value = js_trim(address);

        if candidates.len() >= limit {
            break;
        }

        if !value.is_empty()
            && !candidates.iter().any(|known| known == value)
            && get_security_address_scope(value) == Some(SecurityAddressScope::Public)
        {
            candidates.push(value.to_owned());
        }
    }

    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_signals::signal_of;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn window() -> FlowWindow {
        FlowWindow {
            from: at("2026-10-27T10:00:00Z"),
            to: at("2026-10-27T10:05:00Z"),
        }
    }

    fn base() -> FlowRowBase {
        FlowRowBase {
            bytes: 64_000.0,
            packets: 400.0,
            flows: 120.0,
            first_seen: Some(at("2026-10-27T10:00:10Z")),
            last_seen: Some(at("2026-10-27T10:04:50Z")),
            device_id: "0192f1a0-0000-7000-8000-00000000d001".to_owned(),
        }
    }

    fn port_scan(ports: i64) -> PortScanRow {
        PortScanRow {
            base: base(),
            src_ip: "198.51.100.23".to_owned(),
            dst_ip: "10.0.0.9".to_owned(),
            ports,
            sample_ports: vec![443, 22, 80, 3306, 8080],
        }
    }

    fn sweep(port: i64, hosts: i64) -> NetworkSweepRow {
        NetworkSweepRow {
            base: base(),
            src_ip: "10.0.0.5".to_owned(),
            dst_port: port,
            hosts,
            sample_hosts: vec!["10.0.1.9".to_owned(), "10.0.1.2".to_owned()],
        }
    }

    fn pair(src_ip: &str, dst_ip: &str, port: i64, bytes: f64) -> FlowPairRow {
        FlowPairRow {
            base: FlowRowBase { bytes, ..base() },
            src_ip: src_ip.to_owned(),
            dst_ip: dst_ip.to_owned(),
            dst_port: port,
            protocol: 6,
        }
    }

    fn text(event: &NormalizedEvent, key: &str) -> String {
        event
            .attributes
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    }

    #[test]
    fn a_port_scan_is_one_address_reaching_many_service_ports_of_one_host() {
        let Some(event) = build_port_scan_event(&port_scan(120), &window(), None) else {
            unreachable!("no event");
        };
        assert_eq!(
            event.message,
            "Port scan: 198.51.100.23 reached 120 ports on 10.0.0.9"
        );
        assert_eq!(event.class_name, "Network Activity");
        assert_eq!(event.principal_ip, "198.51.100.23");
        assert_eq!(event.target_ip, "10.0.0.9");
        assert_eq!(event.severity_name, "Medium");
        assert_eq!(event.product_name, "OneUptime Network Flows");
        assert_eq!(signal_of(&event), "port-scan");
        assert_eq!(
            text(&event, flow_attributes::SAMPLE_PORTS),
            "22,80,443,3306,8080"
        );
        assert_eq!(text(&event, flow_attributes::DISTINCT_PORTS), "120");
        assert_eq!(event.time, at("2026-10-27T10:00:10Z"));
        assert_eq!(event.mitre_techniques, ["T1046"]);
        assert_eq!(
            event.event_uid,
            "flow:port-scan:198.51.100.23:10.0.0.9:2026-10-27T10:00:00.000Z"
        );
        // It starts at the threshold.
        assert!(build_port_scan_event(&port_scan(25), &window(), None).is_some());
        assert!(build_port_scan_event(&port_scan(24), &window(), None).is_none());
    }

    #[test]
    fn a_sweep_is_one_service_port_on_many_hosts_never_one_clients_use_every_day() {
        let Some(event) = build_network_sweep_event(&sweep(22, 64), &window(), None) else {
            unreachable!("no event");
        };
        assert_eq!(
            event.message,
            "Network sweep: 10.0.0.5 reached port 22 on 64 hosts"
        );
        assert_eq!(event.target_port, 22);
        assert_eq!(
            text(&event, flow_attributes::SAMPLE_HOSTS),
            "10.0.1.2,10.0.1.9"
        );
        assert!(build_network_sweep_event(&sweep(22, 30), &window(), None).is_some());
        assert!(build_network_sweep_event(&sweep(22, 29), &window(), None).is_none());
        for port in SWEEP_IGNORED_PORTS {
            assert!(build_network_sweep_event(&sweep(port, 5000), &window(), None).is_none());
        }
    }

    #[test]
    fn a_large_transfer_is_only_the_way_data_leaves_a_network() {
        let gib = LARGE_TRANSFER_MIN_BYTES;
        let event = build_large_transfer_event(
            &pair("10.0.0.5", "203.0.113.50", 443, gib * 1.5),
            &window(),
        );
        assert_eq!(
            event.map(|e| (
                e.message.clone(),
                e.severity_name.clone(),
                text(&e, flow_attributes::PROTOCOL)
            )),
            Some((
                "Large transfer out: 10.0.0.5 sent 1.5 GB to 203.0.113.50 on port 443".to_owned(),
                "Low".to_owned(),
                "tcp".to_owned()
            ))
        );
        for (src, dst, bytes) in [
            ("203.0.113.50", "10.0.0.5", gib),
            ("10.0.0.5", "192.168.1.20", gib),
            ("10.0.0.5", "203.0.113.50", gib - 1.0),
            ("not an address", "8.8.8.8", gib),
        ] {
            assert!(build_large_transfer_event(&pair(src, dst, 443, bytes), &window()).is_none());
        }
    }

    #[test]
    fn traffic_with_a_known_bad_address_says_which_side_it_was_on() {
        let out = build_threat_intel_traffic_event(
            &pair("10.0.0.5", "203.0.113.50", 443, 2048.0),
            &window(),
            "203.0.113.50",
        );
        assert_eq!(
            out.as_ref().map(|e| e.message.as_str()),
            Some("Traffic to a known-bad address: 10.0.0.5 → 203.0.113.50:443 (2.0 KB)")
        );
        assert!(out.is_some_and(|e| e.observables.contains(&"203.0.113.50".to_owned())));
        let inbound = build_threat_intel_traffic_event(
            &pair("203.0.113.50", "10.0.0.5", 22, 64_000.0),
            &window(),
            "203.0.113.50",
        );
        assert_eq!(
            inbound.map(|e| e.message),
            Some(
                "Traffic from a known-bad address: 203.0.113.50 → 10.0.0.5:22 (62.5 KB)".to_owned()
            )
        );
        for known in ["198.51.100.1", ""] {
            assert!(build_threat_intel_traffic_event(
                &pair("10.0.0.5", "203.0.113.50", 443, 1.0),
                &window(),
                known
            )
            .is_none());
        }
    }

    #[test]
    fn only_public_addresses_are_asked_about_each_once_up_to_the_limit() {
        let addresses = [
            "10.0.0.5",
            "203.0.113.50",
            "203.0.113.50",
            "127.0.0.1",
            "198.51.100.9",
            "",
            "8.8.8.8",
        ]
        .map(str::to_owned);
        assert_eq!(
            select_threat_intel_candidates(&addresses, 2),
            ["203.0.113.50", "198.51.100.9"]
        );
    }

    #[test]
    fn amounts_of_data_and_protocols_read_as_a_person_writes_them() {
        const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
        for (bytes, words) in [
            (0.0, "0 B"),
            (512.0, "512 B"),
            (1280.0, "1.3 KB"),
            (1536.0, "1.5 KB"),
            (GIB, "1.0 GB"),
            (250.0 * 1024.0 * 1024.0, "250 MB"),
            (5.0 * GIB * 1024.0 * 1024.0, "5120 TB"),
        ] {
            assert_eq!(format_bytes(bytes), words);
        }
        assert_eq!(
            [6, 17, 1, 47, 0].map(protocol_name),
            ["tcp", "udp", "icmp", "47", ""]
        );
    }

    #[test]
    fn threat_intel_overflow_event_reports_omitted_addresses_and_rows() {
        assert!(build_threat_intel_overflow_event(&window(), &[], 0).is_none());

        let omitted: Vec<String> = (1..=40).map(|i| format!("198.51.100.{i}")).collect();
        let event = build_threat_intel_overflow_event(&window(), &omitted, 0);
        assert!(event.is_some());
        if let Some(event) = event {
            assert!(
                event.message.contains("40 more known-bad addresses"),
                "{}",
                event.message
            );
            assert!(event.message.contains("(and 20 more)"), "{}", event.message);
            assert_eq!(
                event
                    .attributes
                    .get(flow_attributes::OMITTED_COUNT)
                    .and_then(Value::as_str),
                Some("40")
            );
            assert_eq!(event.observables.len(), 20);
            assert!(event.observables.contains(&"198.51.100.1".to_string()));
        }

        let rows_only = build_threat_intel_overflow_event(&window(), &[], 12);
        assert!(rows_only.is_some_and(|event| {
            event.message.contains("12 more flow rows")
                && event
                    .attributes
                    .get(flow_attributes::OMITTED_COUNT)
                    .and_then(Value::as_str)
                    == Some("12")
        }));
    }
}
