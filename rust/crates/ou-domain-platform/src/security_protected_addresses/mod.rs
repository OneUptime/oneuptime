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

mod checker;
mod listing;
#[cfg(test)]
mod tests;

pub(crate) use checker::*;
pub(crate) use listing::*;

use crate::security_data_hooks::network_address_block::{
    canonical_address, contains_block, parse, AddressFamily, NetworkAddressBlock,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_http_kit::ssrf::SsrfPolicy;
use parking_lot::Mutex;
use sqlx::postgres::PgRow;
use sqlx::PgPool;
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
pub(super) const CACHED_PROJECTS: usize = 1000;
/// The most rows of a project's own lists read at once (`LIMIT_PER_PROJECT`).
pub(super) const LIMIT_PER_PROJECT: usize = 10_000;
/// The most load balancers whose DNS names a check resolves (`LOAD_BALANCERS_RESOLVED_PER_CHECK`).
pub const LOAD_BALANCERS_RESOLVED_PER_CHECK: usize = 200;
/// How many DNS names are resolved at once (`DNS_NAMES_RESOLVED_AT_ONCE`).
pub(super) const DNS_NAMES_RESOLVED_AT_ONCE: usize = 10;
/// How long a name's addresses are kept (`DnsResolutionCache`'s five minutes).
pub(super) const DNS_SUCCESS_TTL: Duration = Duration::from_secs(5 * 60);
/// How long a name that could not be resolved waits to be asked again
/// (`DNS_FAILURE_RETRY_IN_MS`).
pub(super) const DNS_FAILURE_RETRY: Duration = Duration::from_secs(30);
/// How long one lookup may take (`DEFAULT_DNS_LOOKUP_TIMEOUT_MS`).
pub(super) const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
/// The most names whose answers one server keeps.
pub(super) const DNS_NAMES_KEPT: usize = 10_000;
/// The most endpoints of a cloud resource read (`CLOUD_ENDPOINTS_MAX`).
pub(super) const CLOUD_ENDPOINTS_MAX: usize = 50;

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
    pub(super) const fn sentence(self) -> &'static str {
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
pub(super) const CLOUD_RESOURCE_WITHOUT_ACCOUNT: &str =
    "{{address}} is the address of {{kind}} {{name}}.";
/// Google's front ends with no load balancer of the project's named
/// (`SECURITY_PROTECTED_GOOGLE_FRONT_END_WITHOUT_LOAD_BALANCER`).
pub(super) const GOOGLE_FRONT_END_WITHOUT_LOAD_BALANCER: &str = "{{address}} is where Google Cloud's front ends and health checks connect from, and nobody else does: blocking it would cut off the visitors of a Google Cloud load balancer in front of your app and fail its health checks.";
/// A record's address, said to someone who may not read that kind of record
/// (`SECURITY_PROTECTED_OWN_ADDRESS`).
pub(super) const OWN_ADDRESS: &str = "{{address}} is one of your project's own addresses.";
/// The same, of a domain (`SECURITY_PROTECTED_OWN_DOMAIN`).
pub(super) const OWN_DOMAIN: &str = "{{address}} is one of your project's own domains.";
/// A domain whose block would block a protected name under it
/// (`SECURITY_PROTECTED_DOMAIN_HOLDS`).
pub(super) const DOMAIN_HOLDS: &str = "Blocking {{value}} would also block {{address}}.";
/// A domain or a URL under a protected domain (`SECURITY_PROTECTED_UNDER_DOMAIN`).
pub(super) const UNDER_DOMAIN: &str = "{{value}} is part of {{address}}.";
/// A range that holds a protected address (`SECURITY_PROTECTED_RANGE_HOLDS`).
pub(super) const RANGE_HOLDS: &str = "{{value}} holds {{address}}.";
/// An address inside a protected range (`SECURITY_PROTECTED_INSIDE_RANGE`).
pub(super) const INSIDE_RANGE: &str = "{{value}} is inside {{address}}.";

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
    #[cfg(any(test, feature = "testkit"))]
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

    /// The protection as `props` may be told of it (`asSeenBy`): the record a record source names
    /// left out for a reader who may not read that record. OneUptime and a server admin are told
    /// all.
    pub async fn as_seen_by(&self, service: &PgService, props: &InteractionProps) -> Self {
        if props.is_root || props.is_master_admin {
            return self.clone();
        }
        let Some(table) = self.source.record_table() else {
            return self.clone();
        };
        match self.is_read_by(service, table, props).await {
            Ok(true) => self.clone(),
            Ok(false) | Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => {
                self.withheld()
            }
            Err(error) => {
                tracing::error!("protected addresses: a {table} is not named to its reader, as their read of it failed: {error}");
                self.withheld()
            }
        }
    }

    /// Whether `props` reads the record of `table` that holds it.
    async fn is_read_by(
        &self,
        service: &PgService,
        table: &str,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let Some(table) = find_table(table) else {
            return Ok(false);
        };
        let record = self
            .record_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        match record {
            Some(id) => Ok(!service
                .ids_read_among(table, &[id], props)
                .await?
                .is_empty()),
            // Which record it is, nothing says: named to who reads every one.
            None => service.reads_every_record(table, props),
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
pub(super) fn domain_of(value: &str) -> Option<String> {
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
pub(super) fn is_port(port: &str) -> bool {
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
pub(super) fn protections_of<I, S>(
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
pub(super) fn list_entries(text: &str) -> impl Iterator<Item = &str> {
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
pub(super) struct SourceReading {
    pub(super) protections: Vec<AddressProtection>,
    pub(super) is_complete: bool,
}

/// What a source is asked for (`SourceScan`): the text an address it holds must contain (`None`
/// for every address it holds), and how many rows to read at most.
#[derive(Debug, Clone)]
pub(super) struct SourceScan {
    pub(super) contains: Option<String>,
    pub(super) limit: usize,
}

impl SourceScan {
    /// One row past the limit, to tell a reading that is not whole (`readLimit`).
    pub(super) fn read_limit(&self) -> i64 {
        i64::try_from(self.limit + 1).unwrap_or(i64::MAX)
    }

    /// The `ILIKE` pattern a column's text is held to, or `None` for any text.
    pub(super) fn pattern(&self) -> Option<String> {
        self.contains.as_ref().map(|text| {
            let escaped = text
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            format!("%{escaped}%")
        })
    }

    /// The rows a read keeps, and whether it read them all (`keepRead`).
    pub(super) fn keep(&self, mut rows: Vec<PgRow>) -> (Vec<PgRow>, bool) {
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
pub(super) struct DnsAnswer {
    pub(super) addresses: Vec<String>,
    pub(super) is_resolved: bool,
    pub(super) until: Instant,
}

/// Resolves load balancers' DNS names, keeping each answer five minutes and a failure thirty
/// seconds (`DnsResolutionCache`).
#[derive(Debug, Default)]
pub(super) struct DnsCache {
    pub(super) answers: Mutex<HashMap<String, DnsAnswer>>,
}

impl DnsCache {
    /// The addresses `name` resolves to; not resolved when the lookup failed or timed out. A
    /// name that exists nowhere resolves to none.
    pub(super) async fn lookup(&self, name: &str) -> (Vec<String>, bool) {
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
pub(super) fn is_no_address(error: &std::io::Error) -> bool {
    let text = error.to_string().to_lowercase();
    text.contains("not known")
        || text.contains("no address")
        || text.contains("nodename nor servname")
        || text.contains("name or service not known")
        || text.contains("no data")
}

/// What a project's snapshot was read as, and when.
#[derive(Debug, Clone)]
pub(super) struct CachedSnapshot {
    pub(super) snapshot: ProtectionSnapshot,
    pub(super) read_at: Instant,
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
