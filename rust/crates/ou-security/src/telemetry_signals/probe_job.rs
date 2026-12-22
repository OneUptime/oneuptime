//! What a OneUptime probe is set to do, as the network sees it (`ProbeJob.ts`): the devices it
//! polls, the ranges its discovery scans sweep and the destinations its monitors check, each with
//! the protocol and port it sends there. A flow from a probe's address is the probe's own only
//! when it is exactly that.

use crate::log_parsers::client_address_trust::NetworkAddressBlock;
use crate::log_parsers::js::js_trim;
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;

/// The kinds of work a probe does (`ProbeWork`), in the order a sentence names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProbeWork {
    /// Polling a network device.
    DevicePolling,
    /// A network discovery scan.
    Discovery,
    /// A monitor's check.
    Monitor,
}

impl ProbeWork {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DevicePolling => "device-polling",
            Self::Discovery => "discovery",
            Self::Monitor => "monitor",
        }
    }
}

/// The protocols a probe sends (`ProbeJobProtocol`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeJobProtocol {
    /// TCP.
    Tcp,
    /// UDP.
    Udp,
    /// ICMP, of IPv4 or IPv6.
    Icmp,
}

/// `getProbeJobProtocol`: the protocol of a flow, none for one a probe never sends.
pub fn probe_job_protocol(protocol: i64) -> Option<ProbeJobProtocol> {
    match protocol {
        6 => Some(ProbeJobProtocol::Tcp),
        17 => Some(ProbeJobProtocol::Udp),
        1 | 58 => Some(ProbeJobProtocol::Icmp),
        _ => None,
    }
}

/// What a probe sends a destination, and for what (`ProbeJobService`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeJobService {
    /// The protocol.
    pub protocol: ProbeJobProtocol,
    /// The port; 0 for ICMP.
    pub port: i64,
    /// The work.
    pub work: ProbeWork,
}

impl ProbeJobService {
    /// A service; ICMP has no port.
    pub fn new(protocol: ProbeJobProtocol, port: i64, work: ProbeWork) -> Self {
        Self {
            protocol,
            port: if protocol == ProbeJobProtocol::Icmp {
                0
            } else {
                port
            },
            work,
        }
    }
}

/// A destination of a probe's work, by address or name (`ProbeJobTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeJobTarget {
    /// The address or name.
    pub host: String,
    /// What the probe sends there.
    pub services: Vec<ProbeJobService>,
}

/// SNMP's port.
pub const SNMP_PORT: i64 = 161;
/// NetBIOS names' port.
pub const NETBIOS_NAME_SERVICE_PORT: i64 = 137;
const HTTP_PORT: i64 = 80;
const HTTPS_PORT: i64 = 443;
/// How long after a discovery scan ended its flows may still arrive.
pub const DISCOVERY_FLOW_GRACE_IN_MINUTES: i64 = 15;

/// The monitors whose checks a flow can be matched to (`PROBE_JOB_MONITOR_TYPES`).
pub const PROBE_JOB_MONITOR_TYPES: [&str; 6] =
    ["Port", "Ping", "IP", "Website", "API", "SSL Certificate"];

/// `NetworkAddressBlockUtil.canonicalAddress`: an address as flows and probes are compared by,
/// none for a subnet or a name.
pub fn canonical_network_address(value: &str) -> Option<String> {
    if value.contains('/') {
        return None;
    }

    NetworkAddressBlock::parse(value).map(|block| block.text)
}

/// `normalizeProbeJobName`: a DNS name without case or the root's dot.
pub fn normalize_probe_job_name(name: &str) -> String {
    let text = js_trim(name).to_lowercase();

    match text.strip_suffix('.') {
        Some(name) => name.to_owned(),
        None => text,
    }
}

fn is_port(port: i64) -> bool {
    (1..=65_535).contains(&port)
}

/// The addresses a discovery scan sweeps: IPv4, as a CIDR or octet ranges (`ScanTargetUtil`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ScanTarget {
    Cidr { network: u32, size: u64 },
    OctetRanges([(u8, u8); 4]),
}

fn octet(text: &str) -> Option<u8> {
    if text.is_empty() || text.len() > 3 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    text.parse().ok()
}

fn octets(text: &str) -> Option<[u8; 4]> {
    let parts: Vec<u8> = text.split('.').map(octet).collect::<Option<_>>()?;
    parts.try_into().ok()
}

impl ScanTarget {
    fn parse(target: &str) -> Option<Self> {
        let target = js_trim(target);

        if target.is_empty() || target.len() > 64 {
            return None;
        }

        if let Some((address, prefix)) = target.split_once('/') {
            let network = u32::from_be_bytes(octets(address)?);
            let prefix = octet(prefix).filter(|prefix| *prefix <= 32)?;
            let host_bits = 32 - u32::from(prefix);
            let size = 1u64 << host_bits;
            let mask = u32::MAX.checked_shl(host_bits).unwrap_or(0);

            return Some(Self::Cidr {
                network: network & mask,
                size,
            });
        }

        let ranges: Vec<(u8, u8)> = target
            .split('.')
            .map(|term| {
                let (low, high) = match term.split_once('-') {
                    Some((low, high)) => (octet(low)?, octet(high)?),
                    None => (octet(term)?, octet(term)?),
                };

                (low <= high).then_some((low, high))
            })
            .collect::<Option<_>>()?;

        Some(Self::OctetRanges(ranges.try_into().ok()?))
    }

    fn contains(&self, address: &str) -> bool {
        let Some(octets) = octets(js_trim(address)) else {
            return false;
        };

        match self {
            Self::Cidr { network, size } => {
                let address = u64::from(u32::from_be_bytes(octets));
                let network = u64::from(*network);
                (network..network + size).contains(&address)
            }
            Self::OctetRanges(ranges) => ranges
                .iter()
                .zip(octets)
                .all(|((low, high), octet)| (*low..=*high).contains(&octet)),
        }
    }
}

/// A range a discovery scan sweeps (`ProbeJobRange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeJobRange {
    target: ScanTarget,
    services: Vec<ProbeJobService>,
}

/// A flow, as it is held to a probe's work (`ProbeJobFlow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeJobFlow<'a> {
    /// The address it went to.
    pub dst_ip: &'a str,
    /// The name the exporter gives that address, when it gives one.
    pub dst_name: &'a str,
    /// The port.
    pub dst_port: i64,
    /// The IP protocol's number.
    pub protocol: i64,
}

type ServicesByKey = Vec<(String, Vec<ProbeJobService>)>;

fn add_services(map: &mut ServicesByKey, key: &str, services: &[ProbeJobService]) {
    let index = match map.iter().position(|(known, _)| known == key) {
        Some(index) => index,
        None => {
            map.push((key.to_owned(), Vec::new()));
            map.len() - 1
        }
    };

    for service in services {
        if !map[index].1.contains(service) {
            map[index].1.push(*service);
        }
    }
}

fn service_for(
    services: Option<&[ProbeJobService]>,
    protocol: ProbeJobProtocol,
    port: i64,
) -> Option<ProbeWork> {
    services?
        .iter()
        .find(|service| {
            service.protocol == protocol
                && (protocol == ProbeJobProtocol::Icmp || service.port == port)
        })
        .map(|service| service.work)
}

fn services_of<'a>(map: &'a ServicesByKey, key: &str) -> Option<&'a [ProbeJobService]> {
    map.iter()
        .find(|(known, _)| known == key)
        .map(|(_, services)| services.as_slice())
}

/// What a probe, or several, are set to do (`ProbeJob`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeJob {
    addresses: ServicesByKey,
    names: ServicesByKey,
    ranges: Vec<ProbeJobRange>,
}

impl ProbeJob {
    /// Adds a destination, by its address or its name.
    pub fn add_target(&mut self, target: &ProbeJobTarget) {
        if target.services.is_empty() {
            return;
        }

        if let Some(address) = canonical_network_address(&target.host) {
            add_services(&mut self.addresses, &address, &target.services);
            return;
        }

        let name = normalize_probe_job_name(&target.host);

        if !name.is_empty() {
            add_services(&mut self.names, &name, &target.services);
        }
    }

    /// Adds a range a discovery scan sweeps.
    pub fn add_range(&mut self, range: ProbeJobRange) {
        if !range.services.is_empty() {
            self.ranges.push(range);
        }
    }

    /// Adds the addresses a name of the job resolves to.
    pub fn add_resolved_addresses(&mut self, name: &str, addresses: &[String]) {
        let Some(services) = services_of(&self.names, &normalize_probe_job_name(name))
            .map(<[ProbeJobService]>::to_vec)
        else {
            return;
        };

        for address in addresses
            .iter()
            .filter_map(|address| canonical_network_address(address))
        {
            add_services(&mut self.addresses, &address, &services);
        }
    }

    /// The names of the job, each once.
    pub fn names(&self) -> Vec<String> {
        self.names.iter().map(|(name, _)| name.clone()).collect()
    }

    /// Whether there is nothing the probe is set to do.
    pub fn is_empty(&self) -> bool {
        self.addresses.is_empty() && self.names.is_empty() && self.ranges.is_empty()
    }

    /// `findWork`: the work a flow is, none when the probe is not set to send it.
    pub fn find_work(&self, flow: &ProbeJobFlow<'_>) -> Option<ProbeWork> {
        let protocol = probe_job_protocol(flow.protocol)?;
        let address = canonical_network_address(flow.dst_ip);
        let by_address = address.as_deref().and_then(|address| {
            service_for(
                services_of(&self.addresses, address),
                protocol,
                flow.dst_port,
            )
        });

        if by_address.is_some() {
            return by_address;
        }

        let name = normalize_probe_job_name(flow.dst_name);
        let by_name = if name.is_empty() {
            None
        } else {
            service_for(services_of(&self.names, &name), protocol, flow.dst_port)
        };

        if by_name.is_some() {
            return by_name;
        }

        let address = address?;
        self.ranges.iter().find_map(|range| {
            service_for(Some(&range.services), protocol, flow.dst_port)
                .filter(|_| range.target.contains(&address))
        })
    }
}

/// `getDevicePollTarget`: a network device the probe polls - a ping, then SNMP on its port.
pub fn device_poll_target(
    hostname: Option<&str>,
    snmp_port: Option<i64>,
) -> Option<ProbeJobTarget> {
    let host = js_trim(hostname.unwrap_or(""));

    (!host.is_empty()).then(|| ProbeJobTarget {
        host: host.to_owned(),
        services: vec![
            ProbeJobService::new(ProbeJobProtocol::Icmp, 0, ProbeWork::DevicePolling),
            ProbeJobService::new(
                ProbeJobProtocol::Udp,
                snmp_port.filter(|port| is_port(*port)).unwrap_or(SNMP_PORT),
                ProbeWork::DevicePolling,
            ),
        ],
    })
}

/// A network discovery scan, as its row has it (`ProbeJobDiscoveryScan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProbeJobDiscoveryScan {
    /// The addresses it sweeps.
    pub cidr: String,
    /// Where it is.
    pub status: String,
    /// When it started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub completed_at: Option<DateTime<Utc>>,
    /// Whether it asks each address over SNMP (it does unless it says no).
    pub is_snmp_enabled: Option<bool>,
    /// Whether it looks NetBIOS names up.
    pub is_netbios_lookup_enabled: bool,
    /// Its credential sets, each with its port.
    pub snmp_configs: Option<Value>,
    /// The port of a scan without credential sets.
    pub snmp_port: Option<i64>,
}

fn config_port(config: &Value) -> i64 {
    let port = match config.get("snmpPort") {
        Some(Value::Number(port)) => port.as_i64(),
        Some(Value::String(port)) => js_trim(port).parse().ok(),
        _ => None,
    };

    port.filter(|port| is_port(*port)).unwrap_or(SNMP_PORT)
}

/// `getDiscoveryScanRange`: what a scan sends the addresses it sweeps; none when its range does
/// not parse.
pub fn discovery_scan_range(scan: &ProbeJobDiscoveryScan) -> Option<ProbeJobRange> {
    let target = ScanTarget::parse(&scan.cidr)?;
    let mut services = vec![ProbeJobService::new(
        ProbeJobProtocol::Icmp,
        0,
        ProbeWork::Discovery,
    )];

    if scan.is_snmp_enabled != Some(false) {
        let configs: Vec<i64> = scan
            .snmp_configs
            .as_ref()
            .and_then(Value::as_array)
            .map(|configs| {
                configs
                    .iter()
                    .filter(|config| config.is_object())
                    .map(config_port)
                    .collect()
            })
            .unwrap_or_default();
        let ports = if configs.is_empty() {
            vec![scan
                .snmp_port
                .filter(|port| is_port(*port))
                .unwrap_or(SNMP_PORT)]
        } else {
            configs
        };

        for port in ports {
            let service = ProbeJobService::new(ProbeJobProtocol::Udp, port, ProbeWork::Discovery);

            if !services.contains(&service) {
                services.push(service);
            }
        }
    }

    if scan.is_netbios_lookup_enabled {
        services.push(ProbeJobService::new(
            ProbeJobProtocol::Udp,
            NETBIOS_NAME_SERVICE_PORT,
            ProbeWork::Discovery,
        ));
    }

    Some(ProbeJobRange { target, services })
}

/// `isDiscoveryScanInWindow`: whether a scan swept while a window's flows were sent.
pub fn is_discovery_scan_in_window(
    scan: &ProbeJobDiscoveryScan,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> bool {
    let Some(started_at) = scan.started_at.filter(|started_at| *started_at <= to) else {
        return false;
    };

    if scan.status == "In Progress" {
        return true;
    }

    scan.completed_at.is_some_and(|completed_at| {
        started_at <= to
            && completed_at >= from - Duration::minutes(DISCOVERY_FLOW_GRACE_IN_MINUTES)
    })
}

fn unwrapped(value: &Value) -> &Value {
    match value.get("_type") {
        Some(_) => value.get("value").unwrap_or(value),
        None => value,
    }
}

fn text_of(value: Option<&Value>) -> String {
    match value.map(unwrapped) {
        Some(Value::String(text)) => js_trim(text).to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn port_of(text: &str) -> Option<i64> {
    text.parse().ok().filter(|port| is_port(*port))
}

/// An authority's host and port: `user@host:443`, `[2001:db8::1]:443`, `2001:db8::1`.
fn host_and_port(authority: &str) -> (String, Option<i64>) {
    let authority = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };

    if let Some((host, rest)) = authority
        .strip_prefix('[')
        .and_then(|inner| inner.split_once(']'))
    {
        return (host.to_owned(), rest.strip_prefix(':').and_then(port_of));
    }

    if authority.matches(':').count() > 1 {
        return (authority.to_owned(), None);
    }

    match authority.split_once(':') {
        Some((host, port)) => (host.to_owned(), port_of(port)),
        None => (authority.to_owned(), None),
    }
}

/// A monitor step's destination: its host, and the port a URL says or means.
struct StepDestination {
    host: String,
    url_port: Option<i64>,
}

fn step_destination(step: &Value) -> Option<StepDestination> {
    let destination = step.get("monitorDestination")?;
    let text = text_of(Some(destination));
    let kind = destination
        .get("_type")
        .and_then(Value::as_str)
        .unwrap_or("");

    if text.is_empty() {
        return None;
    }

    if kind != "URL" {
        let (host, _) = host_and_port(&text);
        return (!host.is_empty()).then_some(StepDestination {
            host,
            url_port: None,
        });
    }

    let (scheme, rest) = match text.split_once("://") {
        Some((scheme, rest)) => (scheme.to_lowercase(), rest),
        None => ("https".to_owned(), text.as_str()),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = host_and_port(authority);

    (!host.is_empty()).then(|| StepDestination {
        host,
        url_port: Some(port.unwrap_or(if scheme == "http" {
            HTTP_PORT
        } else {
            HTTPS_PORT
        })),
    })
}

/// `getMonitorTargets`: where a monitor's steps check, with the protocol and port of its type.
pub fn monitor_targets(monitor_type: &str, monitor_steps: &Value) -> Vec<ProbeJobTarget> {
    if !PROBE_JOB_MONITOR_TYPES.contains(&monitor_type) {
        return Vec::new();
    }

    unwrapped(monitor_steps)
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(unwrapped)
        .filter_map(|step| {
            let destination = step_destination(step)?;
            let named_port = port_of(&text_of(step.get("monitorDestinationPort")));
            let tcp =
                |port: i64| ProbeJobService::new(ProbeJobProtocol::Tcp, port, ProbeWork::Monitor);
            let services = match monitor_type {
                "Port" => vec![tcp(named_port?)],
                "Ping" | "IP" => vec![
                    ProbeJobService::new(ProbeJobProtocol::Icmp, 0, ProbeWork::Monitor),
                    tcp(HTTP_PORT),
                ],
                _ => vec![tcp(destination
                    .url_port
                    .or(named_port)
                    .unwrap_or(HTTPS_PORT))],
            };

            Some(ProbeJobTarget {
                host: destination.host,
                services,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TCP: i64 = 6;
    const UDP: i64 = 17;
    const ICMP: i64 = 1;

    fn flow(dst_ip: &str, dst_port: i64, protocol: i64) -> ProbeJobFlow<'_> {
        ProbeJobFlow {
            dst_ip,
            dst_name: "",
            dst_port,
            protocol,
        }
    }

    fn polling(hostname: &str, port: Option<i64>) -> ProbeJob {
        let mut job = ProbeJob::default();
        if let Some(target) = device_poll_target(Some(hostname), port) {
            job.add_target(&target);
        }
        job
    }

    fn scan(cidr: &str) -> ProbeJobDiscoveryScan {
        ProbeJobDiscoveryScan {
            cidr: cidr.to_owned(),
            ..ProbeJobDiscoveryScan::default()
        }
    }

    fn sweeping(scan: &ProbeJobDiscoveryScan) -> ProbeJob {
        let mut job = ProbeJob::default();
        if let Some(range) = discovery_scan_range(scan) {
            job.add_range(range);
        }
        job
    }

    #[test]
    fn a_poll_is_a_ping_then_snmp_on_the_devices_port_and_nothing_else() {
        let job = polling("10.0.0.2", Some(1161));
        let polled = Some(ProbeWork::DevicePolling);
        assert_eq!(job.find_work(&flow("10.0.0.2", 1161, UDP)), polled);
        // NetFlow v5 writes an echo request's type and code as "port" 2048.
        assert_eq!(job.find_work(&flow("10.0.0.2", 2048, ICMP)), polled);
        assert_eq!(job.find_work(&flow("10.0.0.2", 161, UDP)), None);
        assert_eq!(job.find_work(&flow("10.0.0.2", 1161, TCP)), None);
        assert_eq!(job.find_work(&flow("10.0.0.3", 1161, UDP)), None);
        assert_eq!(
            polling("10.0.0.9", None).find_work(&flow("10.0.0.9", 161, UDP)),
            polled
        );
        assert_eq!(device_poll_target(Some("  "), None), None);
        // An address however it is written.
        assert_eq!(
            polling("2001:DB8::1", None).find_work(&flow("2001:db8:0::1", 161, UDP)),
            polled
        );
    }

    #[test]
    fn a_device_polled_by_name_is_known_by_the_name_or_the_addresses_it_resolves_to() {
        let mut job = polling("Core-SW-01.corp.example.com", None);
        let named = ProbeJobFlow {
            dst_name: "core-sw-01.corp.example.com.",
            ..flow("10.9.9.9", 161, UDP)
        };
        assert_eq!(job.find_work(&named), Some(ProbeWork::DevicePolling));
        assert_eq!(job.find_work(&flow("10.9.9.9", 161, UDP)), None);
        assert_eq!(job.names(), ["core-sw-01.corp.example.com"]);
        job.add_resolved_addresses("core-sw-01.corp.example.com", &["10.9.9.9".to_owned()]);
        job.add_resolved_addresses("unknown.example.com", &["10.1.1.1".to_owned()]);
        assert_eq!(
            job.find_work(&flow("10.9.9.9", 161, UDP)),
            Some(ProbeWork::DevicePolling)
        );
        assert_eq!(job.find_work(&flow("10.1.1.1", 161, UDP)), None);
    }

    #[test]
    fn a_discovery_scan_pings_its_range_and_asks_snmp_and_netbios_as_it_is_set() {
        let mut netbios = scan("10.20.0.0/24");
        netbios.is_netbios_lookup_enabled = true;
        let job = sweeping(&netbios);
        let found = Some(ProbeWork::Discovery);
        assert_eq!(job.find_work(&flow("10.20.0.77", 2048, ICMP)), found);
        assert_eq!(job.find_work(&flow("10.20.0.77", 161, UDP)), found);
        assert_eq!(job.find_work(&flow("10.20.0.77", 137, UDP)), found);
        assert_eq!(job.find_work(&flow("10.20.1.77", 161, UDP)), None);
        assert_eq!(job.find_work(&flow("10.20.0.77", 22, UDP)), None);
        assert_eq!(job.find_work(&flow("2001:db8::77", 161, UDP)), None);

        let mut icmp_only = scan("10.20.0.0/24");
        icmp_only.is_snmp_enabled = Some(false);
        assert_eq!(
            sweeping(&icmp_only).find_work(&flow("10.20.0.77", 161, UDP)),
            None
        );

        let mut configs = scan("10.20.0.0/24");
        configs.snmp_configs = Some(json!([
            { "id": "a", "snmpPort": 161 },
            { "id": "b", "snmpPort": 1161 }
        ]));
        let job = sweeping(&configs);
        assert_eq!(job.find_work(&flow("10.20.0.77", 161, UDP)), found);
        assert_eq!(job.find_work(&flow("10.20.0.77", 1161, UDP)), found);

        let ranges = sweeping(&scan("10.16-22.0-255.51-66"));
        assert_eq!(ranges.find_work(&flow("10.17.5.51", 161, UDP)), found);
        assert_eq!(ranges.find_work(&flow("10.17.5.10", 161, UDP)), None);
        assert!(sweeping(&scan("10.0.0.0/99")).is_empty());
        assert!(sweeping(&scan("")).is_empty());
    }

    #[test]
    fn a_scan_swept_in_a_window_while_it_ran_or_just_after() {
        let at = |minutes: i64| DateTime::<Utc>::UNIX_EPOCH + Duration::minutes(minutes);
        let ran = |status: &str, started: Option<i64>, completed: Option<i64>| {
            is_discovery_scan_in_window(
                &ProbeJobDiscoveryScan {
                    status: status.to_owned(),
                    started_at: started.map(at),
                    completed_at: completed.map(at),
                    ..scan("10.0.0.0/24")
                },
                at(60),
                at(65),
            )
        };
        assert!(ran("In Progress", Some(30), None));
        assert!(!ran("In Progress", Some(70), None));
        assert!(ran("Completed", Some(30), Some(46)));
        assert!(!ran("Completed", Some(30), Some(44)));
        assert!(!ran("Scheduled", None, None));
    }

    #[test]
    fn a_monitor_checks_its_destination_on_its_types_port() {
        let steps = |destination: Value, port: Option<i64>| {
            json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
                { "_type": "MonitorStep", "value": {
                    "monitorDestination": destination,
                    "monitorDestinationPort": port.map(|p| json!({ "_type": "Port", "value": p })),
                } }
            ] } })
        };
        let works = |monitor_type: &str, steps: &Value, flow: &ProbeJobFlow<'_>| {
            let mut job = ProbeJob::default();
            for target in monitor_targets(monitor_type, steps) {
                job.add_target(&target);
            }
            job.find_work(flow) == Some(ProbeWork::Monitor)
        };
        let host = json!({ "_type": "Hostname", "value": "10.0.0.9" });
        assert!(works(
            "Port",
            &steps(host.clone(), Some(5432)),
            &flow("10.0.0.9", 5432, TCP)
        ));
        assert!(!works(
            "Port",
            &steps(host.clone(), None),
            &flow("10.0.0.9", 443, TCP)
        ));
        assert!(works(
            "Ping",
            &steps(host.clone(), None),
            &flow("10.0.0.9", 0, ICMP)
        ));
        for (url, port) in [
            ("http://10.0.0.9/health", 80),
            ("https://10.0.0.9", 443),
            ("https://user:pass@10.0.0.9:8443/x?y=1", 8443),
            ("http://[::ffff:10.0.0.9]:81/", 81),
        ] {
            let url = steps(json!({ "_type": "URL", "value": url }), None);
            assert!(
                works("Website", &url, &flow("10.0.0.9", port, TCP)),
                "{url}"
            );
        }
        // A type no flow is matched to.
        assert!(monitor_targets("DNS", &steps(host, None)).is_empty());
    }
}
