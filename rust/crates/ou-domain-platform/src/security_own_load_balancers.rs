//! The project's own load balancers that forward its clients (`OwnLoadBalancers.ts`,
//! `PassOnLoadBalancers.ts`, `AzureApplicationGateways.ts`, `SecurityOwnLoadBalancers.ts`),
//! and the `POST /api/security-trusted-proxies/automatic` wire shape (`AutomaticTrustedProxies.ts`).
//!
//! Only load balancers that append the client address to `X-Forwarded-For` are trusted:
//! - AWS Application Load Balancers (`Type == "application"` or `:loadbalancer/app/`);
//! - AWS Classic Load Balancers whose every listener is HTTP/HTTPS on both sides;
//! - Google Cloud Application Load Balancers (forwarding rules routing to a URL map / HTTP(S) proxy),
//!   plus Google's front ends when brought by one and not withheld by any TCP/SSL proxy or incomplete read;
//! - Google Cloud proxy-only subnets used only by Application Load Balancers;
//! - Azure Application Gateways (attached public IP addresses, plus their own subnets when every
//!   gateway in the subnet has zero TCP/TLS listeners).
//!
//! Load balancers that pass a client's `X-Forwarded-For` header through untouched (AWS NLBs without
//! client IP preservation or dualstack, AWS CLBs with a TCP/SSL listener, GCP proxy NLBs on a
//! proxy-only subnet or Google front ends, Azure Application Gateways with TCP/TLS listeners) are
//! returned as `passOnLoadBalancers`, and their ranges are placed in `untrusted` so they are never
//! trusted even when listed or private.

use async_trait::async_trait;
use ou_db_pg::{InteractionProps, PgRow, PgService};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, read_address_text, NetworkAddressBlock,
    SecurityAddressScope,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Cloud resource type for AWS ELBv2 load balancers (`AWS_ELBV2_LOAD_BALANCER_TYPE`).
pub const AWS_ELBV2_LOAD_BALANCER_TYPE: &str = "AWS::ElasticLoadBalancingV2::LoadBalancer";
/// Cloud resource type for AWS Classic Load Balancers (`AWS_CLASSIC_LOAD_BALANCER_TYPE`).
pub const AWS_CLASSIC_LOAD_BALANCER_TYPE: &str = "AWS::ElasticLoadBalancing::LoadBalancer";
/// Cloud resource type for Google Cloud forwarding rules (`GCP_FORWARDING_RULE_TYPE`).
pub const GCP_FORWARDING_RULE_TYPE: &str = "compute.googleapis.com/ForwardingRule";
/// Cloud resource type for Azure public IP addresses (`AZURE_PUBLIC_IP_ADDRESS_TYPE`).
pub const AZURE_PUBLIC_IP_ADDRESS_TYPE: &str = "Microsoft.Network/publicIPAddresses";
/// Cloud resource type for Azure Application Gateways (`AZURE_APPLICATION_GATEWAY_TYPE`).
pub const AZURE_APPLICATION_GATEWAY_TYPE: &str = "Microsoft.Network/applicationGateways";
/// Cloud resource type for Google Cloud subnetworks (`GCP_SUBNETWORK_TYPE`).
pub const GCP_SUBNETWORK_TYPE: &str = "compute.googleapis.com/Subnetwork";
/// Cloud resource type for Azure subnets (`AZURE_SUBNET_TYPE`).
pub const AZURE_SUBNET_TYPE: &str = "Microsoft.Network/virtualNetworks/subnets";

const GCP_NETWORK_TYPE: &str = "compute.googleapis.com/Network";

/// The cloud resource types read in the main load-balancer query (`OWN_LOAD_BALANCER_RESOURCE_TYPES`).
pub const OWN_LOAD_BALANCER_RESOURCE_TYPES: [&str; 5] = [
    AWS_ELBV2_LOAD_BALANCER_TYPE,
    AWS_CLASSIC_LOAD_BALANCER_TYPE,
    GCP_FORWARDING_RULE_TYPE,
    AZURE_PUBLIC_IP_ADDRESS_TYPE,
    AZURE_APPLICATION_GATEWAY_TYPE,
];

/// Google's front-end proxy ranges (`GOOGLE_FRONT_END_RANGES`, #11047).
pub const GOOGLE_FRONT_END_RANGES: [&str; 3] =
    ["35.191.0.0/16", "130.211.0.0/22", "2600:2d00:1:1::/64"];

/// The most rows one main load-balancer read takes (`OWN_LOAD_BALANCER_ROWS_READ`).
pub const OWN_LOAD_BALANCER_ROWS_READ: usize = 1000;
/// The most Google Cloud proxy-only subnets each of the two searches takes (`OWN_PROXY_ONLY_SUBNET_ROWS_READ`).
pub const OWN_PROXY_ONLY_SUBNET_ROWS_READ: usize = 500;
/// The most Azure Application Gateway subnets one read takes (`OWN_GATEWAY_SUBNET_ROWS_READ`).
pub const OWN_GATEWAY_SUBNET_ROWS_READ: usize = 200;
/// The most AWS load balancer hostnames one read looks up (`OWN_LOAD_BALANCER_NAMES_RESOLVED`).
pub const OWN_LOAD_BALANCER_NAMES_RESOLVED: usize = 200;

const NAMES_RESOLVED_AT_ONCE: usize = 10;
const OWN_LOAD_BALANCERS_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const OWN_LOAD_BALANCER_DNS_SUCCESS_TTL: Duration = Duration::from_secs(5 * 60);
const OWN_LOAD_BALANCER_DNS_FAILURE_RETRY: Duration = Duration::from_secs(30);
const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_CACHED_PROJECTS: usize = 10_000;
const MAX_DNS_CACHE_ENTRIES: usize = 10_000;
const WILDCARD_BATCH_SIZE: usize = 50;

const PROXY_ONLY_SUBNET_SEARCHES: [&str; 2] = ["MANAGED_PROXY", "INTERNAL_HTTPS_LOAD_BALANCER"];
const GCP_REGIONAL_PROXY_ONLY_PURPOSES: [&str; 2] =
    ["REGIONAL_MANAGED_PROXY", "INTERNAL_HTTPS_LOAD_BALANCER"];
const GCP_GLOBAL_PROXY_ONLY_PURPOSE: &str = "GLOBAL_MANAGED_PROXY";

const GCP_APPLICATION_TARGET_TYPES: [&str; 5] = [
    "https_lb_rule",
    "internal_http_lb_rule",
    "compute.googleapis.com/urlmap",
    "compute.googleapis.com/targethttpproxy",
    "compute.googleapis.com/targethttpsproxy",
];
const GCP_APPLICATION_TARGET_COLLECTIONS: [&str; 3] =
    ["/urlmaps/", "/targethttpproxies/", "/targethttpsproxies/"];
const GCP_PASS_ON_TARGET_COLLECTIONS: [&str; 2] = ["/targettcpproxies/", "/targetsslproxies/"];
const GCP_GLOBAL_BACKEND_SERVICES: &str = "/global/backendservices/";

/// Kind of trusted own load balancer (`OwnLoadBalancerKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnLoadBalancerKind {
    /// AWS Application Load Balancer.
    AwsApplicationLoadBalancer,
    /// AWS Classic Load Balancer (HTTP/HTTPS listeners only).
    AwsClassicLoadBalancer,
    /// Google Cloud Application Load Balancer forwarding rule.
    GoogleCloudApplicationLoadBalancer,
    /// Azure Application Gateway public IP.
    AzureApplicationGateway,
    /// Google Cloud proxy-only subnet used exclusively by Application Load Balancers.
    GoogleCloudProxyOnlySubnet,
    /// Azure Application Gateway subnet where every gateway forwards HTTP alone.
    AzureApplicationGatewaySubnet,
}

impl OwnLoadBalancerKind {
    /// Wire value as sent in `AutomaticTrustedProxies` JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AwsApplicationLoadBalancer => "aws-application-load-balancer",
            Self::AwsClassicLoadBalancer => "aws-classic-load-balancer",
            Self::GoogleCloudApplicationLoadBalancer => "google-cloud-application-load-balancer",
            Self::AzureApplicationGateway => "azure-application-gateway",
            Self::GoogleCloudProxyOnlySubnet => "google-cloud-proxy-only-subnet",
            Self::AzureApplicationGatewaySubnet => "azure-application-gateway-subnet",
        }
    }
}

/// Kind of pass-on load balancer (`PassOnLoadBalancerKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOnLoadBalancerKind {
    /// Google Cloud proxy Network Load Balancer.
    GoogleCloudProxyNetworkLoadBalancer,
    /// AWS Network Load Balancer.
    AwsNetworkLoadBalancer,
    /// AWS Classic Load Balancer with a TCP/SSL listener.
    AwsClassicLoadBalancer,
    /// Azure Application Gateway with a TCP/TLS listener.
    AzureApplicationGateway,
}

impl PassOnLoadBalancerKind {
    /// Wire value as sent in `AutomaticTrustedProxies` JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GoogleCloudProxyNetworkLoadBalancer => "google-cloud-proxy-network-load-balancer",
            Self::AwsNetworkLoadBalancer => "aws-network-load-balancer",
            Self::AwsClassicLoadBalancer => "aws-classic-load-balancer",
            Self::AzureApplicationGateway => "azure-application-gateway",
        }
    }
}

/// Reason a load balancer's ranges are never trusted (`PassOnReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOnReason {
    /// Connects from a GCP proxy-only subnet.
    ProxyOnlySubnet,
    /// Connects from Google's front ends.
    GoogleFrontEnds,
    /// AWS NLB target group has client IP preservation off.
    ClientIpNotPreserved,
    /// AWS dualstack NLB.
    Dualstack,
    /// AWS NLB target group client IP preservation unknown.
    ClientIpUnknown,
    /// AWS Classic Load Balancer with a TCP or SSL listener.
    TcpListener,
    /// Azure Application Gateway with a TCP or TLS listener.
    TcpOrTlsListener,
}

impl PassOnReason {
    /// Wire value as sent in `AutomaticTrustedProxies` JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProxyOnlySubnet => "proxy-only-subnet",
            Self::GoogleFrontEnds => "google-front-ends",
            Self::ClientIpNotPreserved => "client-ip-not-preserved",
            Self::Dualstack => "dualstack",
            Self::ClientIpUnknown => "client-ip-unknown",
            Self::TcpListener => "tcp-listener",
            Self::TcpOrTlsListener => "tcp-or-tls-listener",
        }
    }
}

/// How a Google Cloud forwarding rule uses Google's front ends (`GoogleFrontEndUse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleFrontEndUse {
    /// Application Load Balancer: forwards client address in `X-Forwarded-For`.
    Forwards,
    /// TCP/SSL proxy (or unknown target): passes request headers through as sent.
    PassesOn,
}

/// A single cloud resource record as read by the pure load-balancer classifiers (`PassOnRecord`).
#[derive(Debug, Clone, Default)]
pub struct CloudResourceRecord {
    /// Row `_id` (empty if synthetic/unset).
    pub id: String,
    /// `cloudResourceType`.
    pub cloud_resource_type: String,
    /// `providerResourceId`.
    pub provider_resource_id: String,
    /// Resource `name`.
    pub name: String,
    /// `cloudProperties` JSON value.
    pub cloud_properties: Value,
    /// `cloudEndpoints` JSON value.
    pub cloud_endpoints: Value,
    /// `cloudRelationships` JSON value.
    pub cloud_relationships: Value,
    /// Connected cloud account name (`cloudConnection.name`).
    pub where_name: String,
}

impl CloudResourceRecord {
    /// Builds a record from an `ou_db_pg::PgRow` selected from `CloudResource`.
    pub fn from_pg_row(row: &PgRow) -> Self {
        let text = |col: &str| match row.get(col) {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        let json_col = |col: &str| match row.get(col) {
            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
            Some(v) => v.clone(),
            None => Value::Null,
        };
        let id = row
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .unwrap_or_default();
        let where_name = row
            .get("cloudConnection")
            .and_then(|conn| conn.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Self {
            id,
            cloud_resource_type: text("cloudResourceType"),
            provider_resource_id: text("providerResourceId"),
            name: text("name"),
            cloud_properties: json_col("cloudProperties"),
            cloud_endpoints: json_col("cloudEndpoints"),
            cloud_relationships: json_col("cloudRelationships"),
            where_name,
        }
    }
}

/// One trusted own load balancer (`SecurityOwnLoadBalancer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityOwnLoadBalancer {
    /// Load balancer kind.
    pub kind: OwnLoadBalancerKind,
    /// Name shown to the user.
    pub name: String,
    /// Backing `CloudResource` `_id` (empty for derived subnet entries).
    pub record_id: String,
    /// Cloud account connection name.
    pub where_name: String,
    /// Public/private addresses or CIDR ranges.
    pub addresses: Vec<String>,
    /// True for an internet-facing AWS LB whose private ENI addresses could not be read (#11492).
    pub are_private_addresses_unread: bool,
}

impl SecurityOwnLoadBalancer {
    /// Serializes to `AutomaticTrustedLoadBalancer` JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "name": self.name,
            "where": self.where_name,
            "addresses": self.addresses,
            "arePrivateAddressesUnread": self.are_private_addresses_unread,
        })
    }
}

/// Named load balancer entry inside `SecurityGoogleFrontEnds` (`SecurityGoogleFrontEndLoadBalancer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityGoogleFrontEndLoadBalancer {
    /// Load balancer name.
    pub name: String,
    /// Cloud account connection name.
    pub where_name: String,
}

impl SecurityGoogleFrontEndLoadBalancer {
    /// Serializes to JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "where": self.where_name,
        })
    }
}

/// Google's front ends and whether they are trusted (`SecurityGoogleFrontEnds`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityGoogleFrontEnds {
    /// Google's front-end CIDRs (`GOOGLE_FRONT_END_RANGES`).
    pub ranges: Vec<String>,
    /// Application Load Balancers that bring them.
    pub brought_by: Vec<SecurityGoogleFrontEndLoadBalancer>,
    /// TCP/SSL proxy load balancers that withhold them.
    pub withheld_by: Vec<SecurityGoogleFrontEndLoadBalancer>,
    /// True when the forwarding rule query was cut short.
    pub is_withheld_for_incomplete_read: bool,
    /// Trusted only when brought by at least one, withheld by none, and read whole.
    pub is_trusted: bool,
}

impl SecurityGoogleFrontEnds {
    /// Serializes to `AutomaticTrustedGoogleFrontEnds` JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "ranges": self.ranges,
            "broughtBy": self.brought_by.iter().map(SecurityGoogleFrontEndLoadBalancer::to_json).collect::<Vec<_>>(),
            "withheldBy": self.withheld_by.iter().map(SecurityGoogleFrontEndLoadBalancer::to_json).collect::<Vec<_>>(),
            "isWithheldForIncompleteRead": self.is_withheld_for_incomplete_read,
            "isTrusted": self.is_trusted,
        })
    }
}

/// One pass-on load balancer (`PassOnLoadBalancerReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassOnLoadBalancerReading {
    /// Load balancer kind.
    pub kind: PassOnLoadBalancerKind,
    /// Name shown to the user.
    pub name: String,
    /// Cloud account connection name.
    pub where_name: String,
    /// Reasons its ranges are never trusted.
    pub reasons: Vec<PassOnReason>,
    /// AWS NLB target groups without client IP preservation.
    pub target_groups: Vec<String>,
    /// Ranges it connects from (never trusted).
    pub ranges: Vec<String>,
    /// True when some ranges could not be read.
    pub are_ranges_incomplete: bool,
    /// True for an AWS NLB untrusted by its subnets whole because its ENIs were unread (#11495).
    pub are_own_addresses_unread: bool,
}

impl PassOnLoadBalancerReading {
    /// Serializes to `AutomaticPassOnLoadBalancer` JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "name": self.name,
            "where": self.where_name,
            "reasons": self.reasons.iter().map(|r| r.as_str()).collect::<Vec<_>>(),
            "targetGroups": self.target_groups,
            "ranges": self.ranges,
            "areRangesIncomplete": self.are_ranges_incomplete,
            "areOwnAddressesUnread": self.are_own_addresses_unread,
        })
    }
}

/// Full result of reading a project's own load balancers (`SecurityOwnLoadBalancersRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityOwnLoadBalancersRead {
    /// Trusted own load balancers and dedicated subnets.
    pub load_balancers: Vec<SecurityOwnLoadBalancer>,
    /// False if any query was truncated or any DNS resolution failed.
    pub is_complete: bool,
    /// Google front ends if any GCP ALB brings them.
    pub google_front_ends: Option<SecurityGoogleFrontEnds>,
    /// Load balancers that pass client headers through untouched.
    pub pass_on_load_balancers: Vec<PassOnLoadBalancerReading>,
}

/// Address blocks consumed by log/telemetry scans (`SecurityOwnLoadBalancerBlocks`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityOwnLoadBalancerBlocks {
    /// Trusted own load balancer addresses and dedicated subnets.
    pub load_balancers: Vec<NetworkAddressBlock>,
    /// Google front ends (non-empty only while `is_trusted`).
    pub google_front_ends: Vec<NetworkAddressBlock>,
    /// Untrusted pass-on load balancer ranges.
    pub untrusted: Vec<NetworkAddressBlock>,
}

/// DNS lookup outcome (`DnsResolution`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsResolution {
    /// Resolved IP addresses.
    pub addresses: Vec<String>,
    /// False when lookup failed or timed out; true for success or NXDOMAIN/NODATA.
    pub is_resolved: bool,
}

/// Injectable hostname resolver for AWS load balancer DNS names.
#[async_trait]
pub trait OwnLoadBalancerDnsResolver: Send + Sync + std::fmt::Debug {
    /// Resolves `hostname` to IP addresses.
    async fn lookup(&self, hostname: &str) -> DnsResolution;
}

#[derive(Debug, Clone)]
struct CachedDnsEntry {
    resolution: DnsResolution,
    until: Instant,
}

/// Caching DNS resolver matching Node's `DnsResolutionCache` (5m success TTL, 30s failure retry, 2s timeout).
#[derive(Debug, Default)]
pub struct CachingDnsResolver {
    entries: Mutex<HashMap<String, CachedDnsEntry>>,
}

impl CachingDnsResolver {
    /// Clears cached DNS entries (for tests).
    pub fn clear(&self) {
        self.entries.lock().clear();
    }
}

fn is_no_address_error(error: &std::io::Error) -> bool {
    let text = error.to_string().to_lowercase();
    text.contains("not known")
        || text.contains("no address")
        || text.contains("nodename nor servname")
        || text.contains("name or service not known")
        || text.contains("no such host")
}

#[async_trait]
impl OwnLoadBalancerDnsResolver for CachingDnsResolver {
    async fn lookup(&self, hostname: &str) -> DnsResolution {
        let key = hostname.trim().trim_end_matches('.').to_lowercase();
        if key.is_empty() {
            return DnsResolution {
                addresses: Vec::new(),
                is_resolved: true,
            };
        }
        if let Some(entry) = self.entries.lock().get(&key) {
            if Instant::now() < entry.until {
                return entry.resolution.clone();
            }
        }
        let looked_up = tokio::time::timeout(
            DNS_LOOKUP_TIMEOUT,
            tokio::net::lookup_host(format!("{key}:443")),
        )
        .await;
        let resolution = match looked_up {
            Ok(Ok(found)) => {
                let mut addresses: Vec<String> = Vec::new();
                for addr in found {
                    let ip = addr.ip().to_string();
                    if !addresses.contains(&ip) {
                        addresses.push(ip);
                    }
                }
                DnsResolution {
                    addresses,
                    is_resolved: true,
                }
            }
            Ok(Err(error)) if is_no_address_error(&error) => DnsResolution {
                addresses: Vec::new(),
                is_resolved: true,
            },
            Ok(Err(_)) | Err(_) => DnsResolution {
                addresses: Vec::new(),
                is_resolved: false,
            },
        };
        let ttl = if resolution.is_resolved {
            OWN_LOAD_BALANCER_DNS_SUCCESS_TTL
        } else {
            OWN_LOAD_BALANCER_DNS_FAILURE_RETRY
        };
        let mut entries = self.entries.lock();
        if entries.len() >= MAX_DNS_CACHE_ENTRIES {
            entries.retain(|_, entry| Instant::now() < entry.until);
            if entries.len() >= MAX_DNS_CACHE_ENTRIES {
                entries.clear();
            }
        }
        entries.insert(
            key,
            CachedDnsEntry {
                resolution: resolution.clone(),
                until: Instant::now() + ttl,
            },
        );
        resolution
    }
}

static DEFAULT_DNS: LazyLock<Arc<CachingDnsResolver>> =
    LazyLock::new(|| Arc::new(CachingDnsResolver::default()));
static TRUSTED_CACHE: LazyLock<Mutex<HashMap<Uuid, (Instant, SecurityOwnLoadBalancerBlocks)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Clears both the per-project trusted load-balancer cache and the default DNS cache.
#[cfg(any(test, feature = "testkit"))]
pub fn clear_cache() {
    TRUSTED_CACHE.lock().clear();
    DEFAULT_DNS.clear();
}

// ---------------------------------------------------------------------------
// Pure parsers (CloudInventory, CloudMonitoredResource, OwnLoadBalancers,
// PassOnLoadBalancers, AzureApplicationGateways)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct CloudRelationship {
    kind: String,
    target: String,
    target_type: String,
}

fn read_cloud_relationships(value: &Value) -> Vec<CloudRelationship> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let kind = read_text(obj.get("kind"));
        let target = read_text(obj.get("target"));
        if target.is_empty()
            || !matches!(
                kind.as_str(),
                "runs-in"
                    | "part-of"
                    | "routes-to"
                    | "protected-by"
                    | "attached-to"
                    | "dead-letters-to"
            )
        {
            continue;
        }
        out.push(CloudRelationship {
            kind,
            target,
            target_type: read_text(obj.get("targetType")),
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedAzureResourceId {
    resource_type: String,
    name: String,
}

fn parse_azure_resource_id(resource_id: &str) -> Option<ParsedAzureResourceId> {
    let segments: Vec<&str> = resource_id
        .trim()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if segments.len() < 2
        || !segments[0].eq_ignore_ascii_case("subscriptions")
        || segments[1].is_empty()
    {
        return None;
    }
    let mut providers_index: Option<usize> = None;
    for (idx, seg) in segments.iter().enumerate().skip(2) {
        if seg.eq_ignore_ascii_case("providers") {
            providers_index = Some(idx);
        }
    }
    let providers_index = providers_index?;
    let namespace = segments.get(providers_index + 1).copied().unwrap_or("");
    let type_and_names = segments.get(providers_index + 2..)?;
    if namespace.is_empty() || type_and_names.len() < 2 || !type_and_names.len().is_multiple_of(2) {
        return None;
    }
    let mut types = Vec::with_capacity(type_and_names.len() / 2);
    let mut names = Vec::with_capacity(type_and_names.len() / 2);
    for pair in type_and_names.as_chunks::<2>().0 {
        types.push(pair[0]);
        names.push(pair[1]);
    }
    Some(ParsedAzureResourceId {
        resource_type: format!("{namespace}/{}", types.join("/")),
        name: names.join("/"),
    })
}

fn is_type(record: &CloudResourceRecord, expected: &str) -> bool {
    record
        .cloud_resource_type
        .trim()
        .eq_ignore_ascii_case(expected)
}

fn read_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    }
}

fn read_texts(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![trimmed.to_string()]
            }
        }
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| read_text(Some(item)))
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn prop<'a>(record: &'a CloudResourceRecord, key: &str) -> Option<&'a Value> {
    record.cloud_properties.as_object()?.get(key)
}

fn keep_connectable(values: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    for raw in values {
        let address = read_address_text(raw);
        if address.is_empty() {
            continue;
        }
        let Some(canonical) = canonical_address(&address) else {
            continue;
        };
        let Some(scope) = get_security_address_scope(&address) else {
            continue;
        };
        if !matches!(
            scope,
            SecurityAddressScope::Public | SecurityAddressScope::Private
        ) || !seen.insert(canonical)
        {
            continue;
        }
        kept.push(address);
    }
    kept
}

fn keep_ranges(values: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    for raw in values {
        if let Some(block) = NetworkAddressBlock::parse(raw) {
            if seen.insert(block.text.clone()) {
                kept.push(block.text);
            }
        }
    }
    kept
}

fn split_endpoints(value: &Value) -> (Vec<String>, Vec<String>) {
    let mut addresses = Vec::new();
    let mut host_names = Vec::new();
    for endpoint in crate::security_protected_addresses::read_cloud_endpoints(value) {
        if !read_address_text(&endpoint).is_empty() {
            addresses.push(endpoint);
        } else {
            host_names.push(endpoint);
        }
    }
    (addresses, host_names)
}

fn read_aws_interface_addresses(record: &CloudResourceRecord) -> (Vec<String>, bool) {
    let is_internal = read_text(prop(record, "Scheme")).eq_ignore_ascii_case("internal");
    let addresses = read_texts(prop(record, "InterfaceAddresses"));
    let is_read = prop(record, "InterfacesRead")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (addresses, !is_read && !is_internal)
}

/// Whether `record` is an AWS Application Load Balancer (`isAwsApplicationLoadBalancer`).
pub fn is_aws_application_load_balancer(record: &CloudResourceRecord) -> bool {
    if !is_type(record, AWS_ELBV2_LOAD_BALANCER_TYPE) {
        return false;
    }
    let lb_type = read_text(prop(record, "Type")).to_lowercase();
    if !lb_type.is_empty() {
        return lb_type == "application";
    }
    record
        .provider_resource_id
        .to_lowercase()
        .contains(":loadbalancer/app/")
}

/// Whether `record` is an AWS Classic Load Balancer whose every listener speaks HTTP/HTTPS (`isAwsHttpClassicLoadBalancer`).
pub fn is_aws_http_classic_load_balancer(record: &CloudResourceRecord) -> bool {
    if !is_type(record, AWS_CLASSIC_LOAD_BALANCER_TYPE) {
        return false;
    }
    let Some(listeners) = prop(record, "Listeners").and_then(Value::as_array) else {
        return false;
    };
    if listeners.is_empty() {
        return false;
    }
    listeners.iter().all(|listener| {
        let text = read_text(Some(listener));
        if text.is_empty() {
            return false;
        }
        text.split("->").all(|side| {
            let protocol = side
                .split(':')
                .next()
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            protocol == "http" || protocol == "https"
        })
    })
}

/// Whether `record` is a GCP Application Load Balancer forwarding rule (`isGoogleCloudApplicationForwardingRule`).
pub fn is_google_cloud_application_forwarding_rule(record: &CloudResourceRecord) -> bool {
    if !is_type(record, GCP_FORWARDING_RULE_TYPE) {
        return false;
    }
    read_cloud_relationships(&record.cloud_relationships)
        .into_iter()
        .any(|rel| {
            if rel.kind != "routes-to" {
                return false;
            }
            let target_type = rel.target_type.to_lowercase();
            if !target_type.is_empty() {
                return GCP_APPLICATION_TARGET_TYPES.contains(&target_type.as_str());
            }
            let target = rel.target.to_lowercase();
            GCP_APPLICATION_TARGET_COLLECTIONS
                .iter()
                .any(|collection| target.contains(collection))
        })
}

fn is_global_forwarding_rule(record: &CloudResourceRecord) -> bool {
    record
        .provider_resource_id
        .to_lowercase()
        .contains("/global/forwardingrules/")
}

fn routes_on(record: &CloudResourceRecord) -> bool {
    read_cloud_relationships(&record.cloud_relationships)
        .into_iter()
        .any(|rel| {
            if rel.kind != "routes-to" {
                return false;
            }
            let target = rel.target.to_lowercase();
            target.contains(GCP_GLOBAL_BACKEND_SERVICES)
                || GCP_PASS_ON_TARGET_COLLECTIONS
                    .iter()
                    .any(|collection| target.contains(collection))
        })
}

/// How a GCP forwarding rule uses Google's front ends (`readGoogleFrontEndUse`).
pub fn read_google_front_end_use(record: &CloudResourceRecord) -> Option<GoogleFrontEndUse> {
    if !is_type(record, GCP_FORWARDING_RULE_TYPE) {
        return None;
    }
    let scheme = read_text(prop(record, "loadBalancingScheme")).to_uppercase();
    let is_global = is_global_forwarding_rule(record);
    if scheme != "EXTERNAL" && !(scheme == "EXTERNAL_MANAGED" && is_global) {
        return None;
    }
    if is_google_cloud_application_forwarding_rule(record) {
        return Some(GoogleFrontEndUse::Forwards);
    }
    if routes_on(record) || is_global {
        return Some(GoogleFrontEndUse::PassesOn);
    }
    None
}

/// Google's front ends from a project's forwarding rules (`readGoogleFrontEnds`).
pub fn read_google_front_ends(
    rows: &[CloudResourceRecord],
    is_cut: bool,
) -> Option<SecurityGoogleFrontEnds> {
    let mut brought_by = Vec::new();
    let mut withheld_by = Vec::new();
    for row in rows {
        let Some(use_kind) = read_google_front_end_use(row) else {
            continue;
        };
        let named = SecurityGoogleFrontEndLoadBalancer {
            name: row.name.trim().to_string(),
            where_name: row.where_name.clone(),
        };
        match use_kind {
            GoogleFrontEndUse::Forwards => brought_by.push(named),
            GoogleFrontEndUse::PassesOn => withheld_by.push(named),
        }
    }
    if brought_by.is_empty() {
        return None;
    }
    let is_trusted = withheld_by.is_empty() && !is_cut;
    Some(SecurityGoogleFrontEnds {
        ranges: GOOGLE_FRONT_END_RANGES
            .iter()
            .map(|r| (*r).to_string())
            .collect(),
        brought_by,
        withheld_by,
        is_withheld_for_incomplete_read: is_cut,
        is_trusted,
    })
}

fn get_azure_application_gateway_of(record: &CloudResourceRecord) -> Option<ParsedAzureResourceId> {
    if !is_type(record, AZURE_PUBLIC_IP_ADDRESS_TYPE) {
        return None;
    }
    for rel in read_cloud_relationships(&record.cloud_relationships) {
        if rel.kind != "attached-to" {
            continue;
        }
        if let Some(parsed) = parse_azure_resource_id(&rel.target) {
            if parsed
                .resource_type
                .eq_ignore_ascii_case(AZURE_APPLICATION_GATEWAY_TYPE)
            {
                return Some(parsed);
            }
        }
    }
    None
}

fn get_azure_application_gateway_id_of(record: &CloudResourceRecord) -> String {
    if !is_type(record, AZURE_PUBLIC_IP_ADDRESS_TYPE) {
        return String::new();
    }
    for rel in read_cloud_relationships(&record.cloud_relationships) {
        if rel.kind != "attached-to" {
            continue;
        }
        if let Some(parsed) = parse_azure_resource_id(&rel.target) {
            if parsed
                .resource_type
                .eq_ignore_ascii_case(AZURE_APPLICATION_GATEWAY_TYPE)
            {
                return rel.target.trim().to_lowercase();
            }
        }
    }
    String::new()
}

struct OwnLoadBalancerReading {
    kind: OwnLoadBalancerKind,
    name: String,
    addresses: Vec<String>,
    host_names: Vec<String>,
    are_private_addresses_unread: bool,
}

fn read_own_load_balancer(record: &CloudResourceRecord) -> Option<OwnLoadBalancerReading> {
    let name = record.name.trim().to_string();
    if is_aws_application_load_balancer(record) || is_aws_http_classic_load_balancer(record) {
        let (ep_addresses, host_names) = split_endpoints(&record.cloud_endpoints);
        let (own_addresses, is_unread) = read_aws_interface_addresses(record);
        let mut combined = ep_addresses;
        combined.extend(own_addresses);
        let addresses = keep_connectable(&combined);
        if addresses.is_empty() && host_names.is_empty() {
            return None;
        }
        return Some(OwnLoadBalancerReading {
            kind: if is_aws_application_load_balancer(record) {
                OwnLoadBalancerKind::AwsApplicationLoadBalancer
            } else {
                OwnLoadBalancerKind::AwsClassicLoadBalancer
            },
            name,
            addresses,
            host_names,
            are_private_addresses_unread: is_unread,
        });
    }

    if is_google_cloud_application_forwarding_rule(record) {
        let (ep_addresses, _) = split_endpoints(&record.cloud_endpoints);
        let mut combined = vec![read_text(prop(record, "IPAddress"))];
        combined.extend(ep_addresses);
        let addresses = keep_connectable(&combined);
        if addresses.is_empty() {
            return None;
        }
        return Some(OwnLoadBalancerReading {
            kind: OwnLoadBalancerKind::GoogleCloudApplicationLoadBalancer,
            name,
            addresses,
            host_names: Vec::new(),
            are_private_addresses_unread: false,
        });
    }

    if let Some(gateway) = get_azure_application_gateway_of(record) {
        let (ep_addresses, _) = split_endpoints(&record.cloud_endpoints);
        let addresses = keep_connectable(&ep_addresses);
        if addresses.is_empty() {
            return None;
        }
        let gw_name = if gateway.name.is_empty() {
            name
        } else {
            gateway.name
        };
        return Some(OwnLoadBalancerReading {
            kind: OwnLoadBalancerKind::AzureApplicationGateway,
            name: gw_name,
            addresses,
            host_names: Vec::new(),
            are_private_addresses_unread: false,
        });
    }

    None
}

// ---- PassOnLoadBalancers (AWS + GCP) --------------------------------------

fn is_aws_network_load_balancer(record: &CloudResourceRecord) -> bool {
    if !is_type(record, AWS_ELBV2_LOAD_BALANCER_TYPE) {
        return false;
    }
    let lb_type = read_text(prop(record, "Type")).to_lowercase();
    if !lb_type.is_empty() {
        return lb_type == "network";
    }
    record
        .provider_resource_id
        .to_lowercase()
        .contains(":loadbalancer/net/")
}

fn read_aws_subnet_ranges(record: &CloudResourceRecord) -> (Vec<String>, bool) {
    let ranges = keep_ranges(&read_texts(prop(record, "SubnetCidrBlocks")));
    let unread = read_texts(prop(record, "UnreadSubnets"));
    let incomplete = ranges.is_empty() || !unread.is_empty();
    (ranges, incomplete)
}

fn read_aws_own_addresses(record: &CloudResourceRecord) -> Option<Vec<String>> {
    if prop(record, "InterfacesRead").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let addresses = keep_ranges(&read_texts(prop(record, "InterfaceAddresses")));
    let covered: HashSet<String> = read_texts(prop(record, "InterfaceSubnets"))
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    let every_subnet_covered = read_texts(prop(record, "Subnets"))
        .into_iter()
        .all(|subnet| covered.contains(&subnet.to_lowercase()));
    if !addresses.is_empty() && every_subnet_covered {
        Some(addresses)
    } else {
        None
    }
}

/// Classifies an AWS NLB or non-HTTP Classic LB as a pass-on load balancer (`readAwsPassOnLoadBalancer`).
pub fn read_aws_pass_on_load_balancer(
    record: &CloudResourceRecord,
) -> Option<PassOnLoadBalancerReading> {
    let name = record.name.trim().to_string();
    let where_name = record.where_name.trim().to_string();
    if is_aws_network_load_balancer(record) {
        let mut reasons = Vec::new();
        let preservation = read_text(prop(record, "ClientIpPreservation"));
        let target_groups = read_texts(prop(record, "TargetGroupsWithoutClientIp"));
        if preservation == "Off" {
            reasons.push(PassOnReason::ClientIpNotPreserved);
        } else if preservation != "On" {
            reasons.push(PassOnReason::ClientIpUnknown);
        }
        if read_text(prop(record, "IpAddressType"))
            .to_lowercase()
            .starts_with("dualstack")
        {
            reasons.push(PassOnReason::Dualstack);
        }
        if reasons.is_empty() {
            return None;
        }
        if let Some(own) = read_aws_own_addresses(record) {
            return Some(PassOnLoadBalancerReading {
                kind: PassOnLoadBalancerKind::AwsNetworkLoadBalancer,
                name,
                where_name,
                reasons,
                target_groups,
                ranges: own,
                are_ranges_incomplete: false,
                are_own_addresses_unread: false,
            });
        }
        let (ranges, are_ranges_incomplete) = read_aws_subnet_ranges(record);
        return Some(PassOnLoadBalancerReading {
            kind: PassOnLoadBalancerKind::AwsNetworkLoadBalancer,
            name,
            where_name,
            reasons,
            target_groups,
            ranges,
            are_ranges_incomplete,
            are_own_addresses_unread: true,
        });
    }

    if is_type(record, AWS_CLASSIC_LOAD_BALANCER_TYPE) && !is_aws_http_classic_load_balancer(record)
    {
        let (ranges, are_ranges_incomplete) = read_aws_subnet_ranges(record);
        return Some(PassOnLoadBalancerReading {
            kind: PassOnLoadBalancerKind::AwsClassicLoadBalancer,
            name,
            where_name,
            reasons: vec![PassOnReason::TcpListener],
            target_groups: Vec::new(),
            ranges,
            are_ranges_incomplete,
            are_own_addresses_unread: false,
        });
    }

    None
}

fn region_of(record: &CloudResourceRecord) -> String {
    let id = record.provider_resource_id.to_lowercase();
    let marker = "/regions/";
    let Some(idx) = id.find(marker) else {
        return String::new();
    };
    let rest = &id[idx + marker.len()..];
    match rest.find('/') {
        Some(slash) => rest[..slash].to_string(),
        None => rest.to_string(),
    }
}

fn network_of(record: &CloudResourceRecord) -> String {
    read_cloud_relationships(&record.cloud_relationships)
        .into_iter()
        .find(|rel| {
            rel.kind == "runs-in"
                && (rel.target_type == GCP_NETWORK_TYPE
                    || rel.target.to_lowercase().contains("/global/networks/"))
        })
        .map(|rel| rel.target.trim().to_lowercase())
        .unwrap_or_default()
}

struct GoogleProxyOnlySubnet {
    name: String,
    where_name: String,
    region: String,
    network: String,
    is_global: bool,
    ranges: Vec<String>,
}

fn read_google_proxy_only_subnet(record: &CloudResourceRecord) -> Option<GoogleProxyOnlySubnet> {
    if !is_type(record, GCP_SUBNETWORK_TYPE) {
        return None;
    }
    let purpose = read_text(prop(record, "purpose")).to_uppercase();
    let is_global = purpose == GCP_GLOBAL_PROXY_ONLY_PURPOSE;
    if !is_global && !GCP_REGIONAL_PROXY_ONLY_PURPOSES.contains(&purpose.as_str()) {
        return None;
    }
    let ranges = keep_ranges(&[
        read_text(prop(record, "ipCidrRange")),
        read_text(prop(record, "ipv6CidrRange")),
        read_text(prop(record, "internalIpv6Prefix")),
    ]);
    Some(GoogleProxyOnlySubnet {
        name: record.name.trim().to_string(),
        where_name: record.where_name.trim().to_string(),
        region: region_of(record),
        network: network_of(record),
        is_global,
        ranges,
    })
}

struct GoogleManagedProxyRule {
    name: String,
    where_name: String,
    region: String,
    network: String,
    is_global: bool,
    passes_on: bool,
}

fn read_google_managed_proxy_rule(record: &CloudResourceRecord) -> Option<GoogleManagedProxyRule> {
    if !is_type(record, GCP_FORWARDING_RULE_TYPE) {
        return None;
    }
    let scheme = read_text(prop(record, "loadBalancingScheme")).to_uppercase();
    let is_global = is_global_forwarding_rule(record);
    if scheme != "INTERNAL_MANAGED" && !(scheme == "EXTERNAL_MANAGED" && !is_global) {
        return None;
    }
    Some(GoogleManagedProxyRule {
        name: record.name.trim().to_string(),
        where_name: record.where_name.trim().to_string(),
        region: if is_global {
            String::new()
        } else {
            region_of(record)
        },
        network: network_of(record),
        is_global,
        passes_on: !is_google_cloud_application_forwarding_rule(record),
    })
}

fn does_rule_use_proxy_only_subnet(
    rule: &GoogleManagedProxyRule,
    subnet: &GoogleProxyOnlySubnet,
) -> bool {
    if rule.is_global != subnet.is_global {
        return false;
    }
    if !rule.is_global
        && !rule.region.is_empty()
        && !subnet.region.is_empty()
        && rule.region != subnet.region
    {
        return false;
    }
    !(!rule.network.is_empty() && !subnet.network.is_empty() && rule.network != subnet.network)
}

struct GoogleProxyOnlySubnetUse {
    subnet: GoogleProxyOnlySubnet,
    passed_on_by: Vec<String>,
    forwarded_by: Vec<String>,
}

struct GoogleProxyOnlyReading {
    uses: Vec<GoogleProxyOnlySubnetUse>,
    pass_on: Vec<PassOnLoadBalancerReading>,
}

fn read_google_proxy_only_subnet_uses(records: &[CloudResourceRecord]) -> GoogleProxyOnlyReading {
    let mut subnets = Vec::new();
    let mut rules = Vec::new();
    for record in records {
        if let Some(subnet) = read_google_proxy_only_subnet(record) {
            subnets.push(subnet);
            continue;
        }
        if let Some(rule) = read_google_managed_proxy_rule(record) {
            rules.push(rule);
        }
    }
    let mut uses = Vec::new();
    let mut pass_on = Vec::new();
    for rule in &rules {
        if !rule.passes_on {
            continue;
        }
        let raw_ranges: Vec<String> = subnets
            .iter()
            .filter(|subnet| does_rule_use_proxy_only_subnet(rule, subnet))
            .flat_map(|subnet| subnet.ranges.iter().cloned())
            .collect();
        let ranges = keep_ranges(&raw_ranges);
        pass_on.push(PassOnLoadBalancerReading {
            kind: PassOnLoadBalancerKind::GoogleCloudProxyNetworkLoadBalancer,
            name: rule.name.clone(),
            where_name: rule.where_name.clone(),
            reasons: vec![PassOnReason::ProxyOnlySubnet],
            target_groups: Vec::new(),
            are_ranges_incomplete: ranges.is_empty(),
            ranges,
            are_own_addresses_unread: false,
        });
    }
    for subnet in subnets {
        let using: Vec<&GoogleManagedProxyRule> = rules
            .iter()
            .filter(|rule| does_rule_use_proxy_only_subnet(rule, &subnet))
            .collect();
        if using.is_empty() {
            continue;
        }
        let passed_on_by = using
            .iter()
            .filter(|r| r.passes_on)
            .map(|r| r.name.clone())
            .collect();
        let forwarded_by = using
            .iter()
            .filter(|r| !r.passes_on)
            .map(|r| r.name.clone())
            .collect();
        uses.push(GoogleProxyOnlySubnetUse {
            subnet,
            passed_on_by,
            forwarded_by,
        });
    }
    GoogleProxyOnlyReading { uses, pass_on }
}

fn read_google_front_end_pass_on_load_balancer(
    record: &CloudResourceRecord,
) -> Option<PassOnLoadBalancerReading> {
    if read_google_front_end_use(record) != Some(GoogleFrontEndUse::PassesOn) {
        return None;
    }
    Some(PassOnLoadBalancerReading {
        kind: PassOnLoadBalancerKind::GoogleCloudProxyNetworkLoadBalancer,
        name: record.name.trim().to_string(),
        where_name: record.where_name.trim().to_string(),
        reasons: vec![PassOnReason::GoogleFrontEnds],
        target_groups: Vec::new(),
        ranges: GOOGLE_FRONT_END_RANGES
            .iter()
            .map(|r| (*r).to_string())
            .collect(),
        are_ranges_incomplete: false,
        are_own_addresses_unread: false,
    })
}

// ---- AzureApplicationGateways ---------------------------------------------

struct AzureApplicationGateway {
    name: String,
    where_name: String,
    id: String,
    subnet_ids: Vec<String>,
    layer4_listeners: Option<f64>,
}

fn read_azure_application_gateway(record: &CloudResourceRecord) -> Option<AzureApplicationGateway> {
    if !is_type(record, AZURE_APPLICATION_GATEWAY_TYPE) {
        return None;
    }
    let layer4_listeners = prop(record, "layer4ListenerCount")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v.max(0.0));
    let mut subnet_ids = Vec::new();
    for rel in read_cloud_relationships(&record.cloud_relationships) {
        let target = rel.target.trim().to_lowercase();
        if rel.kind == "runs-in"
            && (rel.target_type.eq_ignore_ascii_case(AZURE_SUBNET_TYPE)
                || target.contains("/subnets/"))
            && !subnet_ids.contains(&target)
        {
            subnet_ids.push(target);
        }
    }
    Some(AzureApplicationGateway {
        name: record.name.trim().to_string(),
        where_name: record.where_name.trim().to_string(),
        id: record.provider_resource_id.trim().to_lowercase(),
        subnet_ids,
        layer4_listeners,
    })
}

struct AzureSubnet {
    id: String,
    ranges: Vec<String>,
}

fn read_azure_subnet(record: &CloudResourceRecord) -> Option<AzureSubnet> {
    if !is_type(record, AZURE_SUBNET_TYPE) {
        return None;
    }
    let mut raw = vec![read_text(prop(record, "addressPrefix"))];
    raw.extend(read_texts(prop(record, "addressPrefixes")));
    Some(AzureSubnet {
        id: record.provider_resource_id.trim().to_lowercase(),
        ranges: keep_ranges(&raw),
    })
}

struct AzureGatewayOwnSubnet {
    gateway: String,
    where_name: String,
    ranges: Vec<String>,
}

struct AzureApplicationGatewayReading {
    own_subnets: Vec<AzureGatewayOwnSubnet>,
    pass_on: Vec<PassOnLoadBalancerReading>,
    passing_on_gateway_ids: HashSet<String>,
}

fn read_azure_application_gateways(
    records: &[CloudResourceRecord],
) -> AzureApplicationGatewayReading {
    let mut gateways = Vec::new();
    let mut subnets: HashMap<String, AzureSubnet> = HashMap::new();
    let mut public_addresses: HashMap<String, Vec<String>> = HashMap::new();

    for record in records {
        if let Some(gateway) = read_azure_application_gateway(record) {
            gateways.push(gateway);
            continue;
        }
        if let Some(subnet) = read_azure_subnet(record) {
            subnets.insert(subnet.id.clone(), subnet);
            continue;
        }
        let gw_id = get_azure_application_gateway_id_of(record);
        if !gw_id.is_empty() {
            let endpoints =
                crate::security_protected_addresses::read_cloud_endpoints(&record.cloud_endpoints);
            public_addresses.entry(gw_id).or_default().extend(endpoints);
        }
    }

    let passes_on = |gw: &AzureApplicationGateway| gw.layer4_listeners.is_some_and(|n| n > 0.0);

    let mut own_subnets = Vec::new();
    for gateway in &gateways {
        for subnet_id in &gateway.subnet_ids {
            let Some(subnet) = subnets.get(subnet_id) else {
                continue;
            };
            if subnet.ranges.is_empty() {
                continue;
            }
            let is_theirs = gateways
                .iter()
                .filter(|other| other.subnet_ids.contains(subnet_id))
                .all(|other| other.layer4_listeners == Some(0.0));
            if is_theirs {
                own_subnets.push(AzureGatewayOwnSubnet {
                    gateway: gateway.name.clone(),
                    where_name: gateway.where_name.clone(),
                    ranges: subnet.ranges.clone(),
                });
            }
        }
    }

    let mut pass_on = Vec::new();
    let mut passing_on_gateway_ids = HashSet::new();
    for gateway in &gateways {
        if !passes_on(gateway) {
            continue;
        }
        passing_on_gateway_ids.insert(gateway.id.clone());
        let read_subnets: Vec<&AzureSubnet> = gateway
            .subnet_ids
            .iter()
            .filter_map(|sid| subnets.get(sid))
            .filter(|s| !s.ranges.is_empty())
            .collect();
        let mut raw_ranges: Vec<String> = read_subnets
            .iter()
            .flat_map(|s| s.ranges.iter().cloned())
            .collect();
        if let Some(addrs) = public_addresses.get(&gateway.id) {
            raw_ranges.extend(addrs.iter().cloned());
        }
        let ranges = keep_ranges(&raw_ranges);
        pass_on.push(PassOnLoadBalancerReading {
            kind: PassOnLoadBalancerKind::AzureApplicationGateway,
            name: gateway.name.clone(),
            where_name: gateway.where_name.clone(),
            reasons: vec![PassOnReason::TcpOrTlsListener],
            target_groups: Vec::new(),
            ranges,
            are_ranges_incomplete: gateway.subnet_ids.is_empty()
                || read_subnets.len() < gateway.subnet_ids.len(),
            are_own_addresses_unread: false,
        });
    }

    AzureApplicationGatewayReading {
        own_subnets,
        pass_on,
        passing_on_gateway_ids,
    }
}

// ---------------------------------------------------------------------------
// Database reads via PgService (enforcing caller RBAC when caller props given)
// ---------------------------------------------------------------------------

fn escape_wildcard_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '*' | '?') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

async fn find_cloud_resources(
    service: &PgService,
    query: Value,
    select: &Value,
    limit: u32,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, String> {
    let descriptor = ou_db_pg::metadata::find_table("CloudResource")
        .ok_or_else(|| "CloudResource is not a table this server knows".to_string())?;
    let (Value::Object(query_map), Some(select_map)) = (query, select.as_object()) else {
        return Err("invalid CloudResource query".to_string());
    };
    service
        .find_by(
            descriptor,
            query_map,
            Some(select_map),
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

async fn read_gateway_subnets(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    gateways: &[CloudResourceRecord],
) -> Result<(Vec<CloudResourceRecord>, bool), String> {
    let mut ids: Vec<String> = Vec::new();
    for row in gateways {
        if let Some(gw) = read_azure_application_gateway(row) {
            for id in gw.subnet_ids {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    if ids.is_empty() {
        return Ok((Vec::new(), false));
    }
    let is_cut = ids.len() > OWN_GATEWAY_SUBNET_ROWS_READ;
    let wanted: Vec<String> = ids.into_iter().take(OWN_GATEWAY_SUBNET_ROWS_READ).collect();
    let wanted_set: HashSet<String> = wanted.iter().cloned().collect();
    let select = json!({
        "_id": true,
        "name": true,
        "cloudResourceType": true,
        "providerResourceId": true,
        "cloudProperties": true,
        "cloudConnection": { "name": true },
    });
    let mut rows = Vec::new();
    let mut seen_ids = HashSet::new();
    for chunk in wanted.chunks(WILDCARD_BATCH_SIZE) {
        let patterns: Vec<Value> = chunk
            .iter()
            .map(|id| Value::String(escape_wildcard_literal(id)))
            .collect();
        let query = json!({
            "projectId": project_id.to_string(),
            "isArchived": false,
            "cloudResourceType": AZURE_SUBNET_TYPE,
            "providerResourceId": { "_type": "Wildcard", "value": patterns },
        });
        let found = find_cloud_resources(
            service,
            query,
            &select,
            u32::try_from(OWN_GATEWAY_SUBNET_ROWS_READ).unwrap_or(200),
            props,
        )
        .await?;
        for pg_row in found {
            let record = CloudResourceRecord::from_pg_row(&pg_row);
            if record.cloud_resource_type != AZURE_SUBNET_TYPE {
                continue;
            }
            let lower_id = record.provider_resource_id.trim().to_lowercase();
            if !wanted_set.contains(&lower_id) {
                continue;
            }
            let dedup_key = if record.id.is_empty() {
                lower_id
            } else {
                record.id.clone()
            };
            if seen_ids.insert(dedup_key) {
                rows.push(record);
            }
        }
    }
    Ok((rows, is_cut))
}

async fn read_proxy_only_subnets(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
) -> Result<(Vec<CloudResourceRecord>, bool), String> {
    let select = json!({
        "_id": true,
        "name": true,
        "cloudResourceType": true,
        "providerResourceId": true,
        "cloudProperties": true,
        "cloudRelationships": true,
        "cloudConnection": { "name": true },
    });
    let limit = u32::try_from(OWN_PROXY_ONLY_SUBNET_ROWS_READ + 1).unwrap_or(501);
    let mut all_rows = Vec::new();
    let mut seen = HashSet::new();
    let mut is_cut = false;

    for purpose in PROXY_ONLY_SUBNET_SEARCHES {
        let query = json!({
            "projectId": project_id.to_string(),
            "isArchived": false,
            "cloudResourceType": GCP_SUBNETWORK_TYPE,
            "cloudProperties": { "_type": "Search", "value": purpose },
        });
        let answer = find_cloud_resources(service, query, &select, limit, props).await?;
        if answer.len() > OWN_PROXY_ONLY_SUBNET_ROWS_READ {
            is_cut = true;
        }
        for pg_row in answer.into_iter().take(OWN_PROXY_ONLY_SUBNET_ROWS_READ) {
            let record = CloudResourceRecord::from_pg_row(&pg_row);
            if record.cloud_resource_type != GCP_SUBNETWORK_TYPE {
                continue;
            }
            let key = if record.id.is_empty() {
                record.provider_resource_id.clone()
            } else {
                record.id.clone()
            };
            if seen.insert(key) {
                all_rows.push(record);
            }
        }
    }
    Ok((all_rows, is_cut))
}

/// Reads the project's own load balancers, Google front ends, and pass-on load balancers
/// (`SecurityOwnLoadBalancers.read`). Respects `props` RBAC on `CloudResource`.
pub async fn read_own_load_balancers(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    dns: Option<&dyn OwnLoadBalancerDnsResolver>,
) -> Result<SecurityOwnLoadBalancersRead, String> {
    let resolver: &dyn OwnLoadBalancerDnsResolver = match dns {
        Some(custom) => custom,
        None => DEFAULT_DNS.as_ref(),
    };

    let types: Vec<Value> = OWN_LOAD_BALANCER_RESOURCE_TYPES
        .iter()
        .map(|t| Value::String((*t).to_string()))
        .collect();
    let query = json!({
        "projectId": project_id.to_string(),
        "isArchived": false,
        "cloudResourceType": { "_type": "Includes", "value": types },
    });
    let select = json!({
        "_id": true,
        "name": true,
        "cloudResourceType": true,
        "providerResourceId": true,
        "cloudProperties": true,
        "cloudEndpoints": true,
        "cloudRelationships": true,
        "cloudConnection": { "name": true },
    });
    let limit = u32::try_from(OWN_LOAD_BALANCER_ROWS_READ + 1).unwrap_or(1001);
    let raw_rows = find_cloud_resources(service, query, &select, limit, props).await?;
    let is_cut = raw_rows.len() > OWN_LOAD_BALANCER_ROWS_READ;
    let mut is_complete = !is_cut;
    let read_rows: Vec<CloudResourceRecord> = raw_rows
        .iter()
        .take(OWN_LOAD_BALANCER_ROWS_READ)
        .map(CloudResourceRecord::from_pg_row)
        .collect();

    let (gateway_subnet_rows, gateway_subnets_cut) =
        read_gateway_subnets(service, project_id, props, &read_rows).await?;
    is_complete &= !gateway_subnets_cut;

    let mut azure_records = Vec::with_capacity(read_rows.len() + gateway_subnet_rows.len());
    azure_records.extend(read_rows.iter().cloned());
    azure_records.extend(gateway_subnet_rows);
    let azure = read_azure_application_gateways(&azure_records);

    let mut found: Vec<(&CloudResourceRecord, OwnLoadBalancerReading)> = Vec::new();
    for row in &read_rows {
        let gw_id = get_azure_application_gateway_id_of(row);
        if !gw_id.is_empty() && azure.passing_on_gateway_ids.contains(&gw_id) {
            continue;
        }
        if let Some(reading) = read_own_load_balancer(row) {
            found.push((row, reading));
        }
    }

    let mut load_balancers = Vec::new();
    let mut names_looked_up = 0usize;

    for batch in found.chunks(NAMES_RESOLVED_AT_ONCE) {
        let mut names_per_item: Vec<Vec<String>> = Vec::with_capacity(batch.len());
        for (_, reading) in batch {
            let allowed = OWN_LOAD_BALANCER_NAMES_RESOLVED.saturating_sub(names_looked_up);
            let kept: Vec<String> = reading.host_names.iter().take(allowed).cloned().collect();
            if kept.len() < reading.host_names.len() {
                is_complete = false;
            }
            names_looked_up += kept.len();
            names_per_item.push(kept);
        }

        let resolutions: Vec<Vec<DnsResolution>> =
            futures::future::join_all(names_per_item.iter().map(|list| {
                futures::future::join_all(list.iter().map(|name| resolver.lookup(name)))
            }))
            .await;

        for ((row, reading), item_resolutions) in batch.iter().zip(resolutions) {
            let mut resolved = Vec::new();
            for res in item_resolutions {
                is_complete &= res.is_resolved;
                resolved.extend(res.addresses);
            }
            let mut combined = reading.addresses.clone();
            combined.extend(resolved);
            let addresses = keep_connectable(&combined);
            if addresses.is_empty() {
                continue;
            }
            load_balancers.push(SecurityOwnLoadBalancer {
                kind: reading.kind,
                name: reading.name.clone(),
                record_id: row.id.clone(),
                where_name: row.where_name.clone(),
                addresses,
                are_private_addresses_unread: reading.are_private_addresses_unread,
            });
        }
    }

    let (subnet_rows, subnets_cut) = read_proxy_only_subnets(service, project_id, props).await?;
    is_complete &= !subnets_cut;

    let mut records = Vec::with_capacity(read_rows.len() + subnet_rows.len());
    records.extend(read_rows.iter().cloned());
    records.extend(subnet_rows);

    let google = read_google_proxy_only_subnet_uses(&records);
    for use_entry in google.uses {
        if use_entry.passed_on_by.is_empty()
            && !use_entry.forwarded_by.is_empty()
            && !use_entry.subnet.ranges.is_empty()
        {
            load_balancers.push(SecurityOwnLoadBalancer {
                kind: OwnLoadBalancerKind::GoogleCloudProxyOnlySubnet,
                name: use_entry.subnet.name,
                record_id: String::new(),
                where_name: use_entry.subnet.where_name,
                addresses: use_entry.subnet.ranges,
                are_private_addresses_unread: false,
            });
        }
    }

    for subnet in azure.own_subnets {
        load_balancers.push(SecurityOwnLoadBalancer {
            kind: OwnLoadBalancerKind::AzureApplicationGatewaySubnet,
            name: subnet.gateway,
            record_id: String::new(),
            where_name: subnet.where_name,
            addresses: subnet.ranges,
            are_private_addresses_unread: false,
        });
    }

    let mut pass_on_load_balancers = Vec::new();
    for rec in &records {
        if let Some(aws) = read_aws_pass_on_load_balancer(rec) {
            pass_on_load_balancers.push(aws);
        }
    }
    pass_on_load_balancers.extend(google.pass_on);
    for rec in &records {
        if let Some(gfe) = read_google_front_end_pass_on_load_balancer(rec) {
            pass_on_load_balancers.push(gfe);
        }
    }
    pass_on_load_balancers.extend(azure.pass_on);

    let google_front_ends = read_google_front_ends(&read_rows, is_cut);

    Ok(SecurityOwnLoadBalancersRead {
        load_balancers,
        is_complete,
        google_front_ends,
        pass_on_load_balancers,
    })
}

/// Converts a [`SecurityOwnLoadBalancersRead`] into address blocks for `TrustedProxySources`.
pub fn blocks_of_read(read: &SecurityOwnLoadBalancersRead) -> SecurityOwnLoadBalancerBlocks {
    let mut load_balancers = Vec::new();
    let mut seen = HashSet::new();
    for lb in &read.load_balancers {
        for addr in &lb.addresses {
            if let Some(block) = NetworkAddressBlock::parse(addr) {
                if seen.insert(block.text.clone()) {
                    load_balancers.push(block);
                }
            }
        }
    }

    let google_front_ends = match &read.google_front_ends {
        Some(gfe) if gfe.is_trusted => gfe
            .ranges
            .iter()
            .filter_map(|r| NetworkAddressBlock::parse(r))
            .collect(),
        _ => Vec::new(),
    };

    let mut untrusted = Vec::new();
    let mut untrusted_seen = HashSet::new();
    for lb in &read.pass_on_load_balancers {
        for range in &lb.ranges {
            if let Some(block) = NetworkAddressBlock::parse(range) {
                if untrusted_seen.insert(block.text.clone()) {
                    untrusted.push(block);
                }
            }
        }
    }

    SecurityOwnLoadBalancerBlocks {
        load_balancers,
        google_front_ends,
        untrusted,
    }
}

/// Cached trusted/untrusted own load balancer blocks for scans (`SecurityOwnLoadBalancers.getTrusted`).
pub async fn get_trusted_blocks(
    service: &PgService,
    project_id: Uuid,
    dns: Option<&dyn OwnLoadBalancerDnsResolver>,
) -> Result<SecurityOwnLoadBalancerBlocks, String> {
    if dns.is_none() {
        if let Some((read_at, blocks)) = TRUSTED_CACHE.lock().get(&project_id) {
            if read_at.elapsed() < OWN_LOAD_BALANCERS_CACHE_TTL {
                return Ok(blocks.clone());
            }
        }
    }
    let read = read_own_load_balancers(service, project_id, &InteractionProps::root(), dns).await?;
    let blocks = blocks_of_read(&read);
    if dns.is_none() {
        let mut cache = TRUSTED_CACHE.lock();
        if cache.len() >= MAX_CACHED_PROJECTS {
            cache.retain(|_, (ts, _)| ts.elapsed() < OWN_LOAD_BALANCERS_CACHE_TTL);
        }
        cache.insert(project_id, (Instant::now(), blocks.clone()));
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_aws_alb_clb_nlb_and_private_interfaces() {
        let alb = CloudResourceRecord {
            id: "r1".into(),
            cloud_resource_type: AWS_ELBV2_LOAD_BALANCER_TYPE.into(),
            provider_resource_id:
                "arn:aws:elasticloadbalancing:us-east-1:111:loadbalancer/app/web/1".into(),
            name: "web-alb".into(),
            cloud_properties: json!({
                "Type": "application",
                "Scheme": "internet-facing",
                "InterfaceAddresses": ["10.0.1.5", "10.0.2.5"],
                "InterfacesRead": true,
            }),
            cloud_endpoints: json!(["web-alb-123.us-east-1.elb.amazonaws.com"]),
            cloud_relationships: Value::Null,
            where_name: "prod-aws".into(),
        };
        let reading = read_own_load_balancer(&alb);
        assert!(reading.is_some());
        if let Some(reading) = reading {
            assert_eq!(
                reading.kind,
                OwnLoadBalancerKind::AwsApplicationLoadBalancer
            );
            assert_eq!(reading.addresses, vec!["10.0.1.5", "10.0.2.5"]);
            assert_eq!(
                reading.host_names,
                vec!["web-alb-123.us-east-1.elb.amazonaws.com"]
            );
            assert!(!reading.are_private_addresses_unread);
        }

        let unread_alb = CloudResourceRecord {
            cloud_properties: json!({ "Type": "application", "Scheme": "internet-facing" }),
            ..alb.clone()
        };
        let reading = read_own_load_balancer(&unread_alb);
        assert!(reading.is_some_and(|r| r.are_private_addresses_unread));

        let http_clb = CloudResourceRecord {
            cloud_resource_type: AWS_CLASSIC_LOAD_BALANCER_TYPE.into(),
            name: "http-clb".into(),
            cloud_properties: json!({
                "Listeners": ["HTTP:80 -> HTTP:8080", "HTTPS:443 -> HTTP:8080"],
                "Scheme": "internal",
            }),
            cloud_endpoints: json!(["clb.example.com"]),
            ..CloudResourceRecord::default()
        };
        assert!(is_aws_http_classic_load_balancer(&http_clb));
        assert!(read_aws_pass_on_load_balancer(&http_clb).is_none());

        let tcp_clb = CloudResourceRecord {
            cloud_properties: json!({
                "Listeners": ["TCP:443 -> TCP:8443"],
                "SubnetCidrBlocks": ["10.1.0.0/24"],
            }),
            ..http_clb
        };
        assert!(!is_aws_http_classic_load_balancer(&tcp_clb));
        let pass = read_aws_pass_on_load_balancer(&tcp_clb);
        assert!(pass.is_some_and(|p| {
            p.kind == PassOnLoadBalancerKind::AwsClassicLoadBalancer
                && p.reasons == vec![PassOnReason::TcpListener]
                && p.ranges == vec!["10.1.0.0/24"]
        }));

        let nlb = CloudResourceRecord {
            cloud_resource_type: AWS_ELBV2_LOAD_BALANCER_TYPE.into(),
            name: "edge-nlb".into(),
            cloud_properties: json!({
                "Type": "network",
                "ClientIpPreservation": "Off",
                "TargetGroupsWithoutClientIp": ["tg-1"],
                "IpAddressType": "dualstack",
                "Subnets": ["subnet-1"],
                "InterfaceSubnets": ["subnet-1"],
                "InterfaceAddresses": ["10.2.0.10"],
                "InterfacesRead": true,
            }),
            ..CloudResourceRecord::default()
        };
        let pass = read_aws_pass_on_load_balancer(&nlb);
        assert!(pass.is_some_and(|p| {
            p.kind == PassOnLoadBalancerKind::AwsNetworkLoadBalancer
                && p.reasons == vec![PassOnReason::ClientIpNotPreserved, PassOnReason::Dualstack]
                && p.target_groups == vec!["tg-1"]
                && p.ranges == vec!["10.2.0.10"]
                && !p.are_own_addresses_unread
        }));
    }

    #[test]
    fn classifies_gcp_front_ends_and_proxy_only_subnets() {
        let gcp_alb = CloudResourceRecord {
            cloud_resource_type: GCP_FORWARDING_RULE_TYPE.into(),
            provider_resource_id: "projects/p/global/forwardingRules/web-fr".into(),
            name: "web-fr".into(),
            cloud_properties: json!({
                "loadBalancingScheme": "EXTERNAL_MANAGED",
                "IPAddress": "34.100.1.1",
            }),
            cloud_relationships: json!([
                { "kind": "routes-to", "target": "projects/p/global/urlMaps/web-map", "targetType": "compute.googleapis.com/UrlMap" }
            ]),
            where_name: "prod-gcp".into(),
            ..CloudResourceRecord::default()
        };
        let gfe = read_google_front_ends(std::slice::from_ref(&gcp_alb), false);
        assert!(gfe
            .is_some_and(|g| g.is_trusted && g.brought_by.len() == 1 && g.withheld_by.is_empty()));

        let gcp_tcp = CloudResourceRecord {
            cloud_resource_type: GCP_FORWARDING_RULE_TYPE.into(),
            provider_resource_id: "projects/p/global/forwardingRules/tcp-fr".into(),
            name: "tcp-fr".into(),
            cloud_properties: json!({ "loadBalancingScheme": "EXTERNAL_MANAGED" }),
            cloud_relationships: json!([
                { "kind": "routes-to", "target": "projects/p/global/targetTcpProxies/tcp-proxy" }
            ]),
            where_name: "prod-gcp".into(),
            ..CloudResourceRecord::default()
        };
        let gfe = read_google_front_ends(&[gcp_alb, gcp_tcp], false);
        assert!(gfe.is_some_and(|g| !g.is_trusted && g.withheld_by.len() == 1));
    }

    #[test]
    fn classifies_azure_application_gateways_and_subnets() {
        let gw_id = "/subscriptions/sub1/resourceGroups/rg/providers/Microsoft.Network/applicationGateways/gw-http";
        let l4_id = "/subscriptions/sub1/resourceGroups/rg/providers/Microsoft.Network/applicationGateways/gw-tcp";
        let subnet_http = "/subscriptions/sub1/resourceGroups/rg/providers/Microsoft.Network/virtualNetworks/vnet/subnets/appgw-http";
        let subnet_l4 = "/subscriptions/sub1/resourceGroups/rg/providers/Microsoft.Network/virtualNetworks/vnet/subnets/appgw-l4";

        let records = vec![
            CloudResourceRecord {
                cloud_resource_type: AZURE_APPLICATION_GATEWAY_TYPE.into(),
                provider_resource_id: gw_id.into(),
                name: "gw-http".into(),
                cloud_properties: json!({ "layer4ListenerCount": 0 }),
                cloud_relationships: json!([{ "kind": "runs-in", "target": subnet_http, "targetType": AZURE_SUBNET_TYPE }]),
                where_name: "prod-azure".into(),
                ..CloudResourceRecord::default()
            },
            CloudResourceRecord {
                cloud_resource_type: AZURE_APPLICATION_GATEWAY_TYPE.into(),
                provider_resource_id: l4_id.into(),
                name: "gw-tcp".into(),
                cloud_properties: json!({ "layer4ListenerCount": 1 }),
                cloud_relationships: json!([{ "kind": "runs-in", "target": subnet_l4, "targetType": AZURE_SUBNET_TYPE }]),
                where_name: "prod-azure".into(),
                ..CloudResourceRecord::default()
            },
            CloudResourceRecord {
                cloud_resource_type: AZURE_SUBNET_TYPE.into(),
                provider_resource_id: subnet_http.into(),
                name: "vnet/appgw-http".into(),
                cloud_properties: json!({ "addressPrefix": "10.10.1.0/24" }),
                ..CloudResourceRecord::default()
            },
            CloudResourceRecord {
                cloud_resource_type: AZURE_SUBNET_TYPE.into(),
                provider_resource_id: subnet_l4.into(),
                name: "vnet/appgw-l4".into(),
                cloud_properties: json!({ "addressPrefix": "10.10.2.0/24" }),
                ..CloudResourceRecord::default()
            },
            CloudResourceRecord {
                cloud_resource_type: AZURE_PUBLIC_IP_ADDRESS_TYPE.into(),
                name: "pip-tcp".into(),
                cloud_endpoints: json!(["20.30.40.50"]),
                cloud_relationships: json!([{ "kind": "attached-to", "target": l4_id }]),
                ..CloudResourceRecord::default()
            },
        ];

        let reading = read_azure_application_gateways(&records);
        assert_eq!(reading.own_subnets.len(), 1);
        assert_eq!(reading.own_subnets[0].gateway, "gw-http");
        assert_eq!(reading.own_subnets[0].ranges, vec!["10.10.1.0/24"]);
        assert_eq!(reading.pass_on.len(), 1);
        assert_eq!(reading.pass_on[0].name, "gw-tcp");
        assert_eq!(
            reading.pass_on[0].ranges,
            vec!["10.10.2.0/24", "20.30.40.50"]
        );
        assert!(reading
            .passing_on_gateway_ids
            .contains(&l4_id.to_lowercase()));
    }
}
