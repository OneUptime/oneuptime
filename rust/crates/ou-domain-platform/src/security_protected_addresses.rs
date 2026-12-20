//! Whether a block would touch one of the project's own addresses (Node's
//! `SecurityProtectedAddresses` and `Types/SecurityBlocklist/SecurityProtectedAddress`, #10338),
//! and what a blocklist feed holds its entries to as it serves them
//! (`SecurityBlocklistFeedProtection`, #10345).
//!
//! An address is protected by the project's own list (Protected Entities, an address or a range)
//! or automatically, worked out - never stored - from what OneUptime knows of the project:
//!
//! - the ranges that are not on the internet, and OneUptime Cloud's probe addresses
//!   (`IP_WHITELIST`);
//! - the address each of the project's probes, and each of OneUptime's, checks in from, and the
//!   addresses on the project's probes' own network interfaces;
//! - the addresses and ranges its people named (Address Names);
//! - its hosts', Kubernetes nodes', cloud resources' (and its load balancers' DNS names, resolved
//!   when it is checked), network devices' and network endpoints' addresses;
//! - the published ranges of the edge in front of the app, when one is connected (Cloudflare);
//! - Google Cloud's load balancers' front ends and health checks, in every project;
//! - its Trusted Proxies.
//!
//! Each record source is read as OneUptime (an address is protected whoever asks), in one bounded
//! query narrowed by the text an address of the block contains, and held to the block exactly
//! here: a range is refused when it holds a protected address, an address when a protected range
//! holds it. A source that cannot be read, or holds more matches than one read takes, leaves the
//! answer open: the check says it could not tell, so a block is refused and a feed serves nothing
//! new, rather than risk taking the project's own site down.

use crate::security_data_hooks::network_address_block::{
    canonical_address, contains_block, parse, AddressFamily, NetworkAddressBlock,
};
use crate::security_trusted_proxies::{cloudflare_ranges, is_behind_cloudflare};
use crate::unserved::{holds_any_of, Model};
use ou_db_pg::{DatabaseRequestType, InteractionProps, PgService};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_security::log_parsers::client_address_trust::to_trusted_proxies;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The most rows one source is read for in one check (`PROTECTED_ADDRESS_ROWS_PER_SOURCE`).
pub const PROTECTED_ADDRESS_ROWS_PER_SOURCE: usize = 2000;
/// The most rows each source is read for when a feed is served: as many as a feed has entries
/// (`SECURITY_BLOCKLIST_FEED_PROTECTION_ROWS_PER_SOURCE`).
pub const FEED_PROTECTION_ROWS_PER_SOURCE: usize = 20_000;
/// How long each server keeps what a project protects, besides its Protected Entities list
/// (`SECURITY_BLOCKLIST_FEED_PROTECTION_CACHE_IN_MS`).
pub const FEED_PROTECTION_CACHE: Duration = Duration::from_secs(60);
/// The most projects whose protections one server keeps (`CACHED_PROJECTS`).
const CACHED_PROJECTS: usize = 1000;
/// The most rows of a project's own lists read at once (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: usize = 10_000;
/// The most load balancers whose DNS names a check resolves (`LOAD_BALANCERS_RESOLVED_PER_CHECK`).
pub const LOAD_BALANCERS_RESOLVED_PER_CHECK: usize = 200;
/// How many DNS names are resolved at once (`DNS_NAMES_RESOLVED_AT_ONCE`).
const DNS_NAMES_RESOLVED_AT_ONCE: usize = 10;
/// How long a name's addresses are kept (`DnsResolutionCache`'s five minutes).
const DNS_SUCCESS_TTL: Duration = Duration::from_secs(5 * 60);
/// How long a name that could not be resolved waits to be asked again
/// (`DNS_FAILURE_RETRY_IN_MS`).
const DNS_FAILURE_RETRY: Duration = Duration::from_secs(30);
/// How long one lookup may take (`DEFAULT_DNS_LOOKUP_TIMEOUT_MS`).
const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
/// The most names whose answers one server keeps.
const DNS_NAMES_KEPT: usize = 10_000;
/// The most endpoints of a cloud resource read (`CLOUD_ENDPOINTS_MAX`).
const CLOUD_ENDPOINTS_MAX: usize = 50;

/// The cloud resource types listed by a DNS name and no address: AWS's Application, Network and
/// Gateway Load Balancers and Classic Load Balancers, whose addresses change behind their name
/// (`LOAD_BALANCER_TYPES`).
pub const LOAD_BALANCER_TYPES: [&str; 2] = [
    "AWS::ElasticLoadBalancingV2::LoadBalancer",
    "AWS::ElasticLoadBalancing::LoadBalancer",
];

/// The ranges that are not on the internet, which a block never covers
/// (`SECURITY_LOCAL_ADDRESS_RANGES`).
pub const LOCAL_ADDRESS_RANGES: [&str; 16] = [
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "224.0.0.0/4",
    "240.0.0.0/4",
    "::/128",
    "::1/128",
    "::ffff:0:0/96",
    "fc00::/7",
    "fe80::/10",
    "fec0::/10",
    "ff00::/8",
];

/// Where Google Cloud's front ends and health checks reach a load balancer's backends from
/// (`GOOGLE_LOAD_BALANCER_SOURCE_RANGES`: `GOOGLE_FRONT_END_RANGES`, then
/// `GOOGLE_HEALTH_CHECK_RANGES`).
pub const GOOGLE_LOAD_BALANCER_SOURCE_RANGES: [&str; 11] = [
    "35.191.0.0/16",
    "130.211.0.0/22",
    "2600:2d00:1:1::/64",
    "2600:2d00:1:b029::/64",
    "209.85.152.0/22",
    "209.85.204.0/22",
    "2600:1901:8001::/48",
    "136.124.104.0/22",
    "136.124.108.0/22",
    "2600:1904:7::/48",
    "2600:1904:8::/48",
];

/// Where a protection comes from (`SecurityProtectedAddressSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProtectedAddressSource {
    /// The project's Protected Entities list.
    ProtectedEntity,
    /// A range that is not on the internet.
    LocalRange,
    /// A host's addresses.
    Host,
    /// A Kubernetes node's addresses.
    KubernetesNode,
    /// A cloud resource's addresses, a load balancer's resolved names among them.
    CloudResource,
    /// A network device's addresses.
    NetworkDevice,
    /// A network endpoint's address.
    NetworkEndpoint,
    /// An address or range named in Address Names.
    AddressName,
    /// The address one of the project's probes checks from.
    Probe,
    /// The address one of OneUptime's probes checks from.
    GlobalProbe,
    /// OneUptime Cloud's probe addresses (`IP_WHITELIST`).
    OneUptimeCloud,
    /// The published ranges of the edge in front of the app.
    Edge,
    /// Google Cloud's load balancers' front ends and health checks.
    GoogleFrontEnd,
    /// The project's Trusted Proxies.
    TrustedProxy,
    /// OneUptime's own host: the Dashboard, its API and what its agents report to.
    OneUptime,
    /// An endpoint product's own service: blocking it cuts machines off from it.
    EndpointProduct,
    /// The host one of the project's monitors checks.
    Monitor,
    /// One of the project's status pages' own domains.
    StatusPage,
    /// A domain the project verified it owns, and every name under it.
    ProjectDomain,
    /// The hash of an empty file, which every machine holds many of.
    EmptyFile,
}

impl ProtectedAddressSource {
    /// As Node names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProtectedEntity => "ProtectedEntity",
            Self::LocalRange => "LocalRange",
            Self::Host => "Host",
            Self::KubernetesNode => "KubernetesNode",
            Self::CloudResource => "CloudResource",
            Self::NetworkDevice => "NetworkDevice",
            Self::NetworkEndpoint => "NetworkEndpoint",
            Self::AddressName => "AddressName",
            Self::Probe => "Probe",
            Self::GlobalProbe => "GlobalProbe",
            Self::OneUptimeCloud => "OneUptimeCloud",
            Self::Edge => "Edge",
            Self::GoogleFrontEnd => "GoogleFrontEnd",
            Self::TrustedProxy => "TrustedProxy",
            Self::OneUptime => "OneUptime",
            Self::EndpointProduct => "EndpointProduct",
            Self::Monitor => "Monitor",
            Self::StatusPage => "StatusPage",
            Self::ProjectDomain => "ProjectDomain",
            Self::EmptyFile => "EmptyFile",
        }
    }

    /// The table whose read a reader needs to be told which record protects an address
    /// (`PROTECTION_RECORD_MODELS`); `None` for a source no record holds.
    pub const fn record_table(self) -> Option<&'static str> {
        match self {
            Self::ProtectedEntity => Some("SecurityProtectedEntity"),
            Self::Host => Some("Host"),
            Self::KubernetesNode => Some("KubernetesResource"),
            Self::CloudResource => Some("CloudResource"),
            Self::NetworkDevice => Some("NetworkDevice"),
            Self::NetworkEndpoint => Some("NetworkEndpoint"),
            Self::AddressName => Some("NetworkAddressName"),
            Self::Probe => Some("Probe"),
            // A domain's: the monitor that checks it, the status page it serves.
            Self::Monitor => Some("Monitor"),
            Self::StatusPage => Some("StatusPage"),
            Self::LocalRange
            | Self::GlobalProbe
            | Self::OneUptimeCloud
            | Self::Edge
            | Self::GoogleFrontEnd
            | Self::TrustedProxy
            | Self::OneUptime
            | Self::EndpointProduct
            | Self::ProjectDomain
            | Self::EmptyFile => None,
        }
    }

    /// Whether a record holds it, so that a protection without a name is one a reader may not
    /// be told of (`SECURITY_PROTECTED_RECORD_SOURCES`).
    pub(crate) const fn is_record_source(self) -> bool {
        matches!(
            self,
            Self::ProtectedEntity
                | Self::Host
                | Self::KubernetesNode
                | Self::CloudResource
                | Self::NetworkDevice
                | Self::NetworkEndpoint
                | Self::AddressName
                | Self::Probe
                | Self::Monitor
                | Self::StatusPage
        )
    }

    /// What protects an address of this source, in Node's words
    /// (`SECURITY_PROTECTED_ADDRESS_SENTENCES`).
    const fn sentence(self) -> &'static str {
        match self {
            Self::ProtectedEntity => "{{address}} is on your Protected Entities list.",
            Self::LocalRange => "{{address}} is not on the internet: it is a private, loopback, link-local or reserved range, which no edge needs to block.",
            Self::Host => "{{address}} is the address of host {{name}}.",
            Self::KubernetesNode => "{{address}} is the address of Kubernetes node {{name}}.",
            Self::CloudResource => "{{address}} is the address of {{kind}} {{name}} in {{where}}.",
            Self::NetworkDevice => "{{address}} is the address of network device {{name}}.",
            Self::NetworkEndpoint => "{{address}} is the address of network endpoint {{name}}.",
            Self::AddressName => "{{address}} is named {{name}} in your Address Names.",
            Self::Probe => "{{address}} is the address your probe {{name}} checks from.",
            Self::GlobalProbe => "{{address}} is the address OneUptime's probe {{name}} checks from.",
            Self::OneUptimeCloud => "{{address}} is one of OneUptime Cloud's probe addresses.",
            Self::Edge => "{{address}} is one of {{name}}'s addresses, and {{name}} is in front of your app: blocking it would take your site down.",
            Self::GoogleFrontEnd => "{{address}} is where Google Cloud's front ends and health checks reach the backends of your load balancer {{name}} from: blocking it would cut off its visitors and fail its health checks.",
            Self::TrustedProxy => "{{address}} is on your Trusted Proxies: OneUptime trusts it as one of your own proxies, and blocking it would cut off everyone it forwards.",
            Self::OneUptime => "{{address}} is OneUptime's own address: blocking it would cut your machines and agents off from OneUptime.",
            Self::EndpointProduct => "{{address}} is {{name}}'s own address: blocking it would cut your machines off from {{name}}.",
            Self::Monitor => "{{address}} is the host your monitor {{name}} checks.",
            Self::StatusPage => "{{address}} is the domain of your status page {{name}}.",
            Self::ProjectDomain => "{{address}} is a domain your project verified it owns.",
            Self::EmptyFile => "{{address}} is the hash of an empty file: blocking it would block every empty file on every machine.",
        }
    }
}

/// A cloud resource whose account OneUptime does not know (`SECURITY_PROTECTED_CLOUD_RESOURCE_WITHOUT_ACCOUNT`).
const CLOUD_RESOURCE_WITHOUT_ACCOUNT: &str = "{{address}} is the address of {{kind}} {{name}}.";
/// Google's front ends with no load balancer of the project's named
/// (`SECURITY_PROTECTED_GOOGLE_FRONT_END_WITHOUT_LOAD_BALANCER`).
const GOOGLE_FRONT_END_WITHOUT_LOAD_BALANCER: &str = "{{address}} is where Google Cloud's front ends and health checks connect from, and nobody else does: blocking it would cut off the visitors of a Google Cloud load balancer in front of your app and fail its health checks.";
/// A record's address, said to someone who may not read that kind of record
/// (`SECURITY_PROTECTED_OWN_ADDRESS`).
const OWN_ADDRESS: &str = "{{address}} is one of your project's own addresses.";
/// The same, of a domain (`SECURITY_PROTECTED_OWN_DOMAIN`).
const OWN_DOMAIN: &str = "{{address}} is one of your project's own domains.";
/// A domain whose block would block a protected name under it
/// (`SECURITY_PROTECTED_DOMAIN_HOLDS`).
const DOMAIN_HOLDS: &str = "Blocking {{value}} would also block {{address}}.";
/// A domain or a URL under a protected domain (`SECURITY_PROTECTED_UNDER_DOMAIN`).
const UNDER_DOMAIN: &str = "{{value}} is part of {{address}}.";
/// A range that holds a protected address (`SECURITY_PROTECTED_RANGE_HOLDS`).
const RANGE_HOLDS: &str = "{{value}} holds {{address}}.";
/// An address inside a protected range (`SECURITY_PROTECTED_INSIDE_RANGE`).
const INSIDE_RANGE: &str = "{{value}} is inside {{address}}.";

/// An address or range that is protected, and what protects it (`SecurityAddressProtection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressProtection {
    /// Where it comes from.
    pub source: ProtectedAddressSource,
    /// The address or range, as a block writes it.
    pub protected_value: String,
    /// The record that holds it, or the edge or load balancer; empty when none is named.
    pub name: String,
    /// A cloud resource's kind.
    pub kind: Option<String>,
    /// A cloud resource's account.
    pub location: Option<String>,
    /// The record that holds it.
    pub record_id: Option<String>,
    /// The address block it protects; `None` for a domain or a file.
    block: Option<NetworkAddressBlock>,
}

impl AddressProtection {
    /// The address block it protects; `None` for a domain or a file.
    pub fn block(&self) -> Option<&NetworkAddressBlock> {
        self.block.as_ref()
    }

    /// A domain, a URL's host or a file's hash protected by `source`, named `name`.
    pub(crate) fn of_domain(
        source: ProtectedAddressSource,
        value: &str,
        name: &str,
        record_id: Option<&str>,
        kind: Option<&str>,
        location: Option<&str>,
    ) -> Self {
        Self {
            source,
            protected_value: value.to_string(),
            name: name.to_string(),
            kind: kind.filter(|kind| !kind.is_empty()).map(str::to_string),
            location: location
                .filter(|location| !location.is_empty())
                .map(str::to_string),
            record_id: record_id.map(str::to_string),
            block: None,
        }
    }

    /// The same, told to someone who may not read the record that holds it: only that the
    /// address is the project's own.
    pub(crate) fn withheld(&self) -> Self {
        Self {
            source: self.source,
            protected_value: self.protected_value.clone(),
            name: String::new(),
            kind: None,
            location: None,
            record_id: None,
            block: self.block.clone(),
        }
    }

    /// The protection with any record name/kind/location omitted (`withoutRecordNames`): everyone
    /// who reads a finding or case reads it, and may not have permission to read that record.
    pub fn without_record_names(&self) -> Self {
        if self.source.is_record_source() {
            self.withheld()
        } else {
            self.clone()
        }
    }

    /// The protection as `props` may be told of it in `project_id` (`asSeenBy`): the record a
    /// record source names left out for a reader who may not read that kind of record. OneUptime
    /// and a server admin are told all.
    pub fn as_seen_by(&self, props: &InteractionProps) -> Self {
        if props.is_root || props.is_master_admin {
            return self.clone();
        }
        match self.source.record_table() {
            Some(table) => {
                let model = Model::Table(table);
                if holds_any_of(
                    props,
                    model.permissions(DatabaseRequestType::Read),
                    model.wildcard(DatabaseRequestType::Read),
                    false,
                ) {
                    self.clone()
                } else {
                    self.withheld()
                }
            }
            None => self.clone(),
        }
    }

    /// The sentence that says what protects it (`getSecurityProtectionSentence`).
    pub(crate) fn sentence(&self) -> &'static str {
        if self.source.is_record_source() && self.name.is_empty() {
            return if parse(&self.protected_value).is_some() {
                OWN_ADDRESS
            } else {
                OWN_DOMAIN
            };
        }
        if self.source == ProtectedAddressSource::CloudResource && self.location.is_none() {
            return CLOUD_RESOURCE_WITHOUT_ACCOUNT;
        }
        if self.source == ProtectedAddressSource::GoogleFrontEnd && self.name.is_empty() {
            return GOOGLE_FRONT_END_WITHOUT_LOAD_BALANCER;
        }
        self.source.sentence()
    }
}

/// Why a block of `value` is refused, in English, as the server answers it
/// (`describeSecurityAddressProtection`): "35.205.11.0/24 holds 35.205.11.131. 35.205.11.131 is
/// the address of host web-3."
pub fn describe_protection(value: &str, protection: &AddressProtection) -> String {
    let address = protection.protected_value.as_str();
    let name = if protection.name.is_empty() {
        address
    } else {
        protection.name.as_str()
    };
    let fill = |template: &str| {
        template
            .replace("{{value}}", value)
            .replace("{{address}}", address)
            .replace("{{name}}", name)
            .replace("{{kind}}", protection.kind.as_deref().unwrap_or("resource"))
            .replace("{{where}}", protection.location.as_deref().unwrap_or(""))
    };
    let sentence = fill(protection.sentence());
    match protection_lead(value, address) {
        Some(lead) => format!("{} {sentence}", fill(lead)),
        None => sentence,
    }
}

/// The sentence before what protects a value when the two are not the same
/// (`getSecurityProtectionLead`): a range that holds a protected address, an address inside a
/// protected range, a domain that would block a protected one under it, or a domain or a URL
/// under a protected domain.
pub(crate) fn protection_lead(value: &str, protected_value: &str) -> Option<&'static str> {
    if let (Some(value), Some(protected)) = (parse(value), parse(protected_value)) {
        if value.prefix_length == protected.prefix_length && contains_block(&value, &protected) {
            return None;
        }
        return Some(if contains_block(&value, &protected) {
            RANGE_HOLDS
        } else {
            INSIDE_RANGE
        });
    }
    let (blocked, protected) = (domain_of(value)?, domain_of(protected_value)?);
    let is_url = value.contains("://");
    if !is_url && blocked == protected {
        return None;
    }
    if !is_url && protected.ends_with(&format!(".{blocked}")) {
        return Some(DOMAIN_HOLDS);
    }
    (blocked == protected || blocked.ends_with(&format!(".{protected}"))).then_some(UNDER_DOMAIN)
}

/// The domain a value names: a domain itself, or a URL's host when that is a domain
/// (`domainOf`).
fn domain_of(value: &str) -> Option<String> {
    let text = value.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    let is_domain_text = |text: &str| {
        text.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'.' || byte == b'-'
        })
    };
    if !text.contains("://") {
        return (is_domain_text(&text) && text.contains('.')).then_some(text);
    }
    let host = url::Url::parse(&text).ok()?.host_str()?.to_string();
    (is_domain_text(&host) && host.bytes().any(|byte| byte.is_ascii_lowercase())).then_some(host)
}

/// Whether two blocks share an address (`NetworkAddressBlockUtil.overlaps`).
pub fn overlaps(left: &NetworkAddressBlock, right: &NetworkAddressBlock) -> bool {
    contains_block(left, right) || contains_block(right, left)
}

/// The first protection, in the list's order, that `block` overlaps (`findProtectionAmong`).
pub fn find_protection_among<'a>(
    block: &NetworkAddressBlock,
    protections: &'a [AddressProtection],
) -> Option<&'a AddressProtection> {
    protections.iter().find(|protection| {
        protection
            .block
            .as_ref()
            .is_some_and(|protected| overlaps(block, protected))
    })
}

/// The range not on the internet that `block` overlaps, if any (`findLocalRangeProtection`).
pub fn find_local_range_protection(block: &NetworkAddressBlock) -> Option<AddressProtection> {
    local_range_protections().into_iter().find(|protection| {
        protection
            .block
            .as_ref()
            .is_some_and(|protected| overlaps(block, protected))
    })
}

/// `true` for an ASCII decimal port, up to 65535 (`isPortSuffix`, the colon taken off).
fn is_port(port: &str) -> bool {
    !port.is_empty()
        && port.len() <= 5
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u32>().is_ok_and(|port| port <= 65_535)
}

/// An address however a record wrote it - in brackets, with a port or a zone - as one address
/// (`readSecurityAddress`); `None` when it is not one.
pub fn read_security_address(value: &str) -> Option<String> {
    let mut address = value.trim();
    if let Some(rest) = address.strip_prefix('[') {
        let close = rest.find(']')?;
        let after = &rest[close + 1..];
        if close < 1 || (!after.is_empty() && !after.strip_prefix(':').is_some_and(is_port)) {
            return None;
        }
        address = &rest[..close];
    } else if let Some(last_dot) = address.rfind('.') {
        if let Some(colon) = address[last_dot..].find(':') {
            let colon = last_dot + colon;
            if !is_port(&address[colon + 1..]) {
                return None;
            }
            address = &address[..colon];
        }
    }
    let address = address
        .split_once('%')
        .map_or(address, |(address, _)| address);
    canonical_address(address)
}

/// The protections `values` hold, each an address however it was written or a range, once each
/// (`protectionsOf`).
fn protections_of<I, S>(
    values: I,
    source: ProtectedAddressSource,
    name: &str,
    record_id: Option<&str>,
    kind: Option<&str>,
    location: Option<&str>,
) -> Vec<AddressProtection>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen: HashSet<String> = HashSet::new();
    let mut protections = Vec::new();
    for value in values {
        let value = value.as_ref();
        let Some(block) = read_security_address(value)
            .and_then(|address| parse(&address))
            .or_else(|| parse(value))
        else {
            continue;
        };
        if !seen.insert(block.text.clone()) {
            continue;
        }
        protections.push(AddressProtection {
            source,
            protected_value: block.text.clone(),
            name: name.to_string(),
            kind: kind.filter(|kind| !kind.is_empty()).map(str::to_string),
            location: location
                .filter(|location| !location.is_empty())
                .map(str::to_string),
            record_id: record_id.map(str::to_string),
            block: Some(block),
        });
    }
    protections
}

/// The ranges that are not on the internet, as protections (`getLocalRangeProtections`).
pub fn local_range_protections() -> Vec<AddressProtection> {
    protections_of(
        LOCAL_ADDRESS_RANGES,
        ProtectedAddressSource::LocalRange,
        "",
        None,
        None,
        None,
    )
}

/// Google Cloud's front ends and health checks, as protections (`getGoogleFrontEndProtections`).
pub fn google_front_end_protections() -> Vec<AddressProtection> {
    protections_of(
        GOOGLE_LOAD_BALANCER_SOURCE_RANGES,
        ProtectedAddressSource::GoogleFrontEnd,
        "",
        None,
        None,
        None,
    )
}

/// The entries of a setting or a list: comma- or space-separated (`settingEntries`,
/// `listEntries`).
fn list_entries(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', ' '])
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
}

/// OneUptime Cloud's probe addresses, from `IP_WHITELIST` (`getOneUptimeCloudProtections`).
pub fn oneuptime_cloud_protections(ip_whitelist: &str) -> Vec<AddressProtection> {
    let blocks: Vec<String> = list_entries(ip_whitelist)
        .filter_map(parse)
        .map(|block| block.text)
        .collect();
    protections_of(
        blocks,
        ProtectedAddressSource::OneUptimeCloud,
        "OneUptime Cloud",
        None,
        None,
        None,
    )
}

/// The text every address of `block` contains, as records write addresses
/// (`getProtectedAddressPrefilter`): an IPv4 block's whole octets, an IPv6 block's first group;
/// `None` when it narrows nothing.
pub fn protected_address_prefilter(block: &NetworkAddressBlock) -> Option<String> {
    match block.family {
        AddressFamily::V4 => {
            let address = block.text.split('/').next().unwrap_or_default();
            let octets: Vec<&str> = address.split('.').collect();
            let kept = usize::try_from((block.prefix_length / 8).min(4)).unwrap_or(4);
            match kept {
                0 => None,
                4 => Some(octets.join(".")),
                _ => Some(format!("{}.", octets[..kept.min(octets.len())].join("."))),
            }
        }
        AddressFamily::V6 => {
            let first = block.groups.first().copied().unwrap_or(0);
            if block.prefix_length < 16 || first == 0 {
                Some(":".to_string())
            } else {
                Some(format!("{first:x}:"))
            }
        }
    }
}

/// What one source read: the protections it holds, and whether it read them all
/// (`SourceReading`).
#[derive(Debug, Default)]
struct SourceReading {
    protections: Vec<AddressProtection>,
    is_complete: bool,
}

/// What a source is asked for (`SourceScan`): the text an address it holds must contain (`None`
/// for every address it holds), and how many rows to read at most.
#[derive(Debug, Clone)]
struct SourceScan {
    contains: Option<String>,
    limit: usize,
}

impl SourceScan {
    /// One row past the limit, to tell a reading that is not whole (`readLimit`).
    fn read_limit(&self) -> i64 {
        i64::try_from(self.limit + 1).unwrap_or(i64::MAX)
    }

    /// The `ILIKE` pattern a column's text is held to, or `None` for any text.
    fn pattern(&self) -> Option<String> {
        self.contains.as_ref().map(|text| {
            let escaped = text
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            format!("%{escaped}%")
        })
    }

    /// The rows a read keeps, and whether it read them all (`keepRead`).
    fn keep(&self, mut rows: Vec<PgRow>) -> (Vec<PgRow>, bool) {
        let is_complete = rows.len() <= self.limit;
        rows.truncate(self.limit);
        (rows, is_complete)
    }
}

/// What protects a block, if anything (`SecurityProtectionCheck`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtectionCheck {
    /// What protects it.
    pub protection: Option<AddressProtection>,
    /// The sources OneUptime could not read in full: while any is, a block not found protected
    /// may still be, and is not made.
    pub unread_sources: Vec<ProtectedAddressSource>,
}

/// Everything the project protects, read whole (`SecurityProtectionSnapshot`).
#[derive(Debug, Clone, Default)]
pub struct ProtectionSnapshot {
    /// The protections.
    pub protections: Vec<AddressProtection>,
    /// The sources that could not be read: nothing is known of what they protect.
    pub unread_sources: Vec<ProtectedAddressSource>,
    /// The sources that hold more rows than one read takes.
    pub incomplete_sources: Vec<ProtectedAddressSource>,
}

/// The addresses a feed may serve, and those it holds back with what protects them
/// (`SecurityBlocklistFeedProtectionCheck`).
#[derive(Debug, Clone, Default)]
pub struct FeedProtectionCheck {
    /// `false` when something that would protect an entry could not be read: nothing new is
    /// served.
    pub is_readable: bool,
    /// Everything that protects an address, the Protected Entities list first: what each entry
    /// is held to.
    pub protections: Vec<AddressProtection>,
}

impl FeedProtectionCheck {
    /// What protects `entry` (an address or a range), if anything.
    pub fn protection_of(&self, entry: &str) -> Option<&AddressProtection> {
        let block = parse(entry)?;
        find_protection_among(&block, &self.protections)
    }

    /// What protects `block`, ignoring sources in `excluded` (for example `LocalRange` when
    /// checking whether CrowdSec banned one of the project's own addresses).
    pub fn protection_of_block_excluding(
        &self,
        block: &NetworkAddressBlock,
        excluded: &[ProtectedAddressSource],
    ) -> Option<&AddressProtection> {
        self.protections.iter().find(|protection| {
            !excluded.contains(&protection.source)
                && protection
                    .block
                    .as_ref()
                    .is_some_and(|protected| overlaps(block, protected))
        })
    }
}

/// A name's addresses as they were looked up.
#[derive(Debug, Clone)]
struct DnsAnswer {
    addresses: Vec<String>,
    is_resolved: bool,
    until: Instant,
}

/// Resolves load balancers' DNS names, keeping each answer five minutes and a failure thirty
/// seconds (`DnsResolutionCache`).
#[derive(Debug, Default)]
struct DnsCache {
    answers: Mutex<HashMap<String, DnsAnswer>>,
}

impl DnsCache {
    /// The addresses `name` resolves to; not resolved when the lookup failed or timed out. A
    /// name that exists nowhere resolves to none.
    async fn lookup(&self, name: &str) -> (Vec<String>, bool) {
        let name = name.trim().trim_end_matches('.').to_lowercase();
        if let Some(answer) = self.answers.lock().get(&name) {
            if Instant::now() < answer.until {
                return (answer.addresses.clone(), answer.is_resolved);
            }
        }
        let looked_up = tokio::time::timeout(
            DNS_LOOKUP_TIMEOUT,
            tokio::net::lookup_host(format!("{name}:443")),
        )
        .await;
        let (addresses, is_resolved) = match looked_up {
            Ok(Ok(found)) => {
                let mut addresses: Vec<String> = Vec::new();
                for address in found {
                    let text = address.ip().to_string();
                    if !addresses.contains(&text) {
                        addresses.push(text);
                    }
                }
                (addresses, true)
            }
            // A name that exists nowhere protects nothing; any other failure leaves it unknown.
            Ok(Err(error)) if is_no_address(&error) => (Vec::new(), true),
            Ok(Err(_)) | Err(_) => (Vec::new(), false),
        };
        let mut answers = self.answers.lock();
        if answers.len() >= DNS_NAMES_KEPT {
            answers.clear();
        }
        answers.insert(
            name,
            DnsAnswer {
                addresses: addresses.clone(),
                is_resolved,
                until: Instant::now()
                    + if is_resolved {
                        DNS_SUCCESS_TTL
                    } else {
                        DNS_FAILURE_RETRY
                    },
            },
        );
        (addresses, is_resolved)
    }
}

/// Whether a lookup said the name has no address (`ENOTFOUND`, `ENODATA`).
fn is_no_address(error: &std::io::Error) -> bool {
    let text = error.to_string().to_lowercase();
    text.contains("not known")
        || text.contains("no address")
        || text.contains("nodename nor servname")
        || text.contains("name or service not known")
        || text.contains("no data")
}

/// What a project's snapshot was read as, and when.
#[derive(Debug, Clone)]
struct CachedSnapshot {
    snapshot: ProtectionSnapshot,
    read_at: Instant,
}

/// Reads what a project protects (`SecurityProtectedAddresses`), as OneUptime.
pub struct ProtectedAddresses {
    pool: PgPool,
    ip_whitelist: String,
    /// OneUptime's own host (`HOST`) and the host status pages point their DNS at
    /// (`STATUS_PAGE_CNAME_RECORD`), which no block of a domain may touch.
    oneuptime_hosts: (String, String),
    policy: SsrfPolicy,
    dns: DnsCache,
    feeds: Mutex<HashMap<Uuid, CachedSnapshot>>,
}

impl std::fmt::Debug for ProtectedAddresses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProtectedAddresses")
            .field("has_ip_whitelist", &!self.ip_whitelist.trim().is_empty())
            .finish_non_exhaustive()
    }
}

/// A source's reader, run by [`ProtectedAddresses::read_source`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reader {
    ProtectedEntities,
    Probes,
    AddressNames,
    Hosts,
    KubernetesNodes,
    CloudResources,
    NetworkDevices,
    NetworkEndpoints,
    LoadBalancers,
    Edges,
    TrustedProxies,
}

impl Reader {
    /// Every source, the project's own list first, in the order a check reads them.
    const ALL: [Self; 11] = [
        Self::ProtectedEntities,
        Self::Probes,
        Self::AddressNames,
        Self::Hosts,
        Self::KubernetesNodes,
        Self::CloudResources,
        Self::NetworkDevices,
        Self::NetworkEndpoints,
        Self::LoadBalancers,
        Self::Edges,
        Self::TrustedProxies,
    ];

    const fn source(self) -> ProtectedAddressSource {
        match self {
            Self::ProtectedEntities => ProtectedAddressSource::ProtectedEntity,
            Self::Probes => ProtectedAddressSource::Probe,
            Self::AddressNames => ProtectedAddressSource::AddressName,
            Self::Hosts => ProtectedAddressSource::Host,
            Self::KubernetesNodes => ProtectedAddressSource::KubernetesNode,
            Self::CloudResources | Self::LoadBalancers => ProtectedAddressSource::CloudResource,
            Self::NetworkDevices => ProtectedAddressSource::NetworkDevice,
            Self::NetworkEndpoints => ProtectedAddressSource::NetworkEndpoint,
            Self::Edges => ProtectedAddressSource::Edge,
            Self::TrustedProxies => ProtectedAddressSource::TrustedProxy,
        }
    }
}

impl ProtectedAddresses {
    /// Reads `pool`'s projects; OneUptime Cloud's probes check from `ip_whitelist`
    /// (`IP_WHITELIST`), and an edge's published ranges are fetched under `policy`.
    pub fn new(pool: PgPool, ip_whitelist: impl Into<String>, policy: SsrfPolicy) -> Self {
        Self {
            pool,
            ip_whitelist: ip_whitelist.into(),
            oneuptime_hosts: (String::new(), String::new()),
            policy,
            dns: DnsCache::default(),
            feeds: Mutex::new(HashMap::new()),
        }
    }

    /// The same, knowing OneUptime's own host `host` (`HOST`) and the host status pages point
    /// their DNS at, `status_page_cname` (`STATUS_PAGE_CNAME_RECORD`).
    #[must_use]
    pub fn with_oneuptime_hosts(
        mut self,
        host: impl Into<String>,
        status_page_cname: impl Into<String>,
    ) -> Self {
        self.oneuptime_hosts = (host.into(), status_page_cname.into());
        self
    }

    /// OneUptime's own host and the host status pages point their DNS at.
    pub(crate) fn oneuptime_hosts(&self) -> (&str, &str) {
        (&self.oneuptime_hosts.0, &self.oneuptime_hosts.1)
    }

    /// The database what a project protects is read from.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// What protects a block of `block` in `project_id`, if anything: the first protection
    /// found, the project's own list first (`findProtection`). Never fails: a source that cannot
    /// be read is named in `unread_sources`.
    pub async fn find_protection(
        &self,
        project_id: Uuid,
        block: &NetworkAddressBlock,
    ) -> ProtectionCheck {
        if let Some(local) = find_local_range_protection(block) {
            return ProtectionCheck {
                protection: Some(local),
                unread_sources: Vec::new(),
            };
        }
        for statics in [
            oneuptime_cloud_protections(&self.ip_whitelist),
            google_front_end_protections(),
        ] {
            if let Some(found) = find_protection_among(block, &statics) {
                return ProtectionCheck {
                    protection: Some(found.clone()),
                    unread_sources: Vec::new(),
                };
            }
        }
        let scan = SourceScan {
            contains: protected_address_prefilter(block),
            limit: PROTECTED_ADDRESS_ROWS_PER_SOURCE,
        };
        let mut unread_sources: Vec<ProtectedAddressSource> = Vec::new();
        for reader in Reader::ALL {
            let source = reader.source();
            match self.read_source(reader, project_id, &scan).await {
                Ok(reading) => {
                    if let Some(found) = find_protection_among(block, &reading.protections) {
                        return ProtectionCheck {
                            protection: Some(found.clone()),
                            unread_sources: Vec::new(),
                        };
                    }
                    if !reading.is_complete && !unread_sources.contains(&source) {
                        unread_sources.push(source);
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        %project_id,
                        source = source.as_str(),
                        block = %block.text,
                        error = %error,
                        "SecurityProtectedAddresses: could not read the project's addresses of a source; the block is not made"
                    );
                    if !unread_sources.contains(&source) {
                        unread_sources.push(source);
                    }
                }
            }
        }
        ProtectionCheck {
            protection: None,
            unread_sources,
        }
    }

    /// Every address and range OneUptime protects in `project_id`, read whole, from the very
    /// sources [`Self::find_protection`] reads, up to `limit_per_source` rows each
    /// (`readAllProtections`). Never fails.
    pub async fn read_all_protections(
        &self,
        project_id: Uuid,
        limit_per_source: usize,
    ) -> ProtectionSnapshot {
        let scan = SourceScan {
            contains: None,
            limit: limit_per_source,
        };
        let mut snapshot = ProtectionSnapshot {
            protections: local_range_protections()
                .into_iter()
                .chain(oneuptime_cloud_protections(&self.ip_whitelist))
                .chain(google_front_end_protections())
                .collect(),
            ..ProtectionSnapshot::default()
        };
        for reader in Reader::ALL {
            let source = reader.source();
            match self.read_source(reader, project_id, &scan).await {
                Ok(reading) => {
                    snapshot.protections.extend(reading.protections);
                    if !reading.is_complete && !snapshot.incomplete_sources.contains(&source) {
                        snapshot.incomplete_sources.push(source);
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        %project_id,
                        source = source.as_str(),
                        error = %error,
                        "SecurityProtectedAddresses: could not read the project's addresses of a source for its blocklist feeds"
                    );
                    if !snapshot.unread_sources.contains(&source) {
                        snapshot.unread_sources.push(source);
                    }
                }
            }
        }
        snapshot
    }

    /// What a project's blocklist feeds hold their entries to as they serve them
    /// (`SecurityBlocklistFeedProtection.check`): the Protected Entities list read afresh, and
    /// everything OneUptime protects by itself, kept a minute per project on this server. A
    /// source that cannot be read makes the check unreadable, and is read again on the next
    /// fetch.
    pub async fn feed_protection(&self, project_id: Uuid) -> FeedProtectionCheck {
        let listed = match self.read_protected_entities(project_id).await {
            Ok(reading) => reading.protections,
            Err(error) => {
                tracing::warn!(%project_id, error = %error, "SecurityBlocklistFeedProtection: could not read the project's Protected Entities; its feeds serve nothing new until they can be read");
                return FeedProtectionCheck::default();
            }
        };
        let snapshot = self.feed_snapshot(project_id).await;
        if !snapshot.unread_sources.is_empty() {
            self.feeds.lock().remove(&project_id);
            return FeedProtectionCheck::default();
        }
        if !snapshot.incomplete_sources.is_empty() {
            tracing::debug!(%project_id, "SecurityBlocklistFeedProtection: the project holds more rows of a source than one read takes; its feeds hold their entries to the rows read, and every block was checked against all of them when it was made");
        }
        FeedProtectionCheck {
            is_readable: true,
            protections: listed
                .into_iter()
                .chain(snapshot.protections.into_iter().filter(|protection| {
                    protection.source != ProtectedAddressSource::ProtectedEntity
                }))
                .collect(),
        }
    }

    /// Everything OneUptime protects of the project, kept [`FEED_PROTECTION_CACHE`].
    async fn feed_snapshot(&self, project_id: Uuid) -> ProtectionSnapshot {
        if let Some(cached) = self.feeds.lock().get(&project_id) {
            if cached.read_at.elapsed() < FEED_PROTECTION_CACHE {
                return cached.snapshot.clone();
            }
        }
        let snapshot = self
            .read_all_protections(project_id, FEED_PROTECTION_ROWS_PER_SOURCE)
            .await;
        if snapshot.unread_sources.is_empty() {
            let mut feeds = self.feeds.lock();
            if feeds.len() >= CACHED_PROJECTS && !feeds.contains_key(&project_id) {
                if let Some(oldest) = feeds
                    .iter()
                    .min_by_key(|(_, cached)| cached.read_at)
                    .map(|(id, _)| *id)
                {
                    feeds.remove(&oldest);
                }
            }
            feeds.insert(
                project_id,
                CachedSnapshot {
                    snapshot: snapshot.clone(),
                    read_at: Instant::now(),
                },
            );
        }
        snapshot
    }

    async fn read_source(
        &self,
        reader: Reader,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        match reader {
            Reader::ProtectedEntities => self.read_protected_entities(project_id).await,
            Reader::Probes => self.read_probes(project_id, scan).await,
            Reader::AddressNames => self.read_address_names(project_id, scan).await,
            Reader::Hosts => self.read_hosts(project_id, scan).await,
            Reader::KubernetesNodes => self.read_kubernetes_nodes(project_id, scan).await,
            Reader::CloudResources => self.read_cloud_resources(project_id, scan).await,
            Reader::NetworkDevices => self.read_network_devices(project_id, scan).await,
            Reader::NetworkEndpoints => self.read_network_endpoints(project_id, scan).await,
            Reader::LoadBalancers => self.read_load_balancers(project_id).await,
            Reader::Edges => self.read_edges(project_id).await,
            Reader::TrustedProxies => self.read_trusted_proxies(project_id).await,
        }
    }

    /// The project's Protected Entities list: its address entries (`readProtectedEntities`).
    async fn read_protected_entities(
        &self,
        project_id: Uuid,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "value", "description" FROM "SecurityProtectedEntity"
               WHERE "projectId" = $1 AND "entityType" = 'IP Address' AND "deletedAt" IS NULL
               ORDER BY "createdAt", "_id"
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(i64::try_from(LIMIT_PER_PROJECT).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let is_complete = rows.len() < LIMIT_PER_PROJECT;
        let mut protections = Vec::new();
        for row in &rows {
            let value = text(row, "value");
            let description = text(row, "description");
            let name = if description.trim().is_empty() {
                value.clone()
            } else {
                description.trim().to_string()
            };
            protections.extend(protections_of(
                [value.as_str()],
                ProtectedAddressSource::ProtectedEntity,
                &name,
                id(row).as_deref(),
                None,
                None,
            ));
        }
        Ok(SourceReading {
            protections,
            is_complete,
        })
    }

    /// The addresses the project's probes check in from and those on their own network
    /// interfaces, and the addresses OneUptime's own probes check in from (`readProbes`).
    async fn read_probes(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let own = self.read_project_probes(project_id, scan).await?;
        let global = self.read_global_probes(scan).await?;
        Ok(SourceReading {
            protections: own
                .protections
                .into_iter()
                .chain(global.protections)
                .collect(),
            is_complete: own.is_complete && global.is_complete,
        })
    }

    /// The project's own probes, as OneUptime reads them (`readProjectProbes`).
    async fn read_project_probes(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let own = sqlx::query(
            r#"SELECT "_id", "name", "egressIpAddress", "interfaceIpAddresses" FROM "Probe"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (($2::text IS NULL AND ("egressIpAddress" IS NOT NULL OR "interfaceIpAddresses" IS NOT NULL))
                   OR "egressIpAddress" ILIKE $2 OR "interfaceIpAddresses" ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (own, is_complete) = scan.keep(own);
        Ok(SourceReading {
            protections: own
                .iter()
                .flat_map(|row| probe_protections(row, ProtectedAddressSource::Probe))
                .collect(),
            is_complete,
        })
    }

    /// OneUptime's own probes, which belong to no project: read as OneUptime, whoever asks
    /// (`readGlobalProbes`).
    async fn read_global_probes(&self, scan: &SourceScan) -> Result<SourceReading, sqlx::Error> {
        let global = sqlx::query(
            r#"SELECT "_id", "name", "egressIpAddress", NULL::text AS "interfaceIpAddresses"
               FROM "Probe"
               WHERE "isGlobalProbe" = true AND "deletedAt" IS NULL
                 AND (($1::text IS NULL AND "egressIpAddress" IS NOT NULL) OR "egressIpAddress" ILIKE $1)
               ORDER BY "createdAt", "_id"
               LIMIT $2"#,
        )
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (global, is_complete) = scan.keep(global);
        Ok(SourceReading {
            protections: global
                .iter()
                .flat_map(|row| probe_protections(row, ProtectedAddressSource::GlobalProbe))
                .collect(),
            is_complete,
        })
    }

    /// The addresses and ranges people named (Network > Address Names): the addresses the scan's
    /// text finds, and every range, since a range that holds the block shares no text with it
    /// (`readAddressNames`).
    async fn read_address_names(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let pattern = scan.pattern();
        let addresses = sqlx::query(
            r#"SELECT "_id", "name", "address" FROM "NetworkAddressName"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (($2::text IS NULL AND "address" IS NOT NULL) OR "address" ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(pattern.as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let ranges = if scan.contains.is_some() {
            sqlx::query(
                r#"SELECT "_id", "name", "address" FROM "NetworkAddressName"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "address" LIKE '%/%'
                   ORDER BY "createdAt", "_id"
                   LIMIT $2"#,
            )
            .bind(project_id)
            .bind(i64::try_from(LIMIT_PER_PROJECT + 1).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?
        } else {
            Vec::new()
        };
        let (addresses, addresses_complete) = scan.keep(addresses);
        let ranges_complete = ranges.len() <= LIMIT_PER_PROJECT;
        Ok(SourceReading {
            protections: addresses
                .iter()
                .chain(ranges.iter().take(LIMIT_PER_PROJECT))
                .flat_map(address_name_protections)
                .collect(),
            is_complete: addresses_complete && ranges_complete,
        })
    }

    /// Its hosts' addresses; archived hosts protect nothing (`readHosts`).
    async fn read_hosts(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "hostIdentifier", "hostIpAddresses"::text AS "hostIpAddresses"
               FROM "Host"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false
                 AND (($2::text IS NULL AND "hostIpAddresses" IS NOT NULL)
                   OR "hostIpAddresses"::text ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (rows, is_complete) = scan.keep(rows);
        Ok(SourceReading {
            protections: rows.iter().flat_map(host_protections).collect(),
            is_complete,
        })
    }

    /// Its Kubernetes nodes' InternalIP and ExternalIP (`readKubernetesNodes`).
    async fn read_kubernetes_nodes(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "status" FROM "KubernetesResource"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "kind" = 'Node'
                 AND (($2::text IS NULL AND "status" IS NOT NULL) OR "status"::text ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (rows, is_complete) = scan.keep(rows);
        Ok(SourceReading {
            protections: rows.iter().flat_map(kubernetes_node_protections).collect(),
            is_complete,
        })
    }

    /// Cloud resources whose cloud lists an address among their endpoints or their properties,
    /// read once by each (`readCloudResources`).
    async fn read_cloud_resources(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        const SELECT: &str = r#"SELECT resource."_id", resource."name", resource."cloudProvider",
                   resource."cloudResourceType", resource."cloudEndpoints", resource."cloudProperties",
                   connection."name" AS "connectionName"
            FROM "CloudResource" resource
            LEFT JOIN "CloudConnection" connection
              ON connection."_id" = resource."cloudConnectionId" AND connection."deletedAt" IS NULL
            WHERE resource."projectId" = $1 AND resource."deletedAt" IS NULL
              AND resource."isArchived" = false"#;
        let pattern = scan.pattern();
        let by_endpoint = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT}
              AND (($2::text IS NULL AND resource."cloudEndpoints" IS NOT NULL)
                OR resource."cloudEndpoints"::text ILIKE $2)
            ORDER BY resource."createdAt", resource."_id"
            LIMIT $3"#
        )))
        .bind(project_id)
        .bind(pattern.as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let by_property = match pattern.as_deref() {
            Some(pattern) => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"{SELECT}
                      AND resource."cloudProperties"::text ILIKE $2
                    ORDER BY resource."createdAt", resource."_id"
                    LIMIT $3"#
                )))
                .bind(project_id)
                .bind(pattern)
                .bind(scan.read_limit())
                .fetch_all(&self.pool)
                .await?
            }
            None => Vec::new(),
        };
        let (by_endpoint, endpoint_complete) = scan.keep(by_endpoint);
        let (by_property, property_complete) = scan.keep(by_property);
        let mut seen: HashSet<String> = HashSet::new();
        let mut protections = Vec::new();
        for row in by_endpoint.iter().chain(by_property.iter()) {
            if !seen.insert(id(row).unwrap_or_default()) {
                continue;
            }
            protections.extend(cloud_resource_protections(row));
        }
        Ok(SourceReading {
            protections,
            is_complete: endpoint_complete && property_complete,
        })
    }

    /// Load balancers, which AWS lists by a DNS name: the addresses each name resolves to now. A
    /// name that exists nowhere protects nothing; one whose lookup failed leaves the reading
    /// incomplete (`readLoadBalancers`).
    async fn read_load_balancers(&self, project_id: Uuid) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT resource."_id", resource."name", resource."cloudProvider",
                      resource."cloudResourceType", resource."cloudEndpoints",
                      connection."name" AS "connectionName"
               FROM "CloudResource" resource
               LEFT JOIN "CloudConnection" connection
                 ON connection."_id" = resource."cloudConnectionId" AND connection."deletedAt" IS NULL
               WHERE resource."projectId" = $1 AND resource."deletedAt" IS NULL
                 AND resource."isArchived" = false AND resource."cloudResourceType" = ANY($2)
               ORDER BY resource."createdAt", resource."_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(LOAD_BALANCER_TYPES.map(str::to_string).to_vec())
        .bind(i64::try_from(LOAD_BALANCERS_RESOLVED_PER_CHECK + 1).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let is_whole = rows.len() <= LOAD_BALANCERS_RESOLVED_PER_CHECK;
        let mut protections = Vec::new();
        let mut is_every_name_resolved = true;
        for batch in rows
            .iter()
            .take(LOAD_BALANCERS_RESOLVED_PER_CHECK)
            .collect::<Vec<_>>()
            .chunks(DNS_NAMES_RESOLVED_AT_ONCE)
        {
            let resolved =
                futures::future::join_all(batch.iter().map(|row| self.resolve_load_balancer(row)))
                    .await;
            for reading in resolved {
                is_every_name_resolved &= reading.is_complete;
                protections.extend(reading.protections);
            }
        }
        Ok(SourceReading {
            protections,
            is_complete: is_every_name_resolved && is_whole,
        })
    }

    /// One load balancer's addresses, from the DNS names it is listed by (an endpoint that is an
    /// address is read as one elsewhere): whole only when every name was looked up.
    async fn resolve_load_balancer(&self, row: &PgRow) -> SourceReading {
        let endpoints: Value = row
            .try_get::<Option<Value>, _>("cloudEndpoints")
            .ok()
            .flatten()
            .unwrap_or(Value::Null);
        let mut addresses: Vec<String> = Vec::new();
        let mut is_complete = true;
        for name in read_cloud_endpoints(&endpoints)
            .into_iter()
            .filter(|endpoint| canonical_address(endpoint).is_none())
        {
            let (found, is_resolved) = self.dns.lookup(&name).await;
            is_complete &= is_resolved;
            addresses.extend(found);
        }
        SourceReading {
            protections: protections_of(
                addresses,
                ProtectedAddressSource::CloudResource,
                &text(row, "name"),
                id(row).as_deref(),
                Some(&resource_type_label(
                    &text(row, "cloudProvider"),
                    &text(row, "cloudResourceType"),
                )),
                Some(&text(row, "connectionName")),
            ),
            is_complete,
        }
    }

    /// Network devices, by the address they are polled at and their Other Addresses; archived
    /// devices protect nothing (`readNetworkDevices`).
    async fn read_network_devices(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        const SELECT: &str = r#"SELECT "_id", "name", "hostname", "otherAddresses"::text AS "otherAddresses"
            FROM "NetworkDevice"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false"#;
        let pattern = scan.pattern();
        let polled = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{SELECT}
              AND (($2::text IS NULL AND "hostname" IS NOT NULL) OR "hostname" ILIKE $2)
            ORDER BY "createdAt", "_id"
            LIMIT $3"#
        )))
        .bind(project_id)
        .bind(pattern.as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let other = match pattern.as_deref() {
            Some(pattern) => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"{SELECT}
                      AND "otherAddresses"::text ILIKE $2
                    ORDER BY "createdAt", "_id"
                    LIMIT $3"#
                )))
                .bind(project_id)
                .bind(pattern)
                .bind(scan.read_limit())
                .fetch_all(&self.pool)
                .await?
            }
            None => Vec::new(),
        };
        let (polled, polled_complete) = scan.keep(polled);
        let (other, other_complete) = scan.keep(other);
        let mut seen: HashSet<String> = HashSet::new();
        let mut protections = Vec::new();
        for row in polled.iter().chain(other.iter()) {
            if !seen.insert(id(row).unwrap_or_default()) {
                continue;
            }
            protections.extend(network_device_protections(row));
        }
        Ok(SourceReading {
            protections,
            is_complete: polled_complete && other_complete,
        })
    }

    /// Its network endpoints' addresses (`readNetworkEndpoints`).
    async fn read_network_endpoints(
        &self,
        project_id: Uuid,
        scan: &SourceScan,
    ) -> Result<SourceReading, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "ipAddress", "hostname" FROM "NetworkEndpoint"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (($2::text IS NULL AND "ipAddress" IS NOT NULL) OR "ipAddress" ILIKE $2)
               ORDER BY "createdAt", "_id"
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(scan.pattern().as_deref())
        .bind(scan.read_limit())
        .fetch_all(&self.pool)
        .await?;
        let (rows, is_complete) = scan.keep(rows);
        Ok(SourceReading {
            protections: rows.iter().flat_map(network_endpoint_protections).collect(),
            is_complete,
        })
    }

    /// The published ranges of the edge in front of the app, when the project connected one
    /// (`readEdges`).
    async fn read_edges(&self, project_id: Uuid) -> Result<SourceReading, sqlx::Error> {
        let mut protections = Vec::new();
        if is_behind_cloudflare(&self.pool, project_id).await? {
            let ranges: Vec<String> = cloudflare_ranges(&self.policy)
                .await
                .into_iter()
                .map(|block| block.text)
                .collect();
            protections.extend(protections_of(
                ranges,
                ProtectedAddressSource::Edge,
                "Cloudflare",
                None,
                None,
                None,
            ));
        }
        Ok(SourceReading {
            protections,
            is_complete: true,
        })
    }

    /// The project's Trusted Proxies, read whole (`readTrustedProxies`).
    async fn read_trusted_proxies(&self, project_id: Uuid) -> Result<SourceReading, sqlx::Error> {
        let listed: Option<String> = sqlx::query_scalar(
            r#"SELECT "securityTrustedProxies" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        let blocks: Vec<String> = to_trusted_proxies(listed.as_deref().unwrap_or_default())
            .blocks
            .into_iter()
            .map(|block| block.text)
            .collect();
        Ok(SourceReading {
            protections: protections_of(
                blocks,
                ProtectedAddressSource::TrustedProxy,
                "",
                None,
                None,
                None,
            ),
            is_complete: true,
        })
    }
}

/// A row's text column, empty for none.
fn text(row: &PgRow, column: &str) -> String {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// A row's id as text.
fn id(row: &PgRow) -> Option<String> {
    row.try_get::<Uuid, _>("_id").ok().map(|id| id.to_string())
}

/// What a source reads of a record's row, whether OneUptime read it in SQL or a reader through
/// the record's permissions (`findBy` with the reader's props).
trait Fields {
    /// A text column, empty for none.
    fn text(&self, column: &str) -> String;
    /// A JSON column, `Null` for none.
    fn json(&self, column: &str) -> Value;
    /// The row's id.
    fn record_id(&self) -> Option<String>;
    /// The name of the cloud account a cloud resource is in.
    fn connection_name(&self) -> String;
}

impl Fields for PgRow {
    fn text(&self, column: &str) -> String {
        text(self, column)
    }

    fn json(&self, column: &str) -> Value {
        self.try_get::<Option<Value>, _>(column)
            .ok()
            .flatten()
            .unwrap_or(Value::Null)
    }

    fn record_id(&self) -> Option<String> {
        id(self)
    }

    fn connection_name(&self) -> String {
        text(self, "connectionName")
    }
}

impl Fields for ou_db_pg::PgRow {
    fn text(&self, column: &str) -> String {
        match self.get(column) {
            Some(Value::String(text)) => text.clone(),
            _ => String::new(),
        }
    }

    fn json(&self, column: &str) -> Value {
        match self.get(column) {
            Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
            Some(value) => value.clone(),
            None => Value::Null,
        }
    }

    fn record_id(&self) -> Option<String> {
        self.get("_id").and_then(ou_db_pg::relation_id::read)
    }

    fn connection_name(&self) -> String {
        self.get("cloudConnection")
            .and_then(|connection| connection.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }
}

/// A probe's addresses: the one it checks in from and those on its own network interfaces, once
/// each (`toOneUptimeProbe`).
fn probe_protections<R: Fields>(row: &R, source: ProtectedAddressSource) -> Vec<AddressProtection> {
    let mut addresses: Vec<String> = Vec::new();
    for address in canonical_address(&row.text("egressIpAddress"))
        .into_iter()
        .chain(crate::security_telemetry_scan::probes::interface_addresses(
            &row.text("interfaceIpAddresses"),
        ))
    {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    protections_of(
        addresses,
        source,
        &row.text("name"),
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// An Address Name's address or range, by its name or else the address (`readAddressNames`).
fn address_name_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let address = row.text("address");
    let named = row.text("name");
    let name = if named.trim().is_empty() {
        address.clone()
    } else {
        named.trim().to_string()
    };
    protections_of(
        [address.as_str()],
        ProtectedAddressSource::AddressName,
        &name,
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A host's addresses, by its name or else its identifier (`readHosts`).
fn host_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let name = Some(row.text("name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| row.text("hostIdentifier"));
    let addresses = row.text("hostIpAddresses");
    protections_of(
        list_entries(&addresses),
        ProtectedAddressSource::Host,
        &name,
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A Kubernetes node's InternalIP and ExternalIP (`readKubernetesNodes`).
fn kubernetes_node_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    protections_of(
        kubernetes_node_addresses(&row.json("status")),
        ProtectedAddressSource::KubernetesNode,
        &row.text("name"),
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A cloud resource's addresses among its endpoints and its properties, with its kind and the
/// account it is in (`readCloudResources`).
fn cloud_resource_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let mut values = read_cloud_endpoints(&row.json("cloudEndpoints"));
    values.extend(flatten_cloud_properties(&row.json("cloudProperties")));
    protections_of(
        values,
        ProtectedAddressSource::CloudResource,
        &row.text("name"),
        row.record_id().as_deref(),
        Some(&resource_type_label(
            &row.text("cloudProvider"),
            &row.text("cloudResourceType"),
        )),
        Some(&row.connection_name()),
    )
}

/// A network device's address it is polled at and its Other Addresses, by its name or else that
/// address (`readNetworkDevices`).
fn network_device_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let hostname = row.text("hostname");
    let others = row.text("otherAddresses");
    let name = Some(row.text("name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| hostname.clone());
    protections_of(
        std::iter::once(hostname.as_str()).chain(list_entries(&others)),
        ProtectedAddressSource::NetworkDevice,
        &name,
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A network endpoint's address, by its host name or else the address (`readNetworkEndpoints`).
fn network_endpoint_protections<R: Fields>(row: &R) -> Vec<AddressProtection> {
    let address = row.text("ipAddress");
    let name = Some(row.text("hostname"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| address.clone());
    protections_of(
        [address.as_str()],
        ProtectedAddressSource::NetworkEndpoint,
        &name,
        row.record_id().as_deref(),
        None,
        None,
    )
}

/// A Kubernetes node's InternalIP and ExternalIP addresses (`kubernetesAddresses`).
fn kubernetes_node_addresses(status: &Value) -> Vec<String> {
    status
        .get("addresses")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| {
            matches!(
                entry.get("type").and_then(Value::as_str),
                Some("InternalIP" | "ExternalIP")
            )
        })
        .filter_map(|entry| entry.get("address").and_then(Value::as_str))
        .filter(|address| !address.is_empty())
        .map(str::to_string)
        .collect()
}

/// A cloud endpoint's host, as Node's `normalizeCloudHost` reads it: without a scheme, a path, a
/// user or a port, and without brackets around an IPv6 address.
pub(crate) fn normalize_cloud_host(value: &str) -> String {
    let mut text = value.trim().to_lowercase();
    if let Some(index) = text.find("://") {
        text = text[index + 3..].to_string();
    }
    for separator in ['/', '?', '#'] {
        if let Some(index) = text.find(separator) {
            text.truncate(index);
        }
    }
    if let Some(index) = text.rfind('@') {
        text = text[index + 1..].to_string();
    }
    if let Some(rest) = text.strip_prefix('[') {
        return match rest.find(']') {
            Some(close) if close > 0 => rest[..close].to_string(),
            _ => String::new(),
        };
    }
    if let Some(colon) = text.find(':') {
        if !text[colon + 1..].contains(':') {
            text.truncate(colon);
        }
    }
    text.trim_end_matches('.').to_string()
}

/// A cloud resource's endpoints (`readCloudEndpoints`): each host once, at most
/// [`CLOUD_ENDPOINTS_MAX`].
pub(crate) fn read_cloud_endpoints(value: &Value) -> Vec<String> {
    let mut endpoints: Vec<String> = Vec::new();
    for entry in value.as_array().into_iter().flatten() {
        if endpoints.len() >= CLOUD_ENDPOINTS_MAX {
            break;
        }
        let text = match entry {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            _ => continue,
        };
        let host = normalize_cloud_host(&text);
        if !host.is_empty() && !endpoints.contains(&host) {
            endpoints.push(host);
        }
    }
    endpoints
}

/// A cloud resource's properties flattened to their values (`flattenCloudProperties`): a list's
/// items joined with ", ", an object's items by their path.
fn flatten_cloud_properties(properties: &Value) -> Vec<String> {
    fn visit(value: &Value, into: &mut Vec<String>) {
        match value {
            Value::Null => {}
            Value::String(text) if text.is_empty() => {}
            Value::Object(map) => {
                for child in map.values() {
                    visit(child, into);
                }
            }
            Value::Array(items) => into.push(
                items
                    .iter()
                    .map(|item| match item {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            Value::String(text) => into.push(text.clone()),
            other => into.push(other.to_string()),
        }
    }
    let mut values = Vec::new();
    if properties.is_object() {
        visit(properties, &mut values);
    }
    values
}

/// A cloud resource type's label (`getCloudResourceTypeLabel`): the catalog's, else the type as
/// its cloud spells it.
pub(crate) fn resource_type_label(provider: &str, resource_type: &str) -> String {
    ou_domain_core::cloud_tags::catalog::type_label(provider, resource_type)
}

// ---------------------------------------------------------------------------------------------
// What the Protected Entities page lists (`listAutomaticProtections`)
// ---------------------------------------------------------------------------------------------

/// The most of a source's addresses the Protected Entities page lists
/// (`PROTECTED_ADDRESSES_LISTED_PER_SOURCE`).
pub const PROTECTED_ADDRESSES_LISTED_PER_SOURCE: usize = 50;

/// The most Google Cloud forwarding rules read to name one that Google's front ends reach
/// (`GOOGLE_LOAD_BALANCERS_NAMED`).
const GOOGLE_LOAD_BALANCERS_NAMED: u32 = 20;

/// The cloud resource type of a Google Cloud forwarding rule, which every Google Cloud load
/// balancer has (`GCP_FORWARDING_RULE_TYPE`).
const GCP_FORWARDING_RULE_TYPE: &str = "compute.googleapis.com/ForwardingRule";

/// The addresses one source protects, as the Protected Entities page lists them
/// (`SecurityProtectedAddressGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedAddressGroup {
    /// Where they come from.
    pub source: ProtectedAddressSource,
    /// At most [`PROTECTED_ADDRESSES_LISTED_PER_SOURCE`] of them.
    pub protections: Vec<AddressProtection>,
    /// More than the page lists.
    pub has_more: bool,
    /// `false` when the source could not be read, or not by this reader: its addresses are
    /// protected all the same, but not listed.
    pub is_read: bool,
}

impl ProtectedAddressGroup {
    /// A source's group from what it read, or one listed as not read.
    fn of(source: ProtectedAddressSource, reading: Result<SourceReading, String>) -> Self {
        match reading {
            Ok(reading) => {
                let has_more = !reading.is_complete
                    || reading.protections.len() > PROTECTED_ADDRESSES_LISTED_PER_SOURCE;
                let mut protections = reading.protections;
                protections.truncate(PROTECTED_ADDRESSES_LISTED_PER_SOURCE);
                Self {
                    source,
                    protections,
                    has_more,
                    is_read: true,
                }
            }
            Err(error) => {
                tracing::warn!(
                    source = source.as_str(),
                    error = %error,
                    "SecurityProtectedAddresses: could not list the project's addresses of a source"
                );
                Self {
                    source,
                    protections: Vec::new(),
                    has_more: false,
                    is_read: false,
                }
            }
        }
    }

    /// The group as the route answers it: `{ source, hasMore, isRead, protections }`, each
    /// protection `{ protectedValue, name?, kind?, where? }`.
    pub fn to_json(&self) -> Value {
        let protections: Vec<Value> = self
            .protections
            .iter()
            .map(|protection| {
                let mut listed = serde_json::Map::new();
                listed.insert(
                    "protectedValue".to_string(),
                    Value::String(protection.protected_value.clone()),
                );
                if !protection.name.is_empty() {
                    listed.insert("name".to_string(), Value::String(protection.name.clone()));
                }
                if let Some(kind) = &protection.kind {
                    listed.insert("kind".to_string(), Value::String(kind.clone()));
                }
                if let Some(location) = &protection.location {
                    listed.insert("where".to_string(), Value::String(location.clone()));
                }
                Value::Object(listed)
            })
            .collect();
        serde_json::json!({
            "source": self.source.as_str(),
            "hasMore": self.has_more,
            "isRead": self.is_read,
            "protections": protections,
        })
    }
}

/// A complete reading of `protections`.
fn whole(protections: Vec<AddressProtection>) -> SourceReading {
    SourceReading {
        protections,
        is_complete: true,
    }
}

/// `{ "_type": "NotNull" }`: a column that holds anything (`QueryHelper.notNull`).
fn not_null() -> Value {
    serde_json::json!({ "_type": "NotNull" })
}

/// One more row of `table` than `limit`, as `props` reads them (`findBy` with the reader's
/// props): the reader's own permissions decide, so a kind of record they may not read is not
/// read, and they are shown no record they may not see.
async fn find_as_reader(
    service: &PgService,
    table: &str,
    query: Value,
    select: &Value,
    limit: u32,
    props: &InteractionProps,
) -> Result<Vec<ou_db_pg::PgRow>, String> {
    let descriptor = ou_db_pg::metadata::find_table(table)
        .ok_or_else(|| format!("{table} is not a table this server knows"))?;
    let (Value::Object(query), Some(select)) = (query, select.as_object()) else {
        return Err(format!("a read of {table} was not asked as Node asks it"));
    };
    service
        .find_by(
            descriptor,
            query,
            Some(select),
            None,
            0,
            limit,
            props,
            false,
        )
        .await
        .map(|found| found.rows)
        .map_err(|error| error.to_string())
}

/// What a source of record lists for the page: the rows `find_as_reader` read, at most
/// [`PROTECTED_ADDRESSES_LISTED_PER_SOURCE`] of them, and whether it read them all.
fn keep_listed(mut rows: Vec<ou_db_pg::PgRow>) -> (Vec<ou_db_pg::PgRow>, bool) {
    let is_complete = rows.len() <= PROTECTED_ADDRESSES_LISTED_PER_SOURCE;
    rows.truncate(PROTECTED_ADDRESSES_LISTED_PER_SOURCE);
    (rows, is_complete)
}

/// One past what the page lists of a source, as a read asks it.
fn listed_read_limit() -> u32 {
    u32::try_from(PROTECTED_ADDRESSES_LISTED_PER_SOURCE + 1).unwrap_or(u32::MAX)
}

impl ProtectedAddresses {
    /// What OneUptime protects of `project_id` by itself, source by source, at most
    /// [`PROTECTED_ADDRESSES_LISTED_PER_SOURCE`] of each, read as `props` reads through
    /// `service` (`listAutomaticProtections`): a kind of record the reader may not read is listed
    /// as not read, never by its records (its addresses are protected all the same). OneUptime's
    /// own probes, the edge in front of the app and the Trusted Proxies are read as OneUptime,
    /// as Node's page reads them. Never fails.
    pub async fn list_automatic_protections(
        &self,
        project_id: Uuid,
        service: &PgService,
        props: &InteractionProps,
    ) -> Vec<ProtectedAddressGroup> {
        let scan = SourceScan {
            contains: None,
            limit: PROTECTED_ADDRESSES_LISTED_PER_SOURCE,
        };
        let project = Value::String(project_id.to_string());
        let mut groups = vec![
            ProtectedAddressGroup::of(
                ProtectedAddressSource::LocalRange,
                Ok(whole(local_range_protections())),
            ),
            ProtectedAddressGroup::of(
                ProtectedAddressSource::OneUptimeCloud,
                Ok(whole(oneuptime_cloud_protections(&self.ip_whitelist))),
            ),
        ];
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::Probe,
            list_project_probes(service, &project, props).await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::GlobalProbe,
            self.read_global_probes(&scan)
                .await
                .map_err(|error| error.to_string()),
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::AddressName,
            list_records(
                service,
                "NetworkAddressName",
                serde_json::json!({ "projectId": project, "address": not_null() }),
                &serde_json::json!({ "_id": true, "name": true, "address": true }),
                props,
                address_name_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::Host,
            list_records(
                service,
                "Host",
                serde_json::json!({
                    "projectId": project,
                    "isArchived": false,
                    "hostIpAddresses": not_null(),
                }),
                &serde_json::json!({
                    "_id": true,
                    "name": true,
                    "hostIdentifier": true,
                    "hostIpAddresses": true,
                }),
                props,
                host_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::KubernetesNode,
            list_records(
                service,
                "KubernetesResource",
                serde_json::json!({ "projectId": project, "kind": "Node", "status": not_null() }),
                &serde_json::json!({ "_id": true, "name": true, "kind": true, "status": true }),
                props,
                kubernetes_node_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::CloudResource,
            list_records(
                service,
                "CloudResource",
                serde_json::json!({
                    "projectId": project,
                    "isArchived": false,
                    "cloudEndpoints": not_null(),
                }),
                &serde_json::json!({
                    "_id": true,
                    "name": true,
                    "cloudProvider": true,
                    "cloudResourceType": true,
                    "cloudEndpoints": true,
                    "cloudProperties": true,
                    "cloudConnection": { "name": true },
                }),
                props,
                cloud_resource_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::NetworkDevice,
            list_records(
                service,
                "NetworkDevice",
                serde_json::json!({
                    "projectId": project,
                    "isArchived": false,
                    "hostname": not_null(),
                }),
                &serde_json::json!({
                    "_id": true,
                    "name": true,
                    "hostname": true,
                    "otherAddresses": true,
                }),
                props,
                network_device_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::NetworkEndpoint,
            list_records(
                service,
                "NetworkEndpoint",
                serde_json::json!({ "projectId": project, "ipAddress": not_null() }),
                &serde_json::json!({ "_id": true, "ipAddress": true, "hostname": true }),
                props,
                network_endpoint_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::Edge,
            self.read_edges(project_id)
                .await
                .map_err(|error| error.to_string()),
        ));
        let (name, location) = google_load_balancer_name(service, &project, props).await;
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::GoogleFrontEnd,
            Ok(whole(protections_of(
                GOOGLE_LOAD_BALANCER_SOURCE_RANGES,
                ProtectedAddressSource::GoogleFrontEnd,
                &name,
                None,
                None,
                Some(&location),
            ))),
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::TrustedProxy,
            self.read_trusted_proxies(project_id)
                .await
                .map_err(|error| error.to_string()),
        ));
        groups
    }
}

/// A source of record's rows as the reader reads them, each turned into its protections by
/// `protections`.
async fn list_records(
    service: &PgService,
    table: &str,
    query: Value,
    select: &Value,
    props: &InteractionProps,
    protections: fn(&ou_db_pg::PgRow) -> Vec<AddressProtection>,
) -> Result<SourceReading, String> {
    let rows = find_as_reader(service, table, query, select, listed_read_limit(), props).await?;
    let (rows, is_complete) = keep_listed(rows);
    Ok(SourceReading {
        protections: rows.iter().flat_map(protections).collect(),
        is_complete,
    })
}

/// The project's own probes as the reader reads them, by the address each checks in from and
/// the addresses on its own network interfaces, each probe once (`readProjectProbes`).
async fn list_project_probes(
    service: &PgService,
    project: &Value,
    props: &InteractionProps,
) -> Result<SourceReading, String> {
    let select = serde_json::json!({
        "_id": true,
        "name": true,
        "egressIpAddress": true,
        "interfaceIpAddresses": true,
    });
    let by_check_in = find_as_reader(
        service,
        "Probe",
        serde_json::json!({ "projectId": project, "egressIpAddress": not_null() }),
        &select,
        listed_read_limit(),
        props,
    )
    .await?;
    let by_interface = find_as_reader(
        service,
        "Probe",
        serde_json::json!({ "projectId": project, "interfaceIpAddresses": not_null() }),
        &select,
        listed_read_limit(),
        props,
    )
    .await?;
    let limit = PROTECTED_ADDRESSES_LISTED_PER_SOURCE;
    let mut seen: HashSet<String> = HashSet::new();
    let mut probes: Vec<Vec<AddressProtection>> = Vec::new();
    for row in by_check_in.iter().chain(by_interface.iter()) {
        let Some(record_id) = row.record_id() else {
            continue;
        };
        if !seen.insert(record_id) {
            continue;
        }
        let protections = probe_protections(row, ProtectedAddressSource::Probe);
        if !protections.is_empty() {
            probes.push(protections);
        }
    }
    let is_complete =
        by_check_in.len() <= limit && by_interface.len() <= limit && probes.len() <= limit;
    Ok(SourceReading {
        protections: probes.into_iter().take(limit).flatten().collect(),
        is_complete,
    })
}

/// One of the project's Google Cloud load balancers that Google's front ends or health checks
/// reach, as the reader reads them: its forwarding rule's name and the cloud account it is in,
/// empty for a project with none the reader can read (`readGoogleLoadBalancerName`). A rule
/// with no load balancing scheme is a Private Service Connect endpoint, which no health check
/// reaches.
async fn google_load_balancer_name(
    service: &PgService,
    project: &Value,
    props: &InteractionProps,
) -> (String, String) {
    let rules = find_as_reader(
        service,
        "CloudResource",
        serde_json::json!({
            "projectId": project,
            "isArchived": false,
            "cloudResourceType": GCP_FORWARDING_RULE_TYPE,
        }),
        &serde_json::json!({
            "_id": true,
            "name": true,
            "cloudProperties": true,
            "cloudConnection": { "name": true },
        }),
        GOOGLE_LOAD_BALANCERS_NAMED,
        props,
    )
    .await;
    let rules = match rules {
        Ok(rules) => rules,
        Err(error) => {
            tracing::debug!(error = %error, "SecurityProtectedAddresses: could not name a Google Cloud load balancer of the project for this reader");
            return (String::new(), String::new());
        }
    };
    for rule in &rules {
        let scheme = rule
            .json("cloudProperties")
            .get("loadBalancingScheme")
            .map(|scheme| match scheme {
                Value::String(text) => text.trim().to_string(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        let name = rule.text("name").trim().to_string();
        if !name.is_empty() && !scheme.is_empty() {
            return (name, rule.connection_name());
        }
    }
    (String::new(), String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(text: &str) -> NetworkAddressBlock {
        parse(text).unwrap_or_else(|| NetworkAddressBlock {
            family: AddressFamily::V4,
            groups: vec![0, 0],
            prefix_length: 0,
            text: String::new(),
        })
    }

    #[test]
    fn an_address_is_read_however_a_record_wrote_it() {
        assert_eq!(
            read_security_address("203.0.113.7").as_deref(),
            Some("203.0.113.7")
        );
        assert_eq!(
            read_security_address(" 203.0.113.7:8443 ").as_deref(),
            Some("203.0.113.7")
        );
        assert_eq!(
            read_security_address("[2001:db8::1]:443").as_deref(),
            Some("2001:db8::1")
        );
        assert_eq!(
            read_security_address("fe80::1%eth0").as_deref(),
            Some("fe80::1")
        );
        assert_eq!(read_security_address("203.0.113.7:99999"), None);
        assert_eq!(read_security_address("web-3.example.com"), None);
    }

    #[test]
    fn a_block_is_described_as_node_describes_it() {
        let host = protections_of(
            ["203.0.113.7"],
            ProtectedAddressSource::Host,
            "web-3",
            Some("1"),
            None,
            None,
        );
        assert_eq!(
            describe_protection("203.0.113.0/24", &host[0]),
            "203.0.113.0/24 holds 203.0.113.7. 203.0.113.7 is the address of host web-3."
        );
        assert_eq!(
            describe_protection("203.0.113.7", &host[0]),
            "203.0.113.7 is the address of host web-3."
        );
        let listed = protections_of(
            ["198.51.100.0/24"],
            ProtectedAddressSource::ProtectedEntity,
            "Office",
            None,
            None,
            None,
        );
        assert_eq!(
            describe_protection("198.51.100.9", &listed[0]),
            "198.51.100.9 is inside 198.51.100.0/24. 198.51.100.0/24 is on your Protected Entities list."
        );
        let local = find_local_range_protection(&block("10.1.2.3"));
        assert!(local.is_some());
        let withheld = host[0].withheld();
        assert_eq!(
            describe_protection("203.0.113.7", &withheld),
            "203.0.113.7 is one of your project's own addresses."
        );
        let balancer = protections_of(
            ["198.51.100.20"],
            ProtectedAddressSource::CloudResource,
            "prod-alb",
            None,
            Some("Application Load Balancer"),
            None,
        );
        assert_eq!(
            describe_protection("198.51.100.20", &balancer[0]),
            "198.51.100.20 is the address of Application Load Balancer prod-alb."
        );
    }

    #[test]
    fn the_ranges_not_on_the_internet_and_google_s_front_ends_are_always_protected() {
        for value in [
            "10.0.0.1",
            "192.168.1.0/24",
            "fd00::5",
            "127.0.0.1",
            "0.0.0.0/0",
        ] {
            assert!(
                find_local_range_protection(&block(value)).is_some(),
                "{value}"
            );
        }
        for value in ["203.0.113.7", "8.8.8.8", "2001:db8::1"] {
            assert!(
                find_local_range_protection(&block(value)).is_none(),
                "{value}"
            );
        }
        let google = google_front_end_protections();
        assert!(find_protection_among(&block("35.191.10.4"), &google).is_some());
        assert!(find_protection_among(&block("130.211.2.0/24"), &google).is_some());
        assert!(find_protection_among(&block("203.0.113.7"), &google).is_none());
        let cloud = oneuptime_cloud_protections("203.0.113.40, 198.51.100.0/28");
        assert_eq!(cloud.len(), 2);
        assert!(find_protection_among(&block("198.51.100.3"), &cloud).is_some());
    }

    #[test]
    fn a_block_narrows_each_read_by_the_text_its_addresses_contain() {
        assert_eq!(
            protected_address_prefilter(&block("35.205.11.0/24")).as_deref(),
            Some("35.205.11.")
        );
        assert_eq!(
            protected_address_prefilter(&block("35.205.11.131")).as_deref(),
            Some("35.205.11.131")
        );
        assert_eq!(protected_address_prefilter(&block("35.0.0.0/7")), None);
        assert_eq!(
            protected_address_prefilter(&block("2001:db8::/32")).as_deref(),
            Some("2001:")
        );
        assert_eq!(
            protected_address_prefilter(&block("::1")).as_deref(),
            Some(":")
        );
    }

    #[test]
    fn cloud_endpoints_and_properties_and_node_addresses_are_read_as_node_reads_them() {
        assert_eq!(
            read_cloud_endpoints(&serde_json::json!([
                "https://prod-alb-1.eu-west-1.elb.amazonaws.com/",
                "203.0.113.20:443",
                "[2001:db8::7]:8443",
                "203.0.113.20"
            ])),
            vec![
                "prod-alb-1.eu-west-1.elb.amazonaws.com".to_string(),
                "203.0.113.20".to_string(),
                "2001:db8::7".to_string()
            ]
        );
        assert_eq!(
            flatten_cloud_properties(&serde_json::json!({
                "networkInterfaces": [{ "accessConfigs": [{ "natIP": "34.1.2.3" }] }],
                "address": "198.51.100.30",
                "empty": "",
            })),
            vec![
                "198.51.100.30".to_string(),
                r#"{"accessConfigs":[{"natIP":"34.1.2.3"}]}"#.to_string()
            ]
        );
        assert_eq!(
            kubernetes_node_addresses(&serde_json::json!({ "addresses": [
                { "type": "InternalIP", "address": "10.0.0.4" },
                { "type": "Hostname", "address": "node-1" },
                { "type": "ExternalIP", "address": "203.0.113.50" }
            ] })),
            vec!["10.0.0.4".to_string(), "203.0.113.50".to_string()]
        );
    }
}
