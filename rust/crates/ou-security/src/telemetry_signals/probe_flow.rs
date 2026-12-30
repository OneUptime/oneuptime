//! A port scan or a sweep from a OneUptime probe's address (`ProbeFlowSignals.ts`): held to the
//! probe's work destination by destination. All of it the probe's work is OneUptime's own
//! traffic, stored and set aside; what is beyond its work is a scan or a sweep as anyone's, and
//! says which address and which probe.

use super::flow::{
    build_network_sweep_event, build_port_scan_event, flow_attributes, flow_event_time,
    flow_window_attributes, sample_hosts_text, sample_ports_text, FlowEventStamp, FlowWindow,
    NetworkSweepRow, PortScanRow, NETWORK_ACTIVITY_CLASS_UID, NETWORK_SWEEP_MIN_HOSTS,
    PORT_SCAN_MIN_PORTS,
};
use super::probe_job::{ProbeJob, ProbeJobFlow, ProbeWork};
use super::{
    build_telemetry_security_event, SecurityTelemetrySignal, SecurityTelemetrySourceKind,
    TelemetrySecurityEventInput,
};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;
use serde_json::{Map, Value};

/// The attributes of a probe's traffic (`PROBE_FLOW_ATTRIBUTES`).
pub mod probe_flow_attributes {
    /// The probe's id.
    pub const PROBE_ID: &str = "oneuptime.probe.id";
    /// Its name.
    pub const PROBE_NAME: &str = "oneuptime.probe.name";
    /// Whose it is: the project's, the server's or OneUptime Cloud's.
    pub const PROBE_KIND: &str = "oneuptime.probe.kind";
    /// Whether the traffic is its work.
    pub const TRAFFIC: &str = "oneuptime.probe.traffic";
    /// What it looked like.
    pub const PATTERN: &str = "oneuptime.probe.pattern";
    /// The kinds of work.
    pub const WORK: &str = "oneuptime.probe.work";
    /// Destinations that are its work.
    pub const OWN_WORK_COUNT: &str = "oneuptime.probe.own_work_count";
    /// Destinations that are not.
    pub const OTHER_COUNT: &str = "oneuptime.probe.other_count";
    /// The port swept.
    pub const DESTINATION_PORT: &str = "oneuptime.probe.destination_port";
    /// The host scanned.
    pub const DESTINATION_ADDRESS: &str = "oneuptime.probe.destination_address";
}

const OWN_WORK: &str = "own-work";
const BEYOND_OWN_WORK: &str = "beyond-own-work";
const WORK_UNREAD: &str = "work-unread";
const PORT_SCAN: &str = "port-scan";
const NETWORK_SWEEP: &str = "network-sweep";
const SAMPLE_SIZE: usize = 10;

/// Whose a probe is (`OneUptimeProbeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OneUptimeProbeKind {
    /// The project's own.
    Project,
    /// The server's, every project's.
    Global,
    /// OneUptime Cloud's, known only by the addresses it checks from.
    OneUptimeCloud,
}

impl OneUptimeProbeKind {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
            Self::OneUptimeCloud => "oneuptime-cloud",
        }
    }
}

/// The probe an address is of (`ProbeFlowIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeFlowIdentity {
    /// Whose it is.
    pub kind: OneUptimeProbeKind,
    /// Its id; empty for OneUptime Cloud's.
    pub probe_id: String,
    /// Its name.
    pub name: String,
}

/// A destination of a sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSweepDestination {
    /// The host.
    pub dst_ip: String,
    /// The name the exporter gives it.
    pub dst_name: String,
    /// The IP protocol's number.
    pub protocol: i64,
}

/// A destination of a port scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeScanDestination {
    /// The port.
    pub dst_port: i64,
    /// The name the exporter gives the host.
    pub dst_name: String,
    /// The IP protocol's number.
    pub protocol: i64,
}

/// How much of a probe's traffic is its work (`ProbeTrafficSplit`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProbeTrafficSplit {
    /// Destinations that are.
    pub own_work: i64,
    /// The kinds of work they are.
    pub works: Vec<ProbeWork>,
    /// Destinations that are not.
    pub other: i64,
    /// Some of them.
    pub sample_other: Vec<String>,
}

fn join_words(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `describeProbeWorks`: "device polling, network discovery and monitors".
pub fn describe_probe_works(works: &[ProbeWork]) -> String {
    let words: Vec<&str> = [
        (ProbeWork::DevicePolling, "device polling"),
        (ProbeWork::Discovery, "network discovery"),
        (ProbeWork::Monitor, "monitors"),
    ]
    .into_iter()
    .filter(|(work, _)| works.contains(work))
    .map(|(_, words)| words)
    .collect();

    join_words(&words)
}

/// `describeProbe`.
pub fn describe_probe(probe: &ProbeFlowIdentity) -> String {
    let name = js_trim(&probe.name);

    match (probe.kind, name.is_empty()) {
        (OneUptimeProbeKind::OneUptimeCloud, _) => "OneUptime Cloud".to_owned(),
        (OneUptimeProbeKind::Global, false) => format!("OneUptime probe \"{name}\""),
        (OneUptimeProbeKind::Global, true) => "a OneUptime probe".to_owned(),
        (OneUptimeProbeKind::Project, false) => format!("probe \"{name}\""),
        (OneUptimeProbeKind::Project, true) => "one of your probes".to_owned(),
    }
}

fn plural(count: i64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Destinations by key, each the probe's only when every one of its flows is. A read cut at its
/// limit may have left flows of its last destination out, so that one is not.
fn split_of(
    destinations: impl Iterator<Item = (String, Option<ProbeWork>)>,
    total: i64,
    is_cut: bool,
    sort: impl Fn(&mut Vec<String>),
) -> ProbeTrafficSplit {
    let mut tallies: Vec<(String, bool, Vec<ProbeWork>)> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut last = None;

    for (key, work) in destinations {
        let at = *index.entry(key.clone()).or_insert_with(|| {
            tallies.push((key, true, Vec::new()));
            tallies.len() - 1
        });

        match work {
            Some(work) => tallies[at].2.push(work),
            None => tallies[at].1 = false,
        }

        last = Some(at);
    }

    if let Some(last) = last.filter(|_| is_cut) {
        tallies[last].1 = false;
    }

    let mut split = ProbeTrafficSplit::default();

    for (key, is_own, works) in &tallies {
        if *is_own {
            split.own_work += 1;
            split.works.extend(works);
        } else {
            split.sample_other.push(key.clone());
        }
    }

    split.works.sort_unstable();
    split.works.dedup();
    let read = i64::try_from(tallies.len()).unwrap_or(i64::MAX);
    let beyond = i64::try_from(split.sample_other.len()).unwrap_or(i64::MAX);
    split.other = beyond + (total - read).max(0);
    sort(&mut split.sample_other);
    split.sample_other.truncate(SAMPLE_SIZE);
    split
}

/// `splitProbeSweep`: a sweep's hosts, held to the probe's work.
pub fn split_probe_sweep(
    row: &NetworkSweepRow,
    destinations: &[ProbeSweepDestination],
    is_cut: bool,
    job: &ProbeJob,
) -> ProbeTrafficSplit {
    split_of(
        destinations.iter().map(|destination| {
            (
                destination.dst_ip.clone(),
                job.find_work(&ProbeJobFlow {
                    dst_ip: &destination.dst_ip,
                    dst_name: &destination.dst_name,
                    dst_port: row.dst_port,
                    protocol: destination.protocol,
                }),
            )
        }),
        row.hosts,
        is_cut,
        |keys| keys.sort_unstable(),
    )
}

/// `splitProbePortScan`: a scan's ports, held to the probe's work.
pub fn split_probe_port_scan(
    row: &PortScanRow,
    destinations: &[ProbeScanDestination],
    is_cut: bool,
    job: &ProbeJob,
) -> ProbeTrafficSplit {
    split_of(
        destinations.iter().map(|destination| {
            (
                destination.dst_port.to_string(),
                job.find_work(&ProbeJobFlow {
                    dst_ip: &row.dst_ip,
                    dst_name: &destination.dst_name,
                    dst_port: destination.dst_port,
                    protocol: destination.protocol,
                }),
            )
        }),
        row.ports,
        is_cut,
        |keys| keys.sort_by_key(|key| key.parse::<i64>().unwrap_or(0)),
    )
}

fn probe_attributes(
    probe: &ProbeFlowIdentity,
    traffic: &str,
    pattern: &str,
    split: Option<&ProbeTrafficSplit>,
) -> Map<String, Value> {
    let mut attributes = Map::new();
    let mut say = |key: &str, text: String| {
        if !text.is_empty() {
            attributes.insert(key.to_owned(), Value::String(text));
        }
    };

    say(
        probe_flow_attributes::PROBE_KIND,
        probe.kind.as_str().to_owned(),
    );
    say(probe_flow_attributes::TRAFFIC, traffic.to_owned());
    say(probe_flow_attributes::PATTERN, pattern.to_owned());
    say(probe_flow_attributes::PROBE_ID, probe.probe_id.clone());
    say(
        probe_flow_attributes::PROBE_NAME,
        js_trim(&probe.name).to_owned(),
    );

    if let Some(split) = split {
        say(
            probe_flow_attributes::OWN_WORK_COUNT,
            split.own_work.to_string(),
        );
        say(probe_flow_attributes::OTHER_COUNT, split.other.to_string());
        say(
            probe_flow_attributes::WORK,
            split
                .works
                .iter()
                .map(|work| work.as_str())
                .collect::<Vec<_>>()
                .join(","),
        );
    }

    attributes
}

/// ", besides 3 hosts of its device polling", when some of it is the probe's work.
fn besides(split: &ProbeTrafficSplit, one: &str, many: &str) -> String {
    if split.own_work > 0 {
        format!(
            ", besides {} of its {}",
            plural(split.own_work, one, many),
            describe_probe_works(&split.works)
        )
    } else {
        String::new()
    }
}

/// "all of them its device polling", or how many are and how many others there are.
fn own_work_words(split: &ProbeTrafficSplit, too_few_to_be: &str) -> String {
    let works = describe_probe_works(&split.works);

    if split.other == 0 {
        format!("all of them its {works}")
    } else {
        format!(
            "{} of them its {works} and {}, too few to be a {too_few_to_be}",
            split.own_work,
            plural(split.other, "other", "others")
        )
    }
}

/// `buildProbeNetworkSweepEvent`: a sweep from a probe's address. `split` is `None` when what the
/// probe is set to do could not be read: the sweep is then anyone's, and says so.
pub fn build_probe_network_sweep_event(
    row: &NetworkSweepRow,
    window: &FlowWindow,
    probe: &ProbeFlowIdentity,
    split: Option<&ProbeTrafficSplit>,
) -> Option<NormalizedEvent> {
    let described = describe_probe(probe);
    let whose = format!("{}, an address of {described},", row.src_ip);
    let Some(split) = split else {
        return build_network_sweep_event(
            row,
            window,
            Some(FlowEventStamp {
                message: Some(format!(
                    "Network sweep: {whose} reached port {} on {} hosts. What the probe is set to check could not be read.",
                    row.dst_port, row.hosts
                )),
                attributes: probe_attributes(probe, WORK_UNREAD, NETWORK_SWEEP, None),
            }),
        );
    };

    if split.other >= NETWORK_SWEEP_MIN_HOSTS {
        return build_network_sweep_event(
            &NetworkSweepRow {
                hosts: split.other,
                sample_hosts: split.sample_other.clone(),
                ..row.clone()
            },
            window,
            Some(FlowEventStamp {
                message: Some(format!(
                    "Network sweep: {whose} reached port {} on {} hosts the probe is not set to check{}",
                    row.dst_port,
                    split.other,
                    besides(split, "host", "hosts")
                )),
                attributes: probe_attributes(probe, BEYOND_OWN_WORK, NETWORK_SWEEP, Some(split)),
            }),
        );
    }

    if row.hosts < NETWORK_SWEEP_MIN_HOSTS || row.src_ip.is_empty() {
        return None;
    }

    let signal = SecurityTelemetrySignal::OneUptimeProbeTraffic;
    let mut attributes = flow_window_attributes(window, &row.base);
    for (key, text) in [
        (flow_attributes::DISTINCT_HOSTS, row.hosts.to_string()),
        (
            flow_attributes::SAMPLE_HOSTS,
            sample_hosts_text(&row.sample_hosts),
        ),
        (
            probe_flow_attributes::DESTINATION_PORT,
            row.dst_port.to_string(),
        ),
    ] {
        attributes.insert(key.to_owned(), Value::String(text));
    }
    attributes.extend(probe_attributes(
        probe,
        OWN_WORK,
        NETWORK_SWEEP,
        Some(split),
    ));

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: "Traffic".to_owned(),
            principal_ip: row.src_ip.clone(),
            attributes,
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::NetworkFlows,
                signal,
                flow_event_time(&row.base, window),
                format!(
                    "flow:{}:{NETWORK_SWEEP}:{}:{}:{}",
                    signal.as_str(),
                    row.src_ip,
                    row.dst_port,
                    window.key()
                ),
                NETWORK_ACTIVITY_CLASS_UID,
                OcsfSeverity::Informational,
                format!(
                "OneUptime's own probe traffic: {} ({described}) reached port {} on {} hosts, {}",
                row.src_ip,
                row.dst_port,
                row.hosts,
                own_work_words(split, "sweep")
            ),
            )
        },
    ))
}

/// `buildProbePortScanEvent`: a port scan from a probe's address, as
/// [`build_probe_network_sweep_event`] has a sweep.
pub fn build_probe_port_scan_event(
    row: &PortScanRow,
    window: &FlowWindow,
    probe: &ProbeFlowIdentity,
    split: Option<&ProbeTrafficSplit>,
) -> Option<NormalizedEvent> {
    let described = describe_probe(probe);
    let whose = format!("{}, an address of {described},", row.src_ip);
    let Some(split) = split else {
        return build_port_scan_event(
            row,
            window,
            Some(FlowEventStamp {
                message: Some(format!(
                    "Port scan: {whose} reached {} ports on {}. What the probe is set to check could not be read.",
                    row.ports, row.dst_ip
                )),
                attributes: probe_attributes(probe, WORK_UNREAD, PORT_SCAN, None),
            }),
        );
    };

    if split.other >= PORT_SCAN_MIN_PORTS {
        return build_port_scan_event(
            &PortScanRow {
                ports: split.other,
                sample_ports: split
                    .sample_other
                    .iter()
                    .filter_map(|port| port.parse().ok())
                    .collect(),
                ..row.clone()
            },
            window,
            Some(FlowEventStamp {
                message: Some(format!(
                    "Port scan: {whose} reached {} ports on {} the probe is not set to check{}",
                    split.other,
                    row.dst_ip,
                    besides(split, "port", "ports")
                )),
                attributes: probe_attributes(probe, BEYOND_OWN_WORK, PORT_SCAN, Some(split)),
            }),
        );
    }

    if row.ports < PORT_SCAN_MIN_PORTS || row.src_ip.is_empty() || row.dst_ip.is_empty() {
        return None;
    }

    let signal = SecurityTelemetrySignal::OneUptimeProbeTraffic;
    let mut attributes = flow_window_attributes(window, &row.base);
    for (key, text) in [
        (flow_attributes::DISTINCT_PORTS, row.ports.to_string()),
        (
            flow_attributes::SAMPLE_PORTS,
            sample_ports_text(&row.sample_ports),
        ),
        (
            probe_flow_attributes::DESTINATION_ADDRESS,
            row.dst_ip.clone(),
        ),
    ] {
        attributes.insert(key.to_owned(), Value::String(text));
    }
    attributes.extend(probe_attributes(probe, OWN_WORK, PORT_SCAN, Some(split)));

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: "Traffic".to_owned(),
            principal_ip: row.src_ip.clone(),
            extra_observables: vec![row.dst_ip.clone()],
            attributes,
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::NetworkFlows,
                signal,
                flow_event_time(&row.base, window),
                format!(
                    "flow:{}:{PORT_SCAN}:{}:{}:{}",
                    signal.as_str(),
                    row.src_ip,
                    row.dst_ip,
                    window.key()
                ),
                NETWORK_ACTIVITY_CLASS_UID,
                OcsfSeverity::Informational,
                format!(
                    "OneUptime's own probe traffic: {} ({described}) reached {} ports on {}, {}",
                    row.src_ip,
                    row.ports,
                    row.dst_ip,
                    own_work_words(split, "scan")
                ),
            )
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_signals::flow::FlowRowBase;
    use crate::telemetry_signals::probe_job::{
        device_poll_target, discovery_scan_range, ProbeJobDiscoveryScan, ProbeJobProtocol,
        ProbeJobService, ProbeJobTarget,
    };
    use crate::telemetry_signals::signal_of;
    use chrono::{DateTime, Duration, Utc};

    const TCP: i64 = 6;
    const UDP: i64 = 17;

    fn office() -> ProbeFlowIdentity {
        ProbeFlowIdentity {
            kind: OneUptimeProbeKind::Project,
            probe_id: "0192f1a0-0000-7000-8000-0000000c0001".to_owned(),
            name: "Office probe".to_owned(),
        }
    }

    fn window() -> FlowWindow {
        let from = DateTime::<Utc>::UNIX_EPOCH;
        FlowWindow {
            from,
            to: from + Duration::minutes(5),
        }
    }

    fn hosts(count: usize) -> Vec<String> {
        (1..=count).map(|index| format!("10.0.0.{index}")).collect()
    }

    fn sweep(hosts: &[String]) -> NetworkSweepRow {
        NetworkSweepRow {
            base: FlowRowBase::default(),
            src_ip: "10.0.0.250".to_owned(),
            dst_port: 161,
            hosts: i64::try_from(hosts.len()).unwrap_or(0),
            sample_hosts: hosts.iter().take(10).cloned().collect(),
        }
    }

    fn reached(hosts: &[String], protocol: i64) -> Vec<ProbeSweepDestination> {
        hosts
            .iter()
            .map(|host| ProbeSweepDestination {
                dst_ip: host.clone(),
                dst_name: String::new(),
                protocol,
            })
            .collect()
    }

    fn polling(devices: &[String]) -> ProbeJob {
        let mut job = ProbeJob::default();
        for device in devices {
            if let Some(target) = device_poll_target(device, 161) {
                job.add_target(&target);
            }
        }
        job
    }

    #[test]
    fn polling_exactly_its_devices_is_the_probes_own_traffic_set_aside() {
        let devices = hosts(40);
        let row = sweep(&devices);
        let split = split_probe_sweep(&row, &reached(&devices, UDP), false, &polling(&devices));
        assert_eq!(
            split,
            ProbeTrafficSplit {
                own_work: 40,
                works: vec![ProbeWork::DevicePolling],
                other: 0,
                sample_other: Vec::new(),
            }
        );
        let Some(event) = build_probe_network_sweep_event(&row, &window(), &office(), Some(&split))
        else {
            unreachable!("no event");
        };
        assert_eq!(signal_of(&event), "oneuptime-probe-traffic");
        assert_eq!(event.severity_name, "Informational");
        assert_eq!(
            event.message,
            "OneUptime's own probe traffic: 10.0.0.250 (probe \"Office probe\") reached port 161 on 40 hosts, all of them its device polling"
        );
    }

    #[test]
    fn a_host_beyond_its_work_by_address_protocol_or_not_read_counts_against_it() {
        let devices = hosts(40);
        let job = polling(&devices);
        let mut more = devices.clone();
        more.push("10.9.9.9".to_owned());
        let split = split_probe_sweep(&sweep(&more), &reached(&more, UDP), false, &job);
        assert_eq!((split.own_work, split.other), (40, 1));
        assert_eq!(split.sample_other, ["10.9.9.9"]);

        // SNMP over TCP is nothing the probe sends, whatever else it sent the host.
        let mut tcp = reached(&devices, UDP);
        tcp.extend(reached(&devices[..1], TCP));
        let split = split_probe_sweep(&sweep(&devices), &tcp, false, &job);
        assert_eq!((split.own_work, split.other), (39, 1));

        // Hosts the read did not reach, and the last one of a read cut at its limit.
        let mut sixty = sweep(&devices);
        sixty.hosts = 60;
        let split = split_probe_sweep(&sixty, &reached(&devices, UDP), false, &job);
        assert_eq!((split.own_work, split.other), (40, 20));
        let split = split_probe_sweep(&sweep(&devices), &reached(&devices, UDP), true, &job);
        assert_eq!((split.own_work, split.other), (39, 1));
        assert_eq!(split.sample_other, ["10.0.0.40"]);
    }

    #[test]
    fn a_sweep_beyond_its_work_is_a_sweep_that_names_the_probe() {
        let polled = hosts(5);
        let all = hosts(60);
        let row = sweep(&all);
        let split = split_probe_sweep(&row, &reached(&all, UDP), false, &polling(&polled));
        let Some(event) = build_probe_network_sweep_event(&row, &window(), &office(), Some(&split))
        else {
            unreachable!("no event");
        };
        assert_eq!(signal_of(&event), "network-sweep");
        assert_eq!(event.severity_name, "Medium");
        assert_eq!(
            event.message,
            "Network sweep: 10.0.0.250, an address of probe \"Office probe\", reached port 161 on 55 hosts the probe is not set to check, besides 5 hosts of its device polling"
        );
        // Its work unread: the sweep is anyone's, and says why.
        let unread = build_probe_network_sweep_event(&row, &window(), &office(), None);
        assert_eq!(
            unread.map(|e| (signal_of(&e).to_owned(), e.message)),
            Some((
                "network-sweep".to_owned(),
                "Network sweep: 10.0.0.250, an address of probe \"Office probe\", reached port 161 on 60 hosts. What the probe is set to check could not be read.".to_owned()
            ))
        );
    }

    #[test]
    fn a_port_scan_is_held_to_the_probes_port_monitors() {
        let ports: Vec<i64> = (8000..8026).collect();
        let mut job = ProbeJob::default();
        for port in &ports {
            job.add_target(&ProbeJobTarget {
                host: "10.0.0.9".to_owned(),
                services: vec![ProbeJobService::new(
                    ProbeJobProtocol::Tcp,
                    *port,
                    ProbeWork::Monitor,
                )],
            });
        }
        let scan = |dst_ip: &str, ports: &[i64]| PortScanRow {
            base: FlowRowBase::default(),
            src_ip: "10.0.0.250".to_owned(),
            dst_ip: dst_ip.to_owned(),
            ports: i64::try_from(ports.len()).unwrap_or(0),
            sample_ports: ports.iter().take(10).copied().collect(),
        };
        let reached = |ports: &[i64]| -> Vec<ProbeScanDestination> {
            ports
                .iter()
                .map(|port| ProbeScanDestination {
                    dst_port: *port,
                    dst_name: String::new(),
                    protocol: TCP,
                })
                .collect()
        };
        let row = scan("10.0.0.9", &ports);
        let split = split_probe_port_scan(&row, &reached(&ports), false, &job);
        assert_eq!((split.own_work, split.other), (26, 0));
        let own = build_probe_port_scan_event(&row, &window(), &office(), Some(&split));
        assert_eq!(
            own.map(|e| e.message),
            Some("OneUptime's own probe traffic: 10.0.0.250 (probe \"Office probe\") reached 26 ports on 10.0.0.9, all of them its monitors".to_owned())
        );
        // Ports it does not monitor, sampled in port order.
        let mut more = ports.clone();
        more.extend([23, 22]);
        let split = split_probe_port_scan(&scan("10.0.0.9", &more), &reached(&more), false, &job);
        assert_eq!((split.own_work, split.other), (26, 2));
        assert_eq!(split.sample_other, ["22", "23"]);
        // The same ports on another host are a scan.
        let other = scan("10.0.0.10", &ports);
        let split = split_probe_port_scan(&other, &reached(&ports), false, &job);
        assert_eq!(split.own_work, 0);
        let event = build_probe_port_scan_event(&other, &window(), &office(), Some(&split));
        assert_eq!(
            event.map(|e| signal_of(&e).to_owned()),
            Some("port-scan".to_owned())
        );
        // When the probe's own work could not be read (`split == None`), emit a work-unread port scan.
        let unread = build_probe_port_scan_event(&row, &window(), &office(), None);
        assert!(unread.as_ref().is_some_and(|e| {
            e.message
                .contains("What the probe is set to check could not be read.")
                && e.attributes.get(probe_flow_attributes::TRAFFIC)
                    == Some(&Value::String(WORK_UNREAD.to_owned()))
        }));
    }

    #[test]
    fn the_kinds_of_work_are_named_in_order() {
        let devices = hosts(40);
        let mut job = polling(&devices[..20]);
        if let Some(range) = discovery_scan_range(&ProbeJobDiscoveryScan {
            cidr: "10.0.0.0/24".to_owned(),
            ..ProbeJobDiscoveryScan::default()
        }) {
            job.add_range(range);
        }
        let split = split_probe_sweep(&sweep(&devices), &reached(&devices, UDP), false, &job);
        assert_eq!(
            split.works,
            [ProbeWork::DevicePolling, ProbeWork::Discovery]
        );
        assert_eq!(
            describe_probe_works(&[
                ProbeWork::Monitor,
                ProbeWork::DevicePolling,
                ProbeWork::Discovery
            ]),
            "device polling, network discovery and monitors"
        );
    }
}
