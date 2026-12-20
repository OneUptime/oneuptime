//! Exact links from security entities and event log sources to OneUptime records,
//! matching Node's `SecurityConnectionMatch.ts`, `SecurityConnectedRecords.ts`, and
//! `SecurityConnections.readEntityLinks` / `SecurityEventAlerting.readMatchAffectedResources`.
//!
//! Every alert and incident opened for a security match (a detection rule firing, a
//! threat-intel hit, or a Data Security issue) is linked to what its entities name
//! **exact**ly (`Host`, `DockerHost`, `PodmanHost`, `KubernetesCluster`, `OpenStackCloud`,
//! `NetworkDevice`, `CloudResource`, `Service`), plus any records the logs behind its
//! events were sent under (`oneuptime.log.resource.*`, `cloud.resource_id`). A possible
//! match (a short host name, an untyped value, a private IP, or an IP shared by multiple
//! machines) is never linked, so a guess never attaches an alert or incident to the wrong
//! resource.

use crate::security_automatic_response::signed_in::address_spellings;
use crate::security_entity_risk::score::entity_risk_key;
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_DOMAIN, ENTITY_HOST, ENTITY_OTHER, ENTITY_URL, ENTITY_USER,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_security::log_parsers::client_address_trust::{
    canonical_address as canonical_ip_address, get_security_address_scope, SecurityAddressScope,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The most entities one lookup reads (`SECURITY_CONNECTION_MAX_ENTITIES`).
pub const SECURITY_CONNECTION_MAX_ENTITIES: usize = 50;
/// The most addresses one lookup searches among project resources (`SECURITY_CONNECTION_MAX_ADDRESSES`).
pub const SECURITY_CONNECTION_MAX_ADDRESSES: usize = 10;
/// The most linked records returned (`SECURITY_CONNECTION_MAX_RESOURCES`).
pub const SECURITY_CONNECTION_MAX_RESOURCES: usize = 10;
/// The most log resources read from ClickHouse (`MAX_LOG_RESOURCES`).
pub const MAX_LOG_RESOURCES: usize = 20;
/// Half an hour either side of an event (`SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES`).
pub const SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES: i64 = 30;
/// The most rows one PG read returns (`MAX_ROWS_PER_READ`).
const MAX_ROWS_PER_READ: i64 = 50;
/// The most rows read to count how many records hold one address (`MAX_ADDRESS_HOLDERS_READ`).
const MAX_ADDRESS_HOLDERS_READ: i64 = 25;
/// The most observable values sent to ClickHouse (`OBSERVABLE_ACTIVITY_MAX_VALUES`).
const OBSERVABLE_ACTIVITY_MAX_VALUES: usize = 50;
/// Max DNS host name length (`MAX_HOST_NAME_LENGTH`).
pub const MAX_HOST_NAME_LENGTH: usize = 253;
/// Max email length (`MAX_EMAIL_LENGTH`).
pub const MAX_EMAIL_LENGTH: usize = 254;
/// Max cloud resource ID length (`MAX_RESOURCE_ID_LENGTH`).
pub const MAX_RESOURCE_ID_LENGTH: usize = 2048;

/// Attribute storing the log row's resource id (`SECURITY_LOG_RESOURCE_ID_ATTRIBUTE`).
pub const SECURITY_LOG_RESOURCE_ID_ATTRIBUTE: &str = "oneuptime.log.resource.id";
/// Attribute storing the log row's resource type (`SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE`).
pub const SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE: &str = "oneuptime.log.resource.type";
/// Attribute storing a cloud resource's stamped ID (`SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE`).
pub const SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE: &str = "cloud.resource_id";
/// Attribute storing a network device's ID (`NETWORK_DEVICE_ID_ATTRIBUTE`).
pub const NETWORK_DEVICE_ID_ATTRIBUTE: &str = "networkDevice.id";

const AZURE_RESOURCE_ID_PREFIX: &str = "/subscriptions/";

/// The linkable OneUptime resource kinds (`CONNECTION_KIND_AFFECTED_RESOURCES`),
/// ordered identically to `SECURITY_CONNECTION_KINDS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinkableResourceKind {
    /// `Host` -> relation `"hosts"`
    Host,
    /// `DockerHost` -> relation `"dockerHosts"`
    DockerHost,
    /// `PodmanHost` -> relation `"podmanHosts"`
    PodmanHost,
    /// `KubernetesCluster` -> relation `"kubernetesClusters"`
    KubernetesCluster,
    /// `OpenStackCloud` -> relation `"openStackClouds"`
    OpenStackCloud,
    /// `NetworkDevice` -> relation `"networkDevices"`
    NetworkDevice,
    /// `CloudResource` -> relation `"cloudResources"`
    CloudResource,
    /// `Service` -> relation `"services"`
    Service,
}

impl LinkableResourceKind {
    /// Relation column name on `Alert` and `Incident` (`AI_AFFECTED_RESOURCE_KINDS`).
    pub const fn relation_column(self) -> &'static str {
        match self {
            Self::Host => "hosts",
            Self::DockerHost => "dockerHosts",
            Self::PodmanHost => "podmanHosts",
            Self::KubernetesCluster => "kubernetesClusters",
            Self::OpenStackCloud => "openStackClouds",
            Self::NetworkDevice => "networkDevices",
            Self::CloudResource => "cloudResources",
            Self::Service => "services",
        }
    }

    /// Maps `ServiceType` stored on a log row to a linkable resource kind (`LOG_RESOURCE_KINDS`).
    pub fn from_log_service_type(service_type: &str) -> Option<Self> {
        match service_type.trim() {
            "OpenTelemetry" => Some(Self::Service),
            "Host" => Some(Self::Host),
            "DockerHost" => Some(Self::DockerHost),
            "PodmanHost" => Some(Self::PodmanHost),
            "KubernetesCluster" => Some(Self::KubernetesCluster),
            "OpenStackCloud" => Some(Self::OpenStackCloud),
            "NetworkDevice" => Some(Self::NetworkDevice),
            "CloudResource" => Some(Self::CloudResource),
            _ => None,
        }
    }
}

/// How sure a connection is (`SecurityConnectionCertainty`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionCertainty {
    /// Same machine/resource beyond doubt: linked on alerts and incidents.
    Exact,
    /// Ambiguous (short name, untyped value, private or shared IP): never linked.
    Possible,
}

/// A matched linkable OneUptime resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedResource {
    /// The resource kind.
    pub kind: LinkableResourceKind,
    /// The resource's UUID.
    pub id: Uuid,
    /// Its display name (used for deterministic ordering).
    pub name: String,
    /// Whether any match for this resource was exact.
    pub certainty: ConnectionCertainty,
}

/// Window of events for reading log-source connections (`SecurityConnectionWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventConnectionWindow {
    /// Window start.
    pub start: DateTime<Utc>,
    /// Window end.
    pub end: DateTime<Utc>,
}

impl EventConnectionWindow {
    /// Half an hour either side of `time`, ending no later than `now` (`getEventConnectionWindow`).
    pub fn around(time: DateTime<Utc>, now: DateTime<Utc>) -> Self {
        let padding = Duration::minutes(SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES);
        let raw_end = time + padding;
        let end = if raw_end <= now {
            raw_end
        } else {
            now.max(time)
        };
        Self {
            start: time - padding,
            end,
        }
    }
}

/// Trimmed and case-folded value (`foldConnectionValue` / `getEntityRiskKey`).
pub fn fold_connection_value(value: &str) -> String {
    entity_risk_key(value)
}

/// Canonical IP spelling matching `SecurityConnectionMatch.canonicalAddress`:
/// IPv4 as dotted quad, IPv4-mapped IPv6 (`::ffff:a.b.c.d`) as IPv4, IPv6 as
/// eight lowercase hex groups without leading zeros.
pub fn canonical_address(value: &str) -> Option<String> {
    let text = value.trim();
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    canonical_ip_address(text)
}

/// Whether `value` can be a machine's host name (`isHostNameLike`).
pub fn is_host_name_like(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.len() > MAX_HOST_NAME_LENGTH {
        return false;
    }
    let bytes = text.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    let mut prev_dot = false;
    for &b in bytes {
        if b == b'.' {
            if prev_dot {
                return false;
            }
            prev_dot = true;
            continue;
        }
        prev_dot = false;
        if !b.is_ascii_alphanumeric() && b != b'-' && b != b'_' {
            return false;
        }
    }
    canonical_address(text).is_none()
}

/// A host name's first label (`getShortHostName`), or `None` for bare/invalid names.
pub fn get_short_host_name(value: &str) -> Option<String> {
    let folded = value.trim().to_ascii_lowercase();
    if !is_host_name_like(&folded) {
        return None;
    }
    let dot = folded.find('.')?;
    (dot > 0).then(|| folded[..dot].to_string())
}

/// Whether an event entity name matches a resource name (`matchHostName`).
pub fn match_host_name(
    entity_value: &str,
    entity_type: &str,
    resource_name: &str,
    allow_short_name: bool,
) -> Option<ConnectionCertainty> {
    let entity = fold_connection_value(entity_value);
    let resource = fold_connection_value(resource_name);
    if entity.is_empty() || resource.is_empty() {
        return None;
    }
    if entity == resource {
        return Some(if entity_type == ENTITY_OTHER {
            ConnectionCertainty::Possible
        } else {
            ConnectionCertainty::Exact
        });
    }
    if !allow_short_name || !is_host_name_like(&entity) || !is_host_name_like(&resource) {
        return None;
    }
    let entity_short = get_short_host_name(&entity);
    let resource_short = get_short_host_name(&resource);
    if (entity_short.is_none() && resource_short.as_deref() == Some(entity.as_str()))
        || (resource_short.is_none() && entity_short.as_deref() == Some(resource.as_str()))
    {
        return Some(ConnectionCertainty::Possible);
    }
    None
}

/// Whether a value has the shape of an email address (`isEmailLike`).
pub fn is_email_like(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.len() > MAX_EMAIL_LENGTH {
        return false;
    }
    let Some(at) = text.find('@') else {
        return false;
    };
    if at == 0 || text.rfind('@') != Some(at) || at + 1 >= text.len() {
        return false;
    }
    if text.bytes().any(|b| b <= 32 || b == 127) {
        return false;
    }
    let domain = &text[at + 1..];
    match domain.find('.') {
        Some(dot) => dot > 0 && dot + 1 < domain.len(),
        None => false,
    }
}

/// Whether a value starts with a URL scheme (`hasUrlScheme`).
fn has_url_scheme(value: &str) -> bool {
    let Some(scheme) = value.find("://") else {
        return false;
    };
    if !(2..=16).contains(&scheme) {
        return false;
    }
    for (idx, b) in value.as_bytes()[..scheme].iter().enumerate() {
        let is_letter = b.is_ascii_alphabetic();
        if !is_letter && (idx == 0 || !(b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))) {
            return false;
        }
    }
    true
}

/// Whether a value is a cloud provider resource ID (`isCloudResourceIdLike`):
/// AWS ARN, Azure `/subscriptions/...`, or Google Cloud `//<service>.googleapis.com/...`.
pub fn is_cloud_resource_id_like(value: &str) -> bool {
    let text = value.trim();
    if text.len() < 8 || text.len() > MAX_RESOURCE_ID_LENGTH {
        return false;
    }
    if text.bytes().any(|b| b <= 32 || b == 127) {
        return false;
    }
    let folded = text.to_ascii_lowercase();
    if folded.starts_with("arn:") {
        let colons = folded.bytes().filter(|&b| b == b':').count();
        return colons >= 5 && !folded.ends_with(':');
    }
    if folded.starts_with(AZURE_RESOURCE_ID_PREFIX) {
        return folded.len() > AZURE_RESOURCE_ID_PREFIX.len();
    }
    if folded.starts_with("//") {
        if let Some(service) = folded.find(".googleapis.com/") {
            return service > 2 && service + ".googleapis.com/".len() < folded.len();
        }
    }
    false
}

/// Canonical Azure resource ID key (trimmed, no trailing slashes, lowercase) (`getAzureResourceIdKey`).
pub fn get_azure_resource_id_key(value: &str) -> Option<String> {
    let text = value.trim();
    if text.len() <= AZURE_RESOURCE_ID_PREFIX.len()
        || !text[..AZURE_RESOURCE_ID_PREFIX.len()].eq_ignore_ascii_case(AZURE_RESOURCE_ID_PREFIX)
    {
        return None;
    }
    let trimmed = text.trim_end_matches('/');
    if trimmed.len() <= AZURE_RESOURCE_ID_PREFIX.len() {
        return None;
    }
    let key = trimmed.to_ascii_lowercase();
    is_cloud_resource_id_like(&key).then_some(key)
}

/// Resource ID comparison key (`getResourceIdMatchKey`): Azure IDs case-insensitively,
/// ARNs and Google Cloud resource names case-sensitively as written.
pub fn get_resource_id_match_key(value: &str) -> String {
    get_azure_resource_id_key(value).unwrap_or_else(|| value.trim().to_string())
}

/// Whether `entity_value` matches `provider_resource_id` (`matchResourceId`).
pub fn match_resource_id(
    entity_value: &str,
    provider_resource_id: &str,
) -> Option<ConnectionCertainty> {
    let entity = get_resource_id_match_key(entity_value);
    if !is_cloud_resource_id_like(&entity)
        || entity != get_resource_id_match_key(provider_resource_id)
    {
        return None;
    }
    Some(ConnectionCertainty::Exact)
}

/// Whether a stamped `cloud.resource_id` belongs to a `CloudResource` (`isLogOfCloudResource`).
pub fn is_log_of_cloud_resource(stamped_id: &str, provider_resource_id: &str) -> bool {
    let stamped = get_resource_id_match_key(stamped_id);
    !stamped.is_empty() && stamped == get_resource_id_match_key(provider_resource_id)
}

/// What an address says about the record holding it (`matchAddress`).
pub fn match_address(address: &str, holder_count: usize) -> Option<ConnectionCertainty> {
    let scope = get_security_address_scope(address)?;
    if scope == SecurityAddressScope::Local || holder_count < 1 {
        return None;
    }
    if holder_count > 1 || scope == SecurityAddressScope::Private {
        return Some(ConnectionCertainty::Possible);
    }
    Some(ConnectionCertainty::Exact)
}

/// Parses a comma/space-separated list of IP addresses, skipping local ones (`readRecordAddresses`).
pub fn read_record_addresses(text: &str) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for part in text.split(',') {
        for piece in part.split(' ') {
            let Some(address) = canonical_address(piece) else {
                continue;
            };
            if seen.contains(&address)
                || get_security_address_scope(&address) == Some(SecurityAddressScope::Local)
            {
                continue;
            }
            seen.insert(address.clone());
            out.push(address);
        }
    }
    out
}

/// Whether `record_addresses` contains `address` (`recordReportsAddress`).
pub fn record_reports_address(record_addresses: &str, address: &str) -> bool {
    let Some(wanted) = canonical_address(address) else {
        return false;
    };
    read_record_addresses(record_addresses).contains(&wanted)
}

/// Normalizes a cloud endpoint host (`normalizeCloudHost`).
pub fn normalize_cloud_host(value: &str) -> String {
    let mut text = value.trim().to_ascii_lowercase();
    if text.is_empty() {
        return String::new();
    }
    if let Some(scheme) = text.find("://") {
        text = text[scheme + 3..].to_string();
    }
    for sep in ['/', '?', '#'] {
        if let Some(idx) = text.find(sep) {
            text.truncate(idx);
        }
    }
    if let Some(at) = text.rfind('@') {
        text = text[at + 1..].to_string();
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

/// Extracts host names and non-local IP addresses from `CloudResource.cloudEndpoints`
/// (`readCloudEndpointHosts`).
pub fn read_cloud_endpoint_hosts(endpoints: Option<&Value>) -> (Vec<String>, Vec<String>) {
    let mut names = Vec::new();
    let mut addresses = Vec::new();
    let Some(items) = endpoints.and_then(Value::as_array) else {
        return (names, addresses);
    };
    for item in items {
        let Some(raw) = item.as_str() else {
            continue;
        };
        let host = normalize_cloud_host(raw);
        if host.is_empty() {
            continue;
        }
        if let Some(address) = canonical_address(&host) {
            if !addresses.contains(&address)
                && get_security_address_scope(&address) != Some(SecurityAddressScope::Local)
            {
                addresses.push(address);
            }
        } else if is_host_name_like(&host) && !names.contains(&host) {
            names.push(host);
        }
    }
    (names, addresses)
}

/// Prepared lookups extracted from a match's entities (`getSecurityConnectionLookups`).
#[derive(Debug, Default)]
struct ConnectionLookups {
    host_names: Vec<String>,
    host_name_entities: HashMap<String, SecurityEntity>,
    addresses: Vec<String>,
    address_raw_values: HashMap<String, String>,
    resource_ids: Vec<String>,
}

fn build_lookups(entities: &[SecurityEntity]) -> ConnectionLookups {
    let mut out = ConnectionLookups::default();
    let mut seen: HashSet<String> = HashSet::new();

    for entity in entities.iter().take(SECURITY_CONNECTION_MAX_ENTITIES) {
        let value = entity.value.trim();
        if value.is_empty() {
            continue;
        }
        let folded = value.to_ascii_lowercase();
        let seen_key = if is_cloud_resource_id_like(value) {
            format!("id:{}", get_resource_id_match_key(value))
        } else {
            folded.clone()
        };
        if !seen.insert(seen_key) {
            continue;
        }

        if let Some(address) = canonical_address(value) {
            if get_security_address_scope(&address) != Some(SecurityAddressScope::Local)
                && out.addresses.len() < SECURITY_CONNECTION_MAX_ADDRESSES
                && !out.addresses.contains(&address)
            {
                out.addresses.push(address.clone());
                out.address_raw_values
                    .entry(address)
                    .or_insert_with(|| value.to_string());
            }
            continue;
        }

        let is_url = entity.entity_type == ENTITY_URL
            || (entity.entity_type != ENTITY_USER && has_url_scheme(value));
        if is_url {
            continue;
        }

        if entity.entity_type == ENTITY_USER || is_email_like(value) {
            continue;
        }

        if is_cloud_resource_id_like(value) {
            let key = get_resource_id_match_key(value);
            if out.resource_ids.len() < SECURITY_CONNECTION_MAX_ADDRESSES
                && !out.resource_ids.contains(&key)
            {
                out.resource_ids.push(key);
            }
            continue;
        }

        let is_host_type = matches!(
            entity.entity_type.as_str(),
            ENTITY_HOST | ENTITY_DOMAIN | ENTITY_OTHER
        );
        if is_host_type && is_host_name_like(value) && !out.host_names.contains(&folded) {
            out.host_names.push(folded.clone());
            out.host_name_entities.insert(
                folded,
                SecurityEntity {
                    entity_type: entity.entity_type.clone(),
                    value: value.to_string(),
                },
            );
        }
    }

    out
}

#[derive(Debug, Default)]
struct LinkCollector {
    records: BTreeMap<(LinkableResourceKind, Uuid), LinkedResource>,
}

impl LinkCollector {
    fn add(
        &mut self,
        kind: LinkableResourceKind,
        id: Uuid,
        name: String,
        certainty: ConnectionCertainty,
    ) {
        self.records
            .entry((kind, id))
            .and_modify(|existing| {
                if certainty == ConnectionCertainty::Exact {
                    existing.certainty = ConnectionCertainty::Exact;
                }
            })
            .or_insert(LinkedResource {
                kind,
                id,
                name,
                certainty,
            });
    }

    fn exact_sorted(self) -> Vec<LinkedResource> {
        let mut exact: Vec<LinkedResource> = self
            .records
            .into_values()
            .filter(|r| r.certainty == ConnectionCertainty::Exact)
            .collect();
        exact.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        exact.truncate(SECURITY_CONNECTION_MAX_RESOURCES);
        exact
    }
}

fn spellings_of(address: &str) -> Vec<String> {
    let spellings = address_spellings(address);
    if spellings.is_empty() {
        vec![address.to_string()]
    } else {
        spellings
    }
}

fn ch_read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(30),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

/// Reads the log resources (`oneuptime.log.resource.*` and `networkDevice.id`) behind events
/// naming `entities` in `window` (`SecurityEventService.findLogResourcesNaming`).
async fn find_log_resources_naming(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    entities: &[SecurityEntity],
    window: EventConnectionWindow,
) -> Vec<(LinkableResourceKind, Uuid)> {
    let values = distinct_entity_values(entities);
    if values.is_empty() {
        return Vec::new();
    }
    let mut stmt = Statement::from_sql("SELECT attributes[");
    stmt.push_text_param(SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] AS resourceType, attributes[");
    stmt.push_text_param(SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] AS resourceId, attributes[");
    stmt.push_text_param(NETWORK_DEVICE_ID_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] AS networkDeviceId, count() AS eventCount FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.start),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.end),
    );
    stmt.push_sql(" AND hasAny(observables, ");
    stmt.push_text_array_param(&values, ParamOptions::plain());
    stmt.push_sql(") AND (has(attributeKeys, ");
    stmt.push_text_param(SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql(") OR has(attributeKeys, ");
    stmt.push_text_param(NETWORK_DEVICE_ID_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql(
        ")) GROUP BY resourceType, resourceId, networkDeviceId ORDER BY eventCount DESC LIMIT ",
    );
    stmt.push_param(ChParamType::Int64, MAX_LOG_RESOURCES.to_string());

    let rows = match clickhouse
        .query_readonly_statement_json_values(&stmt, &ch_read_settings())
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                %project_id,
                error = %error,
                "Security connections: the logs behind the events could not be read"
            );
            return Vec::new();
        }
    };

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for row in rows {
        let rtype = row
            .get("resourceType")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let rid = row
            .get("resourceId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if let (Some(kind), Ok(uuid)) = (
            LinkableResourceKind::from_log_service_type(rtype),
            Uuid::parse_str(rid),
        ) {
            if seen.insert((kind, uuid)) {
                out.push((kind, uuid));
            }
        }
        let dev_id = row
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if let Ok(uuid) = Uuid::parse_str(dev_id) {
            if seen.insert((LinkableResourceKind::NetworkDevice, uuid)) {
                out.push((LinkableResourceKind::NetworkDevice, uuid));
            }
        }
    }
    out
}

/// Reads cloud resources stamped via `cloud.resource_id` on events naming `entities` in `window`
/// (`SecurityEventService.findLogOwnersNaming`).
async fn find_log_cloud_owners_naming(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    entities: &[SecurityEntity],
    window: EventConnectionWindow,
) -> Vec<String> {
    let values = distinct_entity_values(entities);
    if values.is_empty() {
        return Vec::new();
    }
    let mut stmt = Statement::from_sql("SELECT attributes[");
    stmt.push_text_param(SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] AS cloudResourceId, count() AS eventCount FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.start),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.end),
    );
    stmt.push_sql(" AND hasAny(observables, ");
    stmt.push_text_array_param(&values, ParamOptions::plain());
    stmt.push_sql(") AND has(attributeKeys, ");
    stmt.push_text_param(SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql(") GROUP BY cloudResourceId ORDER BY eventCount DESC LIMIT ");
    stmt.push_param(ChParamType::Int64, MAX_LOG_RESOURCES.to_string());

    let rows = match clickhouse
        .query_readonly_statement_json_values(&stmt, &ch_read_settings())
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                %project_id,
                error = %error,
                "Security connections: the cloud resources behind the events could not be read"
            );
            return Vec::new();
        }
    };

    let mut out = Vec::new();
    for row in rows {
        let id = row
            .get("cloudResourceId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !id.is_empty() && id.len() <= MAX_RESOURCE_ID_LENGTH && !out.contains(&id.to_string()) {
            out.push(id.to_string());
        }
    }
    out
}

fn distinct_entity_values(entities: &[SecurityEntity]) -> Vec<String> {
    let mut out = Vec::new();
    for entity in entities {
        let trimmed = entity.value.trim();
        if !trimmed.is_empty() && !out.iter().any(|v| v == trimmed) {
            out.push(trimmed.to_string());
            if out.len() >= OBSERVABLE_ACTIVITY_MAX_VALUES {
                break;
            }
        }
    }
    out
}

async fn match_names(
    pool: &PgPool,
    project_id: Uuid,
    lookups: &ConnectionLookups,
    collector: &mut LinkCollector,
) {
    if lookups.host_names.is_empty() {
        return;
    }
    // Only exact name matches can link alerts/incidents, so query LOWER(col) = ANY($2).
    let lowered: Vec<String> = lookups.host_names.clone();

    let host_tables = [
        (LinkableResourceKind::Host, "Host"),
        (LinkableResourceKind::DockerHost, "DockerHost"),
        (LinkableResourceKind::PodmanHost, "PodmanHost"),
    ];
    for (kind, table_name) in host_tables {
        let sql = format!(
            r#"SELECT "_id", "name", "hostIdentifier"
               FROM "{table_name}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (LOWER("hostIdentifier") = ANY($2) OR LOWER("name") = ANY($2))
               LIMIT $3"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(&lowered)
            .bind(MAX_ROWS_PER_READ)
            .fetch_all(pool)
            .await
        {
            Ok(rows) => {
                for row in rows {
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let name: String = row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let ident: String = row
                        .try_get::<Option<String>, _>("hostIdentifier")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let display = if name.is_empty() {
                        ident.clone()
                    } else {
                        name.clone()
                    };
                    record_name_matches(
                        kind,
                        id,
                        &display,
                        &[ident.as_str(), name.as_str()],
                        lookups,
                        collector,
                    );
                }
            }
            Err(error) => {
                tracing::error!(%project_id, ?kind, error = %error, "Security connections: could not read records by name");
            }
        }
    }

    // KubernetesCluster: exact k8s.cluster.name (`clusterIdentifier`) only.
    match sqlx::query(
        r#"SELECT "_id", "name", "clusterIdentifier"
           FROM "KubernetesCluster"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND LOWER("clusterIdentifier") = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&lowered)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let name: String = row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let ident: String = row
                    .try_get::<Option<String>, _>("clusterIdentifier")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let display = if name.is_empty() { ident.clone() } else { name };
                record_name_matches(
                    LinkableResourceKind::KubernetesCluster,
                    id,
                    &display,
                    &[ident.as_str()],
                    lookups,
                    collector,
                );
            }
        }
        Err(error) => {
            tracing::error!(%project_id, error = %error, "Security connections: could not read KubernetesCluster");
        }
    }

    // OpenStackCloud: exact name.
    match sqlx::query(
        r#"SELECT "_id", "name"
           FROM "OpenStackCloud"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND LOWER("name") = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&lowered)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let name: String = row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                record_name_matches(
                    LinkableResourceKind::OpenStackCloud,
                    id,
                    &name,
                    &[name.as_str()],
                    lookups,
                    collector,
                );
            }
        }
        Err(error) => {
            tracing::error!(%project_id, error = %error, "Security connections: could not read OpenStackCloud");
        }
    }

    // NetworkDevice: name, hostname, dnsName.
    match sqlx::query(
        r#"SELECT "_id", "name", "hostname", "dnsName"
           FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND (LOWER("name") = ANY($2) OR LOWER("hostname") = ANY($2) OR LOWER("dnsName") = ANY($2))
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&lowered)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let name: String = row.try_get::<Option<String>, _>("name").ok().flatten().unwrap_or_default();
                let hostname: String = row.try_get::<Option<String>, _>("hostname").ok().flatten().unwrap_or_default();
                let dns_name: String = row.try_get::<Option<String>, _>("dnsName").ok().flatten().unwrap_or_default();
                let display = if name.is_empty() { hostname.clone() } else { name.clone() };
                record_name_matches(
                    LinkableResourceKind::NetworkDevice,
                    id,
                    &display,
                    &[name.as_str(), hostname.as_str(), dns_name.as_str()],
                    lookups,
                    collector,
                );
            }
        }
        Err(error) => {
            tracing::error!(%project_id, error = %error, "Security connections: could not read NetworkDevice");
        }
    }
}

fn record_name_matches(
    kind: LinkableResourceKind,
    id: Uuid,
    display_name: &str,
    candidate_names: &[&str],
    lookups: &ConnectionLookups,
    collector: &mut LinkCollector,
) {
    for host_name in &lookups.host_names {
        let entity_type = lookups
            .host_name_entities
            .get(host_name)
            .map_or(ENTITY_HOST, |e| e.entity_type.as_str());
        for candidate in candidate_names {
            if let Some(certainty) = match_host_name(host_name, entity_type, candidate, false) {
                collector.add(kind, id, display_name.to_string(), certainty);
            }
        }
    }
}

async fn match_addresses(
    pool: &PgPool,
    project_id: Uuid,
    lookups: &ConnectionLookups,
    collector: &mut LinkCollector,
) {
    for address in &lookups.addresses {
        // Private and local addresses can never produce an Exact match.
        if get_security_address_scope(address) != Some(SecurityAddressScope::Public) {
            continue;
        }
        let spellings = spellings_of(address);
        let patterns: Vec<String> = spellings
            .iter()
            .map(|s| format!("%{}%", escape_like(s)))
            .collect();
        let lowered_spellings: Vec<String> =
            spellings.iter().map(|s| s.to_ascii_lowercase()).collect();

        // Hosts + NetworkDevices share one holder count (per Node's SecurityConnectedRecords.ts).
        let mut machine_holders: Vec<(LinkableResourceKind, Uuid, String)> = Vec::new();
        match sqlx::query(
            r#"SELECT "_id", "name", "hostIdentifier", "hostIpAddresses"
               FROM "Host"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "hostIpAddresses" ILIKE ANY($2)
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&patterns)
        .bind(MAX_ADDRESS_HOLDERS_READ)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                for row in rows {
                    let ips: String = row
                        .try_get::<Option<String>, _>("hostIpAddresses")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    if !record_reports_address(&ips, address) {
                        continue;
                    }
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let name: String = row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let ident: String = row
                        .try_get::<Option<String>, _>("hostIdentifier")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let display = if name.is_empty() { ident } else { name };
                    machine_holders.push((LinkableResourceKind::Host, id, display));
                }
            }
            Err(error) => {
                tracing::error!(%project_id, error = %error, "Security connections: could not read Host addresses");
                continue;
            }
        }

        match sqlx::query(
            r#"SELECT "_id", "name", "hostname", "otherAddresses"
               FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (LOWER("hostname") = ANY($2) OR "otherAddresses" ILIKE ANY($3))
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(&lowered_spellings)
        .bind(&patterns)
        .bind(MAX_ADDRESS_HOLDERS_READ)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                for row in rows {
                    let hostname: String = row
                        .try_get::<Option<String>, _>("hostname")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let other: String = row
                        .try_get::<Option<String>, _>("otherAddresses")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let matches = canonical_address(&hostname).as_deref() == Some(address.as_str())
                        || record_reports_address(&other, address);
                    if !matches {
                        continue;
                    }
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let name: String = row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let display = if name.is_empty() { hostname } else { name };
                    machine_holders.push((LinkableResourceKind::NetworkDevice, id, display));
                }
            }
            Err(error) => {
                tracing::error!(%project_id, error = %error, "Security connections: could not read NetworkDevice addresses");
            }
        }

        if let Some(certainty) = match_address(address, machine_holders.len()) {
            for (kind, id, display) in machine_holders {
                collector.add(kind, id, display, certainty);
            }
        }

        // CloudResources are counted on their own (an EC2 instance and its Host are one machine).
        let mut cloud_patterns = patterns;
        if let Some(raw) = lookups.address_raw_values.get(address) {
            let p = format!("%{}%", escape_like(raw));
            if !cloud_patterns.contains(&p) {
                cloud_patterns.push(p);
            }
        }
        match sqlx::query(
            r#"SELECT "_id", "name", "cloudEndpoints"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "cloudEndpoints"::text ILIKE ANY($2)
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&cloud_patterns)
        .bind(MAX_ADDRESS_HOLDERS_READ)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                let mut cloud_holders: Vec<(Uuid, String)> = Vec::new();
                for row in rows {
                    let endpoints: Option<Value> = row.try_get("cloudEndpoints").ok().flatten();
                    let (_, ep_addrs) = read_cloud_endpoint_hosts(endpoints.as_ref());
                    if !ep_addrs.iter().any(|a| a == address) {
                        continue;
                    }
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let name: String = row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    cloud_holders.push((id, name));
                }
                if let Some(certainty) = match_address(address, cloud_holders.len()) {
                    for (id, display) in cloud_holders {
                        collector.add(LinkableResourceKind::CloudResource, id, display, certainty);
                    }
                }
            }
            Err(error) => {
                tracing::error!(%project_id, error = %error, "Security connections: could not read CloudResource addresses");
            }
        }
    }
}

async fn match_cloud_resources(
    pool: &PgPool,
    project_id: Uuid,
    lookups: &ConnectionLookups,
    collector: &mut LinkCollector,
) {
    if !lookups.resource_ids.is_empty() {
        let lowered: Vec<String> = lookups
            .resource_ids
            .iter()
            .map(|id| id.to_ascii_lowercase())
            .collect();
        match sqlx::query(
            r#"SELECT "_id", "name", "providerResourceId"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND LOWER("providerResourceId") = ANY($2)
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&lowered)
        .bind(MAX_ROWS_PER_READ)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                for row in rows {
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let name: String = row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let provider_id: String = row
                        .try_get::<Option<String>, _>("providerResourceId")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    for resource_id in &lookups.resource_ids {
                        if let Some(certainty) = match_resource_id(resource_id, &provider_id) {
                            let display = if name.is_empty() {
                                provider_id.clone()
                            } else {
                                name.clone()
                            };
                            collector.add(
                                LinkableResourceKind::CloudResource,
                                id,
                                display,
                                certainty,
                            );
                        }
                    }
                }
            }
            Err(error) => {
                tracing::error!(%project_id, error = %error, "Security connections: could not read CloudResource by providerResourceId");
            }
        }
    }

    if !lookups.host_names.is_empty() {
        let patterns: Vec<String> = lookups
            .host_names
            .iter()
            .map(|h| format!("%{}%", escape_like(h)))
            .collect();
        match sqlx::query(
            r#"SELECT "_id", "name", "cloudEndpoints"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "cloudEndpoints"::text ILIKE ANY($2)
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&patterns)
        .bind(MAX_ROWS_PER_READ)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                for row in rows {
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let name: String = row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let endpoints: Option<Value> = row.try_get("cloudEndpoints").ok().flatten();
                    let (ep_names, _) = read_cloud_endpoint_hosts(endpoints.as_ref());
                    let refs: Vec<&str> = ep_names.iter().map(String::as_str).collect();
                    record_name_matches(
                        LinkableResourceKind::CloudResource,
                        id,
                        &name,
                        &refs,
                        lookups,
                        collector,
                    );
                }
            }
            Err(error) => {
                tracing::error!(%project_id, error = %error, "Security connections: could not read CloudResource by cloudEndpoints");
            }
        }
    }
}

async fn match_log_resources(
    pool: &PgPool,
    project_id: Uuid,
    log_resources: &[(LinkableResourceKind, Uuid)],
    collector: &mut LinkCollector,
) {
    if log_resources.is_empty() {
        return;
    }
    let mut by_kind: BTreeMap<LinkableResourceKind, Vec<Uuid>> = BTreeMap::new();
    for &(kind, id) in log_resources {
        let list = by_kind.entry(kind).or_default();
        if !list.contains(&id) && list.len() < MAX_ROWS_PER_READ as usize {
            list.push(id);
        }
    }
    for (kind, ids) in by_kind {
        let table_name = match kind {
            LinkableResourceKind::Host => "Host",
            LinkableResourceKind::DockerHost => "DockerHost",
            LinkableResourceKind::PodmanHost => "PodmanHost",
            LinkableResourceKind::KubernetesCluster => "KubernetesCluster",
            LinkableResourceKind::OpenStackCloud => "OpenStackCloud",
            LinkableResourceKind::NetworkDevice => "NetworkDevice",
            LinkableResourceKind::CloudResource => "CloudResource",
            LinkableResourceKind::Service => "Service",
        };
        let sql = format!(
            r#"SELECT "_id", "name"
               FROM "{table_name}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "_id" = ANY($2)
               LIMIT $3"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(&ids)
            .bind(MAX_ROWS_PER_READ)
            .fetch_all(pool)
            .await
        {
            Ok(rows) => {
                for row in rows {
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let name: String = row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    collector.add(kind, id, name, ConnectionCertainty::Exact);
                }
            }
            Err(error) => {
                tracing::error!(%project_id, ?kind, error = %error, "Security connections: could not read log-source records");
            }
        }
    }
}

async fn match_log_cloud_owners(
    pool: &PgPool,
    project_id: Uuid,
    stamped_ids: &[String],
    collector: &mut LinkCollector,
) {
    if stamped_ids.is_empty() {
        return;
    }
    let lowered: Vec<String> = stamped_ids
        .iter()
        .take(MAX_ROWS_PER_READ as usize)
        .map(|s| s.to_ascii_lowercase())
        .collect();
    match sqlx::query(
        r#"SELECT "_id", "name", "providerResourceId"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND LOWER("providerResourceId") = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&lowered)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let name: String = row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let provider_id: String = row
                    .try_get::<Option<String>, _>("providerResourceId")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if stamped_ids
                    .iter()
                    .any(|stamped| is_log_of_cloud_resource(stamped, &provider_id))
                {
                    let display = if name.is_empty() { provider_id } else { name };
                    collector.add(
                        LinkableResourceKind::CloudResource,
                        id,
                        display,
                        ConnectionCertainty::Exact,
                    );
                }
            }
        }
        Err(error) => {
            tracing::error!(%project_id, error = %error, "Security connections: could not read CloudResource log owners");
        }
    }
}

fn escape_like(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// Resolves exact linkable OneUptime records for `entities` (`SecurityConnections.readEntityLinks`).
pub async fn read_entity_links(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    entities: &[SecurityEntity],
    window: EventConnectionWindow,
) -> Vec<LinkedResource> {
    if entities.is_empty() {
        return Vec::new();
    }
    let lookups = build_lookups(entities);
    let (log_resources, log_cloud_owners) = match clickhouse {
        Some(ch) => (
            find_log_resources_naming(ch, project_id, entities, window).await,
            find_log_cloud_owners_naming(ch, project_id, entities, window).await,
        ),
        None => (Vec::new(), Vec::new()),
    };

    let mut collector = LinkCollector::default();
    match_names(pool, project_id, &lookups, &mut collector).await;
    match_addresses(pool, project_id, &lookups, &mut collector).await;
    match_cloud_resources(pool, project_id, &lookups, &mut collector).await;
    match_log_resources(pool, project_id, &log_resources, &mut collector).await;
    match_log_cloud_owners(pool, project_id, &log_cloud_owners, &mut collector).await;
    collector.exact_sorted()
}

/// Merges a match's own `affected_resources` with what its `entities` name exactly
/// (`SecurityEventAlerting.readMatchAffectedResources`), returning the relation columns
/// (`hosts`, `services`, `kubernetesClusters`, ...) ready for `PgService::create_with`.
pub async fn read_match_affected_resources(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    existing: &Map<String, Value>,
    entities: &[SecurityEntity],
    event_window: Option<EventConnectionWindow>,
) -> Map<String, Value> {
    let mut relations: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    for (relation, val) in existing {
        let Some(items) = val.as_array() else {
            continue;
        };
        for item in items {
            let raw_id = item
                .get("_id")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str);
            if let Some(id) = raw_id.and_then(|s| Uuid::parse_str(s.trim()).ok()) {
                let id_str = id.to_string();
                if seen.insert((relation.clone(), id_str.clone())) {
                    relations.entry(relation.clone()).or_default().push(id_str);
                }
            }
        }
    }

    if !entities.is_empty() {
        let now = Utc::now();
        let window = event_window.unwrap_or_else(|| EventConnectionWindow::around(now, now));
        let linked = read_entity_links(pool, clickhouse, project_id, entities, window).await;
        for record in linked {
            let relation = record.kind.relation_column().to_string();
            let id_str = record.id.to_string();
            if seen.insert((relation.clone(), id_str.clone())) {
                relations.entry(relation).or_default().push(id_str);
            }
        }
    }

    let mut out = Map::new();
    let mut ordered_relations: BTreeSet<String> = BTreeSet::new();
    for (rel, ids) in relations {
        if ids.is_empty() || !ordered_relations.insert(rel.clone()) {
            continue;
        }
        let stubs: Vec<Value> = ids.into_iter().map(|id| json!({ "_id": id })).collect();
        out.insert(rel, Value::Array(stubs));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_name_matching_distinguishes_exact_from_possible() {
        assert_eq!(
            match_host_name(
                "web-1.acme.internal",
                ENTITY_HOST,
                "WEB-1.acme.internal",
                true
            ),
            Some(ConnectionCertainty::Exact)
        );
        assert_eq!(
            match_host_name("web-1", ENTITY_HOST, "web-1.acme.internal", true),
            Some(ConnectionCertainty::Possible)
        );
        assert_eq!(
            match_host_name("web-1", ENTITY_OTHER, "web-1", true),
            Some(ConnectionCertainty::Possible)
        );
        assert_eq!(
            match_host_name("web-1.prod.acme", ENTITY_HOST, "web-1.staging.acme", true),
            None
        );
        assert!(!is_host_name_like("203.0.113.5"));
        assert!(!is_host_name_like("web..acme.internal"));
    }

    #[test]
    fn address_matching_requires_single_public_holder_for_exact() {
        assert_eq!(
            match_address("203.0.113.5", 1),
            Some(ConnectionCertainty::Exact)
        );
        assert_eq!(
            match_address("203.0.113.5", 2),
            Some(ConnectionCertainty::Possible)
        );
        assert_eq!(
            match_address("10.0.1.5", 1),
            Some(ConnectionCertainty::Possible)
        );
        assert_eq!(match_address("127.0.0.1", 1), None);
        assert_eq!(
            canonical_address("::ffff:203.0.113.5").as_deref(),
            Some("203.0.113.5")
        );
    }

    #[test]
    fn resource_id_matching_obeys_provider_case_rules() {
        // AWS ARN is case-sensitive.
        assert_eq!(
            match_resource_id(
                "arn:aws:dynamodb:us-east-1:123456789012:table/Orders",
                "arn:aws:dynamodb:us-east-1:123456789012:table/Orders",
            ),
            Some(ConnectionCertainty::Exact)
        );
        assert_eq!(
            match_resource_id(
                "arn:aws:dynamodb:us-east-1:123456789012:table/Orders",
                "arn:aws:dynamodb:us-east-1:123456789012:table/orders",
            ),
            None
        );
        // Azure resource ID is case-insensitive and strips trailing slashes.
        assert_eq!(
            match_resource_id(
                "/SUBSCRIPTIONS/ABC/resourceGroups/RG/providers/Microsoft.Compute/virtualMachines/vm1/",
                "/subscriptions/abc/resourcegroups/rg/providers/microsoft.compute/virtualmachines/vm1",
            ),
            Some(ConnectionCertainty::Exact)
        );
        // GCP full resource name is case-sensitive.
        assert_eq!(
            match_resource_id(
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/Web1",
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/Web1",
            ),
            Some(ConnectionCertainty::Exact)
        );
        assert_eq!(
            match_resource_id(
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/Web1",
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/web1",
            ),
            None
        );
    }

    #[test]
    fn cloud_endpoints_split_host_names_and_non_local_ips() {
        let val = json!([
            "https://lb.acme.example:443/health",
            "203.0.113.9:8080",
            "127.0.0.1",
            "http://[2001:db8::1]:8443/api"
        ]);
        let (names, addrs) = read_cloud_endpoint_hosts(Some(&val));
        assert_eq!(names, vec!["lb.acme.example"]);
        assert_eq!(addrs, vec!["203.0.113.9", "2001:db8:0:0:0:0:0:1"]);
    }
}
