//! Where a database is reached (`DatabaseEndpoint.ts`): one address for one database,
//! whichever way its clients and its collector write it. A name that means another machine
//! to every caller (`localhost`, a container's host) names no database; a name one
//! Kubernetes cluster resolves is told apart by its cluster.

use super::system::{default_port, display_name, family_of, normalize};
use super::text::{canonical, first_units, read, trim, trim_trailing, Attributes};
use ou_config::each_once;
use std::collections::BTreeSet;

/// Where a database is reached.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct DatabaseEndpoint {
    /// Its host; with the name of a SQL Server instance after a backslash.
    pub host: String,
    /// Its port.
    pub port: Option<u16>,
    /// The Kubernetes cluster or the private network its host means something in.
    pub kubernetes_cluster_name: Option<String>,
}

/// One host of an address (`ParsedHostAndPort`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct HostAndPort {
    /// The host, as an address is written once.
    pub host: String,
    /// The port, when the address says one that is one.
    pub port: Option<u16>,
    /// The SQL Server instance it names.
    pub instance: Option<String>,
}

/// Who reaches a database (`DatabaseCallerContext`): what its address means where it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallerContext {
    /// Its Kubernetes namespace.
    pub kubernetes_namespace: Option<String>,
    /// Its Kubernetes cluster.
    pub kubernetes_cluster_name: Option<String>,
    /// Its host.
    pub host_name: Option<String>,
    /// Whether it runs somewhere new every time: its own name is no machine's.
    pub is_ephemeral: bool,
    /// Whether it runs in Kubernetes, when neither its namespace nor its cluster says so.
    pub runs_in_kubernetes: bool,
}

/// What an address is read for (`DatabaseEndpointPurpose`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A client's call: `localhost` is its own machine, which is not told.
    ClientCall,
    /// A collector's reading: `localhost` is the collector's host.
    Collector,
}

/// Whether an address means one database everywhere (`DatabaseEndpointScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// It does.
    Global,
    /// It depends on who asks.
    Local,
}

/// `NETWORK_SCOPED_NAME_SUFFIXES`: names one network resolves.
pub const NETWORK_SCOPED_NAME_SUFFIXES: [&str; 4] =
    [".local", ".internal", ".home.arpa", ".localdomain"];

/// `DATABASE_INSTANCE_NAME_ATTRIBUTE`.
pub const INSTANCE_NAME_ATTRIBUTE: &str = "db.mssql.instance_name";
/// `DATABASE_NAMESPACE_ATTRIBUTE`.
pub const NAMESPACE_ATTRIBUTE: &str = "db.namespace";

/// `EPHEMERAL_PORT_RANGE_START`: the first port a client's own socket is given.
pub const EPHEMERAL_PORT_RANGE_START: u16 = 32768;

const SQL_SERVER: &str = "microsoft.sql_server";
const SQL_SERVER_DEFAULT_INSTANCE: &str = "mssqlserver";
const KUBERNETES_CLUSTER_DOMAIN_SUFFIX: &str = ".svc.cluster.local";
const DISPLAY_NAME_MAX_LENGTH: usize = 100;

/// `LOCAL_MACHINE_ALIASES`.
fn is_local_machine_alias(host: &str) -> bool {
    matches!(host, "(local)" | "." | "(localdb)")
}

/// `HOST_RELATIVE_NAMES`.
fn is_host_relative_name(host: &str) -> bool {
    matches!(
        host,
        "host.docker.internal"
            | "host.containers.internal"
            | "gateway.docker.internal"
            | "docker.for.mac.localhost"
            | "kubernetes.docker.internal"
    )
}

/// `LOOPBACK_HOST_NAMES`.
fn is_loopback_name(host: &str) -> bool {
    matches!(
        host,
        "localhost"
            | "localhost.localdomain"
            | "localhost4"
            | "localhost4.localdomain4"
            | "localhost6"
            | "localhost6.localdomain6"
            | "ip6-localhost"
            | "ip6-loopback"
    )
}

/// `EPHEMERAL_CLOUD_PLATFORMS`.
fn is_ephemeral_platform(platform: &str) -> bool {
    matches!(
        platform,
        "aws_ecs"
            | "aws_lambda"
            | "aws_app_runner"
            | "gcp_cloud_run"
            | "gcp_cloud_functions"
            | "gcp_app_engine"
            | "azure_container_apps"
            | "azure_container_instances"
            | "azure_functions"
    )
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `DNS_LABEL_REGEX`: lower-case letters, digits and dashes, a dash at neither end, 63 at
/// most.
fn is_dns_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    let is_alphanumeric = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    bytes.len() <= 63
        && bytes.first().is_some_and(is_alphanumeric)
        && bytes.last().is_some_and(is_alphanumeric)
        && bytes
            .iter()
            .all(|byte| is_alphanumeric(byte) || *byte == b'-')
}

/// `canonicalDnsLabel`.
pub(crate) fn canonical_dns_label(label: &str) -> Option<String> {
    Some(canonical(label)).filter(|label| is_dns_label(label))
}

/// `parseIpv4Octets`.
fn ipv4_octets(text: &str) -> Option<[u8; 4]> {
    let mut parts = text.split('.');
    let mut octets = [0_u8; 4];
    for octet in &mut octets {
        let part = parts.next()?;
        if part.len() > 3 || !is_digits(part) {
            return None;
        }
        *octet = part.parse::<u16>().ok()?.try_into().ok()?;
    }
    parts.next().is_none().then_some(octets)
}

/// `parseIpv4`.
fn canonical_ipv4(text: &str) -> Option<String> {
    ipv4_octets(text).map(|[a, b, c, d]| format!("{a}.{b}.{c}.{d}"))
}

/// `parseIpv6Groups`.
fn ipv6_groups(text: &str) -> Option<[u16; 8]> {
    let lower = canonical(text);
    let mut value = lower
        .split_once('%')
        .map_or(lower.as_str(), |(address, _)| address)
        .to_string();
    let is_ipv6_text = value
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b':' | b'.'));
    if !value.contains(':') || !is_ipv6_text {
        return None;
    }
    let (head, tail) = value.rsplit_once(':')?;
    if tail.contains('.') {
        let [a, b, c, d] = ipv4_octets(tail)?;
        let high = u16::from_be_bytes([a, b]);
        let low = u16::from_be_bytes([c, d]);
        value = format!("{head}:{high:x}:{low:x}");
    }
    let halves: Vec<&str> = value.split("::").collect();
    let groups_of = |half: &str| -> Vec<String> {
        if half.is_empty() {
            return Vec::new();
        }
        half.split(':').map(str::to_string).collect()
    };
    let parts: Vec<String> = match halves.as_slice() {
        [whole] => whole.split(':').map(str::to_string).collect(),
        [head, rest] => {
            let (head, rest) = (groups_of(head), groups_of(rest));
            let missing = 8_usize
                .checked_sub(head.len() + rest.len())
                .filter(|missing| *missing >= 1)?;
            let zeros = std::iter::repeat_n("0".to_string(), missing);
            head.into_iter().chain(zeros).chain(rest).collect()
        }
        _ => return None,
    };
    let mut groups = [0_u16; 8];
    if parts.len() != groups.len() {
        return None;
    }
    for (group, part) in groups.iter_mut().zip(&parts) {
        if !(1..=4).contains(&part.len()) {
            return None;
        }
        *group = u16::from_str_radix(part, 16).ok()?;
    }
    Some(groups)
}

/// `canonicalizeIpv6`: the one way an address is written; an IPv4 one in IPv6's clothes is
/// written as the IPv4 address it is.
fn canonical_ipv6(text: &str) -> Option<String> {
    let groups = ipv6_groups(text)?;
    if groups[..5].iter().all(|group| *group == 0) && groups[5] == 0xffff {
        let [a, b] = groups[6].to_be_bytes();
        let [c, d] = groups[7].to_be_bytes();
        return Some(format!("{a}.{b}.{c}.{d}"));
    }
    // The first of the longest runs of zeros.
    let mut best: Option<(usize, usize)> = None;
    let mut start = None;
    for index in 0..=groups.len() {
        if groups.get(index) == Some(&0) {
            start.get_or_insert(index);
            continue;
        }
        if let Some(from) = start.take() {
            let length = index - from;
            if best.is_none_or(|(_, longest)| length > longest) {
                best = Some((from, length));
            }
        }
    }
    let hex = |groups: &[u16]| -> String {
        groups
            .iter()
            .map(|group| format!("{group:x}"))
            .collect::<Vec<_>>()
            .join(":")
    };
    match best.filter(|(_, length)| *length >= 2) {
        Some((from, length)) => Some(format!(
            "{}::{}",
            hex(&groups[..from]),
            hex(&groups[from + length..])
        )),
        None => Some(hex(&groups)),
    }
}

/// `isValidHostname`.
pub(crate) fn is_valid_hostname(host: &str) -> bool {
    let is_label = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    };
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(is_label)
        && !host.rsplit('.').next().is_some_and(is_digits)
}

/// `toValidPort` of a text.
pub(crate) fn valid_port(text: &str) -> Option<u16> {
    let text = trim(text);
    if !is_digits(text) {
        return None;
    }
    text.parse::<f64>()
        .ok()
        .filter(|port| (1.0..=65535.0).contains(port))
        // Whole and in range, checked above.
        .map(|port| port as u16)
}

/// `canonicalInstanceName`: `Ok(None)` for no instance, or the default one; `Err` for what
/// names none.
fn canonical_instance(instance: &str) -> Result<Option<String>, ()> {
    let instance = canonical(instance);
    if instance.is_empty() {
        return Ok(None);
    }
    let is_instance = instance.len() <= 16
        && instance
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'$' | b'-'));
    if !is_instance {
        return Err(());
    }
    Ok(Some(instance).filter(|instance| instance != SQL_SERVER_DEFAULT_INSTANCE))
}

/// `splitDatabaseHostInstance`.
pub fn split_host_instance(host: &str) -> (&str, &str) {
    host.split_once('\\').unwrap_or((host, ""))
}

fn join_host_instance(host: String, instance: Option<&str>) -> String {
    match instance {
        Some(instance) => format!("{host}\\{instance}"),
        None => host,
    }
}

/// What follows the scheme of a URL (`URL_SCHEME_REGEX`): `postgres://`, `jdbc:mysql://`.
pub(crate) fn after_url_scheme(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let scheme_of = |from: usize| -> Option<&str> {
        let rest = lower.get(from..)?;
        let end = rest.find("://")?;
        let scheme = &rest[..end];
        let is_scheme = scheme.starts_with(|c: char| c.is_ascii_lowercase())
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'));
        is_scheme.then(|| text.get(from + end + 3..)).flatten()
    };
    lower
        .starts_with("jdbc:")
        .then(|| scheme_of(5))
        .flatten()
        .or_else(|| scheme_of(0))
}

/// Where an address ends (`ADDRESS_END_REGEX`).
fn until_address_end(text: &str) -> &str {
    text.split(['/', '?', '#', ';']).next().unwrap_or(text)
}

/// `extractAddressText`: the hosts and ports of an address, a URL or a connection string.
fn address_text(raw: &str) -> Option<&str> {
    let value = trim(raw);
    if value.is_empty() || value.starts_with('/') {
        return None;
    }
    let value = if let Some(after_scheme) = after_url_scheme(value) {
        let authority = until_address_end(after_scheme);
        authority
            .rsplit_once('@')
            .map_or(authority, |(_, server)| server)
    } else {
        // SQL Server's `tcp:` before a host, and not a host named `tcp` with its port.
        let without_tcp = value
            .get(..4)
            .filter(|prefix| prefix.eq_ignore_ascii_case("tcp:"))
            .and_then(|_| value.get(4..))
            .filter(|rest| !is_digits(rest))
            .unwrap_or(value);
        until_address_end(without_tcp)
    };
    Some(trim(value)).filter(|value| !value.is_empty())
}

/// `parseSingleHost`.
fn parse_single_host(
    text: &str,
    port_text: Option<&str>,
    strict_port: bool,
) -> Option<HostAndPort> {
    let mut value = trim(text);
    let mut port_text = port_text;
    let mut instance = None;
    if let Some((host, instance_text)) = value.split_once('\\') {
        value = trim(host);
        let instance_text = trim(instance_text);
        let (name, port) = match instance_text.split_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (instance_text, None),
        };
        port_text = port_text.or(port);
        instance = canonical_instance(name).ok()?;
    }
    if value.is_empty() {
        return None;
    }
    let host = if is_local_machine_alias(&value.to_lowercase()) {
        "localhost".to_string()
    } else if let Some(bracketed) = value.strip_prefix('[') {
        let (address, rest) = bracketed.split_once(']')?;
        if !rest.is_empty() {
            let port = rest.strip_prefix(':')?;
            port_text = port_text.or(Some(port));
        }
        canonical_ipv6(address)?
    } else if value.matches(':').count() >= 2 {
        canonical_ipv6(value)?
    } else {
        let (host_text, port) = match value.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (value, None),
        };
        port_text = port_text.or(port);
        let lower = canonical(host_text);
        let host = trim_trailing(&lower, '.');
        if host.is_empty() {
            return None;
        }
        match canonical_ipv4(host) {
            Some(address) => address,
            None if is_valid_hostname(host) => host.to_string(),
            None => return None,
        }
    };
    let mut port = None;
    if let Some(text) = port_text.map(trim).filter(|text| !text.is_empty()) {
        if !is_digits(text) {
            return None;
        }
        port = valid_port(text);
        if port.is_none() && strict_port {
            return None;
        }
    }
    Some(HostAndPort {
        host,
        port,
        instance,
    })
}

/// `parseAddressHosts`: every host of an address, each once, in one order.
fn parse_hosts(raw: &str, strict_port: bool) -> Option<Vec<HostAndPort>> {
    let address = address_text(raw)?;
    let parts: Vec<&str> = address.split(',').collect();
    // SQL Server writes its port after a comma.
    if let [host, port] = parts.as_slice() {
        let port = trim(port);
        if is_digits(port) {
            return parse_single_host(host, Some(port), strict_port).map(|host| vec![host]);
        }
    }
    let hosts: Option<Vec<HostAndPort>> = parts
        .into_iter()
        .filter(|part| !trim(part).is_empty())
        .map(|part| parse_single_host(part, None, strict_port))
        .collect();
    let mut hosts = each_once(hosts?);
    if hosts.is_empty() {
        return None;
    }
    hosts.sort_by_cached_key(|host| {
        (
            host.host.clone(),
            host.instance.clone().unwrap_or_default(),
            host.port.unwrap_or(0),
        )
    });
    Some(hosts)
}

/// `parseHostAndPort`: the first host of an address, in the order every server of it is
/// listed in.
pub fn parse_host_and_port(raw: &str) -> Option<HostAndPort> {
    parse_hosts(raw, false)?.into_iter().next()
}

fn without_brackets(text: &str) -> &str {
    text.strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
        .unwrap_or(text)
}

fn bare_host(host: &str) -> &str {
    without_brackets(trim(split_host_instance(trim(host)).0))
}

/// `isIpLiteralHost`.
pub fn is_ip_literal(host: &str) -> bool {
    let host = bare_host(host);
    ipv4_octets(host).is_some() || ipv6_groups(host).is_some()
}

/// A host in lower case, without its instance and the dot at its end.
fn plain_host(host: &str) -> String {
    let lower = canonical(host);
    trim_trailing(trim(split_host_instance(&lower).0), '.').to_string()
}

/// `isLoopbackDatabaseHost`.
pub fn is_loopback(host: &str) -> bool {
    let lower = canonical(host);
    let value = trim(split_host_instance(&lower).0);
    if value.is_empty() {
        return false;
    }
    if is_local_machine_alias(value) {
        return true;
    }
    let value = if value.contains(':') {
        canonical_ipv6(without_brackets(value)).unwrap_or_else(|| value.to_string())
    } else {
        value.to_string()
    };
    let value = trim_trailing(&value, '.');
    is_loopback_name(value)
        || value.ends_with(".localhost")
        || matches!(value, "::1" | "::" | "0.0.0.0")
        || ipv4_octets(value).is_some_and(|octets| octets[0] == 127)
}

/// `isHostRelativeDatabaseHost`: a container's name for the machine it runs on.
pub fn is_host_relative(host: &str) -> bool {
    let host = plain_host(host);
    let labels: Vec<&str> = host.split('.').collect();
    is_host_relative_name(&host)
        || host.ends_with(".docker.internal")
        || matches!(labels.as_slice(), ["host", network, "internal"] if is_dns_label(network))
}

/// The octets or the groups of an address; an IPv4 one in IPv6's clothes is IPv4.
enum IpAddress {
    V4([u8; 4]),
    V6([u16; 8]),
}

fn ip_of(host: &str) -> Option<IpAddress> {
    let host = bare_host(host);
    if let Some(octets) = ipv4_octets(host) {
        return Some(IpAddress::V4(octets));
    }
    let canonical = canonical_ipv6(host)?;
    match ipv4_octets(&canonical) {
        Some(octets) => Some(IpAddress::V4(octets)),
        None => ipv6_groups(&canonical).map(IpAddress::V6),
    }
}

/// `isPrivateIpHost`.
pub fn is_private_ip(host: &str) -> bool {
    match ip_of(host) {
        Some(IpAddress::V4([first, second, ..])) => {
            first == 10
                || (first == 172 && (16..=31).contains(&second))
                || (first == 192 && second == 168)
                || (first == 100 && (64..=127).contains(&second))
        }
        Some(IpAddress::V6(groups)) => groups[0] & 0xfe00 == 0xfc00,
        None => false,
    }
}

/// `isLinkLocalIpHost`.
pub fn is_link_local_ip(host: &str) -> bool {
    match ip_of(host) {
        Some(IpAddress::V4([first, second, ..])) => first == 169 && second == 254,
        Some(IpAddress::V6(groups)) => groups[0] & 0xffc0 == 0xfe80,
        None => false,
    }
}

fn is_single_label(host: &str) -> bool {
    !host.contains('.') && !is_ip_literal(host)
}

/// `isClusterScopedDatabaseHost`: whether a host means something in one cluster or one
/// private network only.
pub fn is_cluster_scoped(host: &str) -> bool {
    let host = plain_host(host);
    !host.is_empty()
        && (NETWORK_SCOPED_NAME_SUFFIXES
            .iter()
            .any(|suffix| host.ends_with(suffix))
            || is_private_ip(&host)
            || is_link_local_ip(&host))
}

/// The service and what is before it in a Kubernetes service's name
/// (`KUBERNETES_SERVICE_DNS_REGEX`): `pg.shop` of `pg.shop.svc.cluster.local`.
fn kubernetes_service_of(host: &str) -> Option<&str> {
    let is_label = |label: &str| {
        !label.is_empty()
            && label
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    };
    // Two labels or three, then `svc`, then nothing or a domain of any shape. Three are
    // taken where they fit, as the expression is greedy.
    let labels: Vec<&str> = host.split('.').collect();
    for count in [3, 2] {
        let is_service = labels.len() > count
            && labels[..count].iter().all(|label| is_label(label))
            && labels[count] == "svc"
            && (labels.len() == count + 1 || !labels[count + 1..].join(".").is_empty());
        if is_service {
            let length = labels[..count].join(".").len();
            return host.get(..length);
        }
    }
    None
}

/// `isKubernetesServiceDnsHost`.
pub fn is_kubernetes_service_dns(host: &str) -> bool {
    kubernetes_service_of(&plain_host(host)).is_some()
}

fn is_blank(text: Option<&str>) -> bool {
    text.is_none_or(|text| trim(text).is_empty())
}

fn canonical_cluster(cluster: Option<&str>) -> String {
    cluster.map(canonical).unwrap_or_default()
}

impl CallerContext {
    /// `isKubernetesDatabaseCaller`.
    pub fn is_in_kubernetes(&self) -> bool {
        self.runs_in_kubernetes
            || !is_blank(self.kubernetes_namespace.as_deref())
            || !is_blank(self.kubernetes_cluster_name.as_deref())
    }

    /// `buildDatabaseCallerContext`.
    pub fn of(attributes: &Attributes) -> Self {
        let said = |key: &str| read(attributes, key).map(str::to_string);
        Self {
            kubernetes_namespace: said("k8s.namespace.name"),
            kubernetes_cluster_name: said("k8s.cluster.name"),
            host_name: said("host.name"),
            is_ephemeral: is_ephemeral_caller(attributes),
            runs_in_kubernetes: false,
        }
    }
}

/// `isEphemeralCaller`: whether the machine a resource says it runs on is no machine: a
/// pod, a container, a function, or one that does not say its operating system.
pub fn is_ephemeral_caller(attributes: &Attributes) -> bool {
    let is_said = |key: &str| read(attributes, key).is_some();
    [
        "k8s.pod.name",
        "k8s.namespace.name",
        "k8s.cluster.name",
        "k8s.node.name",
        "container.id",
        "container.runtime",
    ]
    .iter()
    .any(|key| is_said(key))
        || attributes.keys().any(|key| {
            key.strip_prefix("resource.")
                .unwrap_or(key)
                .starts_with("faas.")
                && is_said(key)
        })
        || read(attributes, "cloud.platform")
            .is_some_and(|platform| is_ephemeral_platform(&platform.to_lowercase()))
        || !is_said("os.type")
}

/// `isStatefulSetMemberShortName`: `pg-0.pg-headless`, a pod by its service's name.
fn is_stateful_set_member(pod: &str, service: &str) -> bool {
    let Some((name, ordinal)) = pod.rsplit_once('-') else {
        return false;
    };
    let release = pod.split('-').next().unwrap_or("");
    !name.is_empty()
        && is_digits(ordinal)
        && !release.is_empty()
        && service.split('-').next() == Some(release)
}

/// `applyKubernetesDnsRules`: a service's full name, whichever of its short names a caller
/// uses.
fn kubernetes_full_name(host: String, namespace: Option<&str>, runs_in_kubernetes: bool) -> String {
    if let Some(service) = kubernetes_service_of(&host) {
        return format!("{service}{KUBERNETES_CLUSTER_DOMAIN_SUFFIX}");
    }
    let namespace = namespace.and_then(canonical_dns_label);
    if is_single_label(&host) {
        return match namespace {
            Some(namespace) => format!("{host}.{namespace}{KUBERNETES_CLUSTER_DOMAIN_SUFFIX}"),
            None => host,
        };
    }
    if !runs_in_kubernetes {
        return host;
    }
    let is_short_name = |service: &str, top: &str| {
        is_dns_label(service)
            && is_dns_label(top)
            && !matches!(top, "local" | "internal" | "localdomain")
    };
    let labels: Vec<&str> = host.split('.').collect();
    let &[service, top] = labels.as_slice() else {
        return host;
    };
    if !is_short_name(service, top) {
        return host;
    }
    if let Some(namespace) = namespace.filter(|_| is_stateful_set_member(service, top)) {
        return format!("{host}.{namespace}{KUBERNETES_CLUSTER_DOMAIN_SUFFIX}");
    }
    format!("{host}{KUBERNETES_CLUSTER_DOMAIN_SUFFIX}")
}

fn endpoint_of(host: String, port: Option<u16>, cluster: &str) -> DatabaseEndpoint {
    DatabaseEndpoint {
        host,
        port,
        kubernetes_cluster_name: Some(cluster)
            .filter(|cluster| !cluster.is_empty())
            .map(str::to_string),
    }
}

/// `readDatabaseInstanceName`: the SQL Server instance a call names.
pub fn instance_name(system: &str, attribute: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    if normalize(system).as_deref() != Some(SQL_SERVER) {
        return None;
    }
    let said = |key: &str| attribute(key).filter(|value| !value.is_empty());
    said(INSTANCE_NAME_ATTRIBUTE).or_else(|| {
        said(NAMESPACE_ATTRIBUTE)?
            .split_once('|')
            .map(|(instance, _)| instance.to_string())
    })
}

/// What an address is canonicalized from ([`canonicalize`]).
#[derive(Debug, Clone, Copy)]
pub struct Address<'a> {
    /// The engine, for its port.
    pub system: &'a str,
    /// The address as it is written.
    pub address: &'a str,
    /// The port beside it.
    pub port: Option<&'a str>,
    /// The SQL Server instance beside it.
    pub instance: Option<&'a str>,
}

/// `canonicalizeDatabaseEndpoint`: the one address of the database `caller` reaches. None
/// for what names no database.
pub fn canonicalize(
    address: &Address<'_>,
    caller: &CallerContext,
    purpose: Purpose,
) -> Option<DatabaseEndpoint> {
    let parsed = parse_host_and_port(address.address)?;
    let known_port = address.port.and_then(valid_port).or(parsed.port);
    let instance = if known_port.is_none() {
        parsed
            .instance
            .or_else(|| canonical_instance(address.instance?).ok().flatten())
    } else {
        None
    };
    let port = known_port.or_else(|| {
        if instance.is_some() {
            return None;
        }
        default_port(address.system)
    });
    let mut host = parsed.host;
    if is_loopback(&host) || is_host_relative(&host) {
        if purpose != Purpose::Collector || caller.is_ephemeral {
            return None;
        }
        host = caller
            .host_name
            .as_deref()
            .and_then(parse_host_and_port)
            .map(|caller| caller.host)
            .filter(|host| !is_loopback(host) && !is_host_relative(host))?;
    }
    let host = kubernetes_full_name(
        host,
        caller.kubernetes_namespace.as_deref(),
        caller.is_in_kubernetes(),
    );
    let cluster = if is_cluster_scoped(&host) {
        canonical_cluster(caller.kubernetes_cluster_name.as_deref())
    } else {
        String::new()
    };
    Some(endpoint_of(
        join_host_instance(host, instance.as_deref()),
        port,
        &cluster,
    ))
}

impl DatabaseEndpoint {
    /// `getDatabaseEndpointScope`.
    pub fn scope(&self) -> Scope {
        let lower = canonical(&self.host);
        let host = split_host_instance(&lower).0;
        let is_local = host.is_empty()
            || is_loopback(host)
            || is_host_relative(host)
            || is_single_label(host)
            || is_link_local_ip(host)
            || (canonical_cluster(self.kubernetes_cluster_name.as_deref()).is_empty()
                && is_cluster_scoped(host));
        if is_local {
            Scope::Local
        } else {
            Scope::Global
        }
    }

    /// `isClientSocketDatabaseEndpoint`: whether its port is one a client's own socket is
    /// given, so it names the client and not the database.
    pub fn is_client_socket(&self, system: &str) -> bool {
        self.port
            .filter(|port| *port >= EPHEMERAL_PORT_RANGE_START)
            .is_some_and(|port| default_port(system) != Some(port))
    }

    /// `formatDatabaseEndpoint`: `host:port@cluster`.
    pub fn format(&self) -> String {
        let lower = canonical(&self.host);
        let (host, instance) = split_host_instance(&lower);
        let mut text = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        if !instance.is_empty() {
            text.push('\\');
            text.push_str(instance);
        }
        if let Some(port) = self.port {
            text.push_str(&format!(":{port}"));
        }
        let cluster = canonical_cluster(self.kubernetes_cluster_name.as_deref());
        if !cluster.is_empty() {
            text.push('@');
            text.push_str(&cluster);
        }
        text
    }
}

/// `looksLikeUserInfo`: `app@db.example.com`, whose `app` is a user and whose host is not a
/// cluster.
fn looks_like_user_info(before: &str, after: &str) -> bool {
    if before.is_empty() {
        return false;
    }
    let is_a_server = parse_host_and_port(after).is_some_and(|server| {
        server.port.is_some() || server.host.contains(['.', ':']) || is_ip_literal(&server.host)
    });
    if !is_a_server {
        return false;
    }
    // `NOT_A_BARE_WORD_REGEX`.
    if !before.contains(['.', ':', '[', ']', '\\']) {
        return true;
    }
    parse_host_and_port(before).is_none_or(|address| {
        address.port.is_none()
            && !is_ip_literal(&address.host)
            && !is_cluster_scoped(&address.host)
            && kubernetes_service_of(&address.host).is_none()
    })
}

/// Why an address somebody wrote names no database (`EndpointStringProblem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Problem {
    /// Nothing is written.
    Empty,
    /// It is no host with a port.
    Invalid,
    /// Its port is none.
    PortOutOfRange,
    /// Every machine reaches its own.
    Loopback,
    /// It names the database's user.
    UserInfo {
        /// The user.
        user: String,
    },
    /// It names a cluster for a host of one label, which has a namespace too.
    ClusterWithoutNamespace {
        /// The host.
        host: String,
        /// The cluster, as it is written.
        cluster: String,
    },
    /// It names a cluster for a host that means the same everywhere.
    ClusterNotNeeded {
        /// The host.
        host: String,
        /// The cluster, as it is written.
        cluster: String,
    },
}

/// What is known of a database beside its written address.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Beside<'a> {
    /// Its engine, for the port.
    pub system: &'a str,
    /// The port in a field of its own.
    pub port: Option<u16>,
    /// The Kubernetes cluster its row names.
    pub kubernetes_cluster_name: Option<&'a str>,
    /// The namespace its row names.
    pub kubernetes_namespace: Option<&'a str>,
    /// Whether a port that is none makes the whole address none, rather than being left out.
    pub is_strict_about_port: bool,
}

/// `interpretDatabaseEndpointString`: an address somebody wrote, `host:port@cluster`.
pub(crate) fn interpret(value: &str, beside: &Beside<'_>) -> Result<DatabaseEndpoint, Problem> {
    let value = trim(value);
    if value.is_empty() {
        return Err(Problem::Empty);
    }
    let (address, written_cluster) = match value.rsplit_once('@') {
        Some((address, cluster)) if after_url_scheme(value).is_none() => (address, trim(cluster)),
        _ => (value, ""),
    };
    let explicit_cluster = canonical(written_cluster);
    if !explicit_cluster.is_empty() && looks_like_user_info(trim(address), written_cluster) {
        return Err(Problem::UserInfo {
            user: trim(address).to_string(),
        });
    }
    let hosts = parse_hosts(address, beside.is_strict_about_port);
    let Some(parsed) = hosts.and_then(|hosts| hosts.into_iter().next()) else {
        let port_alone_is_wrong =
            beside.is_strict_about_port && parse_host_and_port(address).is_some();
        return Err(if port_alone_is_wrong {
            Problem::PortOutOfRange
        } else {
            Problem::Invalid
        });
    };
    if is_loopback(&parsed.host) || is_host_relative(&parsed.host) {
        return Err(Problem::Loopback);
    }
    let known_port = beside.port.or(parsed.port);
    let instance = parsed.instance.filter(|_| known_port.is_none());
    let port = known_port.or_else(|| {
        if instance.is_some() {
            return None;
        }
        default_port(beside.system)
    });
    let row_cluster = canonical_cluster(beside.kubernetes_cluster_name);
    let runs_in_kubernetes = !explicit_cluster.is_empty()
        || !row_cluster.is_empty()
        || !is_blank(beside.kubernetes_namespace);
    let host = kubernetes_full_name(parsed.host, beside.kubernetes_namespace, runs_in_kubernetes);
    let is_scoped = is_cluster_scoped(&host);
    if !explicit_cluster.is_empty() && !is_scoped {
        let cluster = written_cluster.to_string();
        return Err(if is_single_label(&host) {
            Problem::ClusterWithoutNamespace { host, cluster }
        } else {
            Problem::ClusterNotNeeded { host, cluster }
        });
    }
    let cluster = match (is_scoped, explicit_cluster.is_empty()) {
        (true, false) => explicit_cluster,
        (true, true) => row_cluster,
        (false, _) => String::new(),
    };
    Ok(endpoint_of(
        join_host_instance(host, instance.as_deref()),
        port,
        &cluster,
    ))
}

/// `parseDatabaseEndpointString`: an address somebody wrote (`host:port@cluster`), or that
/// a row holds.
pub fn parse_endpoint(
    value: &str,
    system: &str,
    kubernetes_cluster_name: Option<&str>,
    kubernetes_namespace: Option<&str>,
) -> Option<DatabaseEndpoint> {
    let beside = Beside {
        system,
        kubernetes_cluster_name,
        kubernetes_namespace,
        ..Beside::default()
    };
    interpret(value, &beside).ok()
}

/// `getDatabaseClusterHost`: the cluster a member of a MongoDB Atlas cluster belongs to.
pub fn cluster_host(host: &str) -> Option<String> {
    let lower = canonical(host);
    let host = split_host_instance(&lower).0;
    let labels: Vec<&str> = host.split('.').collect();
    let &[member, project, "mongodb", "net"] = labels.as_slice() else {
        return None;
    };
    let (cluster, number) = member.rsplit_once("-shard-")?;
    let is_member_number = matches!(
        number.as_bytes(),
        [a, b, b'-', c, d] if [a, b, c, d].iter().all(|byte| byte.is_ascii_digit())
    );
    (is_dns_label(project) && is_member_number && is_dns_label(cluster))
        .then(|| format!("{cluster}.{project}.mongodb.net"))
}

/// `buildDatabaseServerIdentifier`: what one row a database has is found by.
pub fn identifier(system: &str, endpoint: &DatabaseEndpoint) -> String {
    format!(
        "{}|{}",
        family_of(system).unwrap_or_default(),
        endpoint.format()
    )
}

/// A workload a database runs as ([`workload_identifier`]).
#[derive(Debug, Clone, Copy)]
pub struct Workload<'a> {
    /// `kubernetes`, `docker` or `podman`.
    pub platform: &'a str,
    /// Its cluster's or its host's name.
    pub parent_name: &'a str,
    /// Its namespace.
    pub namespace: Option<&'a str>,
    /// What kind of workload it is.
    pub workload_kind: Option<&'a str>,
    /// Its name.
    pub workload_name: &'a str,
}

/// `buildWorkloadDatabaseServerIdentifier`.
pub fn workload_identifier(system: &str, workload: &Workload<'_>) -> String {
    let system = family_of(system).unwrap_or_default();
    let parent = trim(workload.parent_name);
    let name = trim(workload.workload_name);
    let text = if trim(workload.platform) == "kubernetes" {
        format!(
            "{system}|kubernetes:{parent}/{}/{}/{name}",
            trim(workload.namespace.unwrap_or("")),
            trim(workload.workload_kind.unwrap_or("")),
        )
    } else {
        format!("{system}|{}:{parent}/{name}", trim(workload.platform))
    };
    text.to_lowercase()
}

/// What a database's name says after its engine.
#[derive(Debug, Clone, Copy)]
pub enum Named<'a> {
    /// Its address.
    Endpoint(&'a DatabaseEndpoint),
    /// The workload it runs as, and its namespace.
    Workload {
        /// The workload's name.
        name: &'a str,
        /// Its namespace.
        namespace: Option<&'a str>,
    },
}

/// `buildDatabaseServerDisplayName`.
pub fn server_display_name(system: &str, named: Named<'_>) -> String {
    let engine = display_name(system);
    let target = match named {
        Named::Endpoint(endpoint) => DatabaseEndpoint {
            kubernetes_cluster_name: None,
            ..endpoint.clone()
        }
        .format(),
        Named::Workload { name, namespace } => {
            let (name, namespace) = (trim(name), trim(namespace.unwrap_or("")));
            match (name.is_empty(), namespace.is_empty()) {
                (true, _) => String::new(),
                (false, true) => name.to_string(),
                (false, false) => format!("{namespace}/{name}"),
            }
        }
    };
    let name = if target.is_empty() {
        engine
    } else {
        format!("{engine} {target}")
    };
    let cut = first_units(&name, DISPLAY_NAME_MAX_LENGTH);
    if cut.len() < name.len() {
        return cut.trim_end().to_string();
    }
    name
}

/// What a database of a Kubernetes cluster is reached through ([`kubernetes_aliases`]).
#[derive(Debug, Clone, Default)]
pub struct KubernetesNames {
    /// Its namespace.
    pub namespace: String,
    /// Its cluster.
    pub cluster_name: String,
    /// The services that lead to it.
    pub service_names: Vec<String>,
    /// Its pods, each with the headless service that names it.
    pub pod_service_names: Vec<(String, String)>,
    /// The ports it is served on, besides its engine's own.
    pub ports: Vec<u16>,
    /// Whether it is also known by its names without its cluster.
    pub include_unqualified: bool,
}

/// `buildKubernetesDatabaseAliases`: every address a database of a cluster is called by.
pub fn kubernetes_aliases(system: &str, names: &KubernetesNames) -> Vec<String> {
    let Some(namespace) = canonical_dns_label(&names.namespace) else {
        return Vec::new();
    };
    let cluster = canonical(&names.cluster_name);
    let mut ports: Vec<Option<u16>> = Vec::new();
    for port in default_port(system)
        .into_iter()
        .chain(names.ports.iter().copied())
    {
        if port != 0 && !ports.contains(&Some(port)) {
            ports.push(Some(port));
        }
    }
    if ports.is_empty() {
        ports.push(None);
    }
    let services = names
        .service_names
        .iter()
        .filter_map(|service| canonical_dns_label(service));
    let pods = names.pod_service_names.iter().filter_map(|(pod, service)| {
        Some(format!(
            "{}.{}",
            canonical_dns_label(pod)?,
            canonical_dns_label(service)?
        ))
    });
    let mut seen = BTreeSet::new();
    let mut aliases = Vec::new();
    for name in services.chain(pods) {
        let host = format!("{name}.{namespace}{KUBERNETES_CLUSTER_DOMAIN_SUFFIX}");
        if !is_valid_hostname(&host) {
            continue;
        }
        for port in &ports {
            let mut add = |cluster: &str| {
                let alias = endpoint_of(host.clone(), *port, cluster).format();
                if seen.insert(alias.clone()) {
                    aliases.push(alias);
                }
            };
            if !cluster.is_empty() {
                add(&cluster);
            }
            if cluster.is_empty() || names.include_unqualified {
                add("");
            }
        }
    }
    aliases
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compared one by one, these would take longer than a test may.
    #[test]
    fn many_hosts_are_read_in_a_time_in_line_with_their_number() {
        let host = |n: usize| format!("db-{n}:5432");
        let address: Vec<String> = (0..300_000).map(host).collect();
        let first = parse_host_and_port(&address.join(","));
        assert_eq!(first.map(|first| first.host).as_deref(), Some("db-0"));
    }
}
