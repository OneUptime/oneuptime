//! Pure matching, lookup planning, telemetry search, and ClickHouse statement builders for
//! Connected Signals & Resource Security (Node's `SecurityConnectionMatch.ts`,
//! `SecurityTelemetrySearch.ts`, and `SecurityTelemetryStatements.ts`).

use super::{
    parse_clickhouse_date, parse_clickhouse_u64, SecurityConnectionCertainty,
    SecurityConnectionKind, SecurityConnectionReason, SecurityConnectionWindow, SecurityLogOwner,
    SecurityLogResource,
};
use crate::security_entity_risk::score::entity_risk_key;
use crate::security_event_scope::push_event_filter;
use crate::security_protected_addresses::normalize_cloud_host;
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_DATA_STORE, ENTITY_DOMAIN, ENTITY_HOST, ENTITY_OTHER, ENTITY_PROCESS,
    ENTITY_URL, ENTITY_USER,
};
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ParamOptions, Statement};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use ou_security::log_parsers::helpers::{
    get_azure_resource_id_key, get_resource_id_match_key, is_cloud_resource_id_like,
    MAX_RESOURCE_ID_LENGTH,
};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Padding either side of an event's connected signals window (`SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES`).
pub const SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES: i64 = 30;
/// Maximum length of a case's connection window (`SECURITY_CONNECTION_MAX_WINDOW_IN_HOURS`).
pub const SECURITY_CONNECTION_MAX_WINDOW_IN_HOURS: i64 = 24;
/// Maximum entities read in one connection lookup (`SECURITY_CONNECTION_MAX_ENTITIES`).
pub const SECURITY_CONNECTION_MAX_ENTITIES: usize = 50;
/// Maximum addresses/URLs/cloud IDs looked up (`SECURITY_CONNECTION_MAX_ADDRESSES`).
pub const SECURITY_CONNECTION_MAX_ADDRESSES: usize = 10;
/// Maximum connected resources returned (`SECURITY_CONNECTION_MAX_RESOURCES`).
pub const SECURITY_CONNECTION_MAX_RESOURCES: usize = 10;
/// Maximum listed incidents/alerts/monitors/changes/schedules/teams per record (`SECURITY_CONNECTION_MAX_LISTED`).
pub const SECURITY_CONNECTION_MAX_LISTED: usize = 3;
/// Window in days for a resource's Security card (`RESOURCE_SECURITY_WINDOW_IN_DAYS`).
pub const RESOURCE_SECURITY_WINDOW_IN_DAYS: i64 = 7;
/// Maximum open cases listed on a resource's Security card (`RESOURCE_SECURITY_MAX_CASES`).
pub const RESOURCE_SECURITY_MAX_CASES: u32 = 3;

/// Log resource attributes carried onto events read from logs (`SECURITY_LOG_*_ATTRIBUTE`).
pub const SECURITY_LOG_RESOURCE_ID_ATTRIBUTE: &str = "oneuptime.log.resource.id";
/// Log resource type attribute.
pub const SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE: &str = "oneuptime.log.resource.type";
/// Docker host attribute stamped on container log events.
pub const SECURITY_LOG_DOCKER_HOST_ATTRIBUTE: &str = "oneuptime.log.docker.host";
/// Podman host attribute stamped on container log events.
pub const SECURITY_LOG_PODMAN_HOST_ATTRIBUTE: &str = "oneuptime.log.podman.host";
/// Cloud resource attribute stamped on streamed cloud log events.
pub const SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE: &str = "oneuptime.log.cloud.resource_id";
/// Serverless function attribute stamped on function log/span events.
pub const SECURITY_LOG_FUNCTION_ATTRIBUTE: &str = "oneuptime.log.faas.name";
/// Network device ID attribute stamped on syslog lines.
pub const NETWORK_DEVICE_ID_ATTRIBUTE: &str = "networkDevice.id";

/// Maximum DNS host name length (`MAX_HOST_NAME_LENGTH`).
pub const MAX_HOST_NAME_LENGTH: usize = 253;
/// Maximum SMTP email length (`MAX_EMAIL_LENGTH`).
pub const MAX_EMAIL_LENGTH: usize = 254;
/// Maximum URL length (`MAX_URL_LENGTH`).
pub const MAX_URL_LENGTH: usize = 2048;
/// Maximum `faas.name` length (`SECURITY_LOG_FUNCTION_NAME_MAX_LENGTH`).
pub const SECURITY_LOG_FUNCTION_NAME_MAX_LENGTH: usize = 255;
/// Maximum log owners named in a request or event read (`SECURITY_LOG_OWNERS_MAX`).
pub const SECURITY_LOG_OWNERS_MAX: usize = 20;
/// Maximum log resources named in a request (`MAX_REQUEST_LOG_RESOURCES`).
pub const MAX_REQUEST_LOG_RESOURCES: usize = 5;
/// Maximum target hosts read from one monitor (`MONITOR_TARGET_MAX_HOSTS`).
pub const MONITOR_TARGET_MAX_HOSTS: usize = 10;
/// Maximum mention texts searched in monitor steps (`SECURITY_CONNECTION_MAX_MONITOR_MENTIONS`).
pub const SECURITY_CONNECTION_MAX_MONITOR_MENTIONS: usize = 160;

/// Telemetry mentions constants (`SECURITY_TELEMETRY_*`).
pub const SECURITY_TELEMETRY_MAX_VALUES: usize = 10;
/// Maximum sources and places listed per value in one signal (`SECURITY_TELEMETRY_MAX_LISTED`).
pub const SECURITY_TELEMETRY_MAX_LISTED: usize = 3;
/// Maximum sources read per value in ClickHouse (`SECURITY_TELEMETRY_MAX_SOURCES_READ`).
pub const SECURITY_TELEMETRY_MAX_SOURCES_READ: usize = 10;
/// Minimum searchable telemetry value length (`SECURITY_TELEMETRY_MIN_VALUE_LENGTH`).
pub const SECURITY_TELEMETRY_MIN_VALUE_LENGTH: usize = 4;
/// Resource attribute key prefix (`RESOURCE_ATTRIBUTE_PREFIX`).
pub const RESOURCE_ATTRIBUTE_PREFIX: &str = "resource.";
/// Empty string place key representing a log message (`SECURITY_TELEMETRY_MESSAGE_PLACE`).
pub const SECURITY_TELEMETRY_MESSAGE_PLACE: &str = "";
/// Timeout in seconds for security connections / telemetry ClickHouse reads.
pub const SECURITY_TELEMETRY_READ_TIMEOUT_SECS: u32 = 15;
/// Separator between attribute key and held value in ClickHouse `places` map (`PLACE_SEPARATOR`).
pub const PLACE_SEPARATOR: char = '\0';

/// Verdict of matching a security entity value against a OneUptime record (`SecurityConnectionVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecurityConnectionVerdict {
    /// Exact or Possible.
    pub certainty: SecurityConnectionCertainty,
    /// Specific match reason.
    pub reason: SecurityConnectionReason,
}

/// Folds a connection value the one way Security Events compares them (`foldConnectionValue`).
pub fn fold_connection_value(value: &str) -> String {
    entity_risk_key(value)
}

fn is_ascii_letter_or_digit(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// Whether a value has the shape of a host name (`isHostNameLike`).
pub fn is_host_name_like(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.len() > MAX_HOST_NAME_LENGTH {
        return false;
    }
    let bytes = text.as_bytes();
    if !is_ascii_letter_or_digit(bytes[0]) || !is_ascii_letter_or_digit(bytes[bytes.len() - 1]) {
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
        if !is_ascii_letter_or_digit(b) && b != b'-' && b != b'_' {
            return false;
        }
    }
    canonical_address(text).is_none()
}

/// First label of a dotted host name (`getShortHostName`), or `None` for bare names / non-hosts.
pub fn get_short_host_name(value: &str) -> Option<String> {
    let folded = value.trim().to_ascii_lowercase();
    if !is_host_name_like(&folded) {
        return None;
    }
    let dot = folded.find('.')?;
    (dot > 0).then(|| folded[..dot].to_string())
}

/// Matches a security entity value against a record's host/cluster/device name (`matchHostName`).
pub fn match_host_name(
    entity_value: &str,
    entity_type: Option<&str>,
    resource_name: Option<&str>,
    exact_reason: SecurityConnectionReason,
) -> Option<SecurityConnectionVerdict> {
    let entity = fold_connection_value(entity_value);
    let resource = fold_connection_value(resource_name.unwrap_or_default());
    if entity.is_empty() || resource.is_empty() {
        return None;
    }
    if entity == resource {
        if entity_type == Some(ENTITY_OTHER) {
            return Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Possible,
                reason: SecurityConnectionReason::UntypedValue,
            });
        }
        return Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Exact,
            reason: exact_reason,
        });
    }
    if !is_host_name_like(&entity) || !is_host_name_like(&resource) {
        return None;
    }
    let entity_short = get_short_host_name(&entity);
    let resource_short = get_short_host_name(&resource);
    if (entity_short.is_none() && resource_short.as_deref() == Some(entity.as_str()))
        || (resource_short.is_none() && entity_short.as_deref() == Some(resource.as_str()))
    {
        return Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Possible,
            reason: SecurityConnectionReason::ShortHostName,
        });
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
    if at == 0 || Some(at) != text.rfind('@') || at == text.len() - 1 {
        return false;
    }
    if text.bytes().any(|b| b <= 32 || b == 127) {
        return false;
    }
    let domain = &text[at + 1..];
    match domain.find('.') {
        Some(dot) => dot > 0 && dot < domain.len() - 1,
        None => false,
    }
}

/// Matches a security entity value against a project member's email (`matchEmail`).
pub fn match_email(entity_value: &str, email: Option<&str>) -> Option<SecurityConnectionVerdict> {
    let entity = fold_connection_value(entity_value);
    if !is_email_like(&entity) || entity != fold_connection_value(email.unwrap_or_default()) {
        return None;
    }
    Some(SecurityConnectionVerdict {
        certainty: SecurityConnectionCertainty::Exact,
        reason: SecurityConnectionReason::Email,
    })
}

/// Evaluates an address match given how many records hold it (`matchAddress`).
pub fn match_address(address: &str, holder_count: usize) -> Option<SecurityConnectionVerdict> {
    let scope = get_security_address_scope(address)?;
    if scope == SecurityAddressScope::Local || holder_count < 1 {
        return None;
    }
    if holder_count > 1 {
        return Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Possible,
            reason: SecurityConnectionReason::SharedAddress,
        });
    }
    if scope == SecurityAddressScope::Private {
        return Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Possible,
            reason: SecurityConnectionReason::PrivateAddress,
        });
    }
    Some(SecurityConnectionVerdict {
        certainty: SecurityConnectionCertainty::Exact,
        reason: SecurityConnectionReason::Address,
    })
}

/// Reads canonical non-local IP addresses from a comma/space-separated string or list (`readRecordAddresses`).
pub fn read_record_addresses_from_str(text: Option<&str>) -> Vec<String> {
    let parts: Vec<&str> = text.unwrap_or_default().split(',').collect();
    read_record_addresses_from_parts(&parts)
}

/// Reads canonical non-local IP addresses from a slice of strings.
pub fn read_record_addresses_from_parts(parts: &[&str]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut addresses = Vec::new();
    for part in parts {
        for piece in part.split(' ') {
            if let Some(addr) = canonical_address(piece) {
                if get_security_address_scope(&addr) != Some(SecurityAddressScope::Local)
                    && seen.insert(addr.clone())
                {
                    addresses.push(addr);
                }
            }
        }
    }
    addresses
}

/// Whether `record_addresses` reports `address` in any spelling (`recordReportsAddress`).
pub fn record_reports_address(record_addresses: Option<&str>, address: &str) -> bool {
    let Some(wanted) = canonical_address(address) else {
        return false;
    };
    read_record_addresses_from_str(record_addresses).contains(&wanted)
}

/// Whether `value` starts with a URL scheme (`hasUrlScheme`).
pub fn has_url_scheme(value: &str) -> bool {
    let Some(scheme) = value.find("://") else {
        return false;
    };
    if !(2..=16).contains(&scheme) {
        return false;
    }
    for (idx, b) in value.as_bytes()[..scheme].iter().enumerate() {
        let is_letter = b.is_ascii_alphabetic();
        if !is_letter && (idx == 0 || !(b.is_ascii_digit() || matches!(*b, b'+' | b'-' | b'.'))) {
            return false;
        }
    }
    true
}

/// Extracts the normalized host or IP from a URL (`getUrlHost`).
pub fn get_url_host(value: &str) -> Option<String> {
    let text = value.trim();
    if text.is_empty() || text.len() > MAX_URL_LENGTH || !has_url_scheme(text) {
        return None;
    }
    let host = normalize_cloud_host(text);
    if let Some(addr) = canonical_address(&host) {
        return Some(addr);
    }
    is_host_name_like(&host).then_some(host)
}

/// Whether a cloud resource ID is compared case-insensitively (`isCaseInsensitiveResourceId`).
pub fn is_case_insensitive_resource_id(value: &str) -> bool {
    get_azure_resource_id_key(value).is_some()
}

/// Deduplication/matching key for a connection value (`getConnectionValueKey`).
pub fn get_connection_value_key(value: &str) -> String {
    let text = value.trim();
    if is_cloud_resource_id_like(text) {
        get_resource_id_match_key(text)
    } else {
        fold_connection_value(text)
    }
}

/// Matches an entity value against a `CloudResource.providerResourceId` (`matchResourceId`).
pub fn match_resource_id(
    entity_value: &str,
    provider_resource_id: Option<&str>,
) -> Option<SecurityConnectionVerdict> {
    let entity = get_resource_id_match_key(entity_value);
    if !is_cloud_resource_id_like(&entity)
        || entity != get_resource_id_match_key(provider_resource_id.unwrap_or_default())
    {
        return None;
    }
    Some(SecurityConnectionVerdict {
        certainty: SecurityConnectionCertainty::Exact,
        reason: SecurityConnectionReason::ResourceId,
    })
}

/// Whether a stamped log resource ID matches a `CloudResource.providerResourceId` (`isLogOfCloudResource`).
pub fn is_log_of_cloud_resource(stamped_id: &str, provider_resource_id: Option<&str>) -> bool {
    let stamped = get_resource_id_match_key(stamped_id);
    !stamped.is_empty()
        && stamped == get_resource_id_match_key(provider_resource_id.unwrap_or_default())
}

/// Reads normalized cloud endpoint host names and non-local addresses from `cloudEndpoints` JSON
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
        let endpoint = normalize_cloud_host(raw);
        if endpoint.is_empty() {
            continue;
        }
        if let Some(addr) = canonical_address(&endpoint) {
            if get_security_address_scope(&addr) != Some(SecurityAddressScope::Local)
                && !addresses.contains(&addr)
            {
                addresses.push(addr);
            }
        } else if is_host_name_like(&endpoint) && !names.contains(&endpoint) {
            names.push(endpoint);
        }
    }
    (names, addresses)
}

fn monitor_holder(value: Option<&Value>) -> Option<&serde_json::Map<String, Value>> {
    let obj = value?.as_object()?;
    obj.get("data")
        .or_else(|| obj.get("value"))
        .and_then(Value::as_object)
}

fn monitor_step_text(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    if let Some(obj) = value.as_object() {
        if let Some(s) = obj.get("value").and_then(Value::as_str) {
            return s.to_string();
        }
    }
    String::new()
}

fn monitor_setting_text(setting: Option<&Value>, key: &str) -> String {
    setting
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Extracts the hosts and non-local addresses a monitor's steps check (`getMonitorTargetHosts`).
pub fn get_monitor_target_hosts(monitor_steps: Option<&Value>) -> Vec<String> {
    let mut hosts = Vec::new();
    let Some(holder) = monitor_holder(monitor_steps) else {
        return hosts;
    };
    let Some(steps) = holder
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return hosts;
    };
    for step in steps {
        let Some(data) = monitor_holder(Some(step)) else {
            continue;
        };
        let candidates = [
            monitor_step_text(data.get("monitorDestination")),
            monitor_setting_text(data.get("dnsMonitor"), "queryName"),
            monitor_setting_text(data.get("dnssecMonitor"), "domainName"),
            monitor_setting_text(data.get("domainMonitor"), "domainName"),
            monitor_setting_text(data.get("snmpMonitor"), "hostname"),
        ];
        for candidate in candidates {
            if hosts.len() >= MONITOR_TARGET_MAX_HOSTS {
                return hosts;
            }
            let host = normalize_cloud_host(&candidate);
            let target = if let Some(addr) = canonical_address(&host) {
                (get_security_address_scope(&addr) != Some(SecurityAddressScope::Local))
                    .then_some(addr)
            } else {
                is_host_name_like(&host).then_some(host)
            };
            if let Some(target) = target {
                if !hosts.contains(&target) {
                    hosts.push(target);
                }
            }
        }
    }
    hosts
}

/// Matches a security entity against one of a monitor's target hosts (`matchMonitorTarget`).
pub fn match_monitor_target(
    entity_value: &str,
    entity_type: Option<&str>,
    target: &str,
) -> Option<SecurityConnectionVerdict> {
    let trimmed_val = entity_value.trim();
    let is_url = entity_type == Some(ENTITY_URL) || has_url_scheme(trimmed_val);
    let host = if is_url {
        get_url_host(trimmed_val)?
    } else {
        trimmed_val.to_string()
    };
    let target = target.trim();
    if host.is_empty() || target.is_empty() {
        return None;
    }
    let host_addr = canonical_address(&host);
    let target_addr = canonical_address(target);
    if host_addr.is_some() || target_addr.is_some() {
        let addr = host_addr?;
        if Some(&addr) != target_addr.as_ref() {
            return None;
        }
        return match get_security_address_scope(&addr) {
            Some(SecurityAddressScope::Public) => Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Exact,
                reason: SecurityConnectionReason::MonitorTarget,
            }),
            Some(SecurityAddressScope::Private) => Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Possible,
                reason: SecurityConnectionReason::PrivateAddress,
            }),
            _ => None,
        };
    }
    if is_url {
        return (fold_connection_value(&host) == fold_connection_value(target)).then_some(
            SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Exact,
                reason: SecurityConnectionReason::MonitorTarget,
            },
        );
    }
    match_host_name(
        &host,
        entity_type,
        Some(target),
        SecurityConnectionReason::MonitorTarget,
    )
}

/// Lookup plan derived from a set of security entities (`SecurityConnectionLookups`).
#[derive(Debug, Clone, Default)]
pub struct SecurityConnectionLookups {
    /// Folded host/domain/other names.
    pub host_names: Vec<String>,
    /// Original entity for each folded host name.
    pub host_name_entities: HashMap<String, SecurityEntity>,
    /// Exact names and short forms of full names to query.
    pub host_name_query_values: Vec<String>,
    /// Bare names that full names may start with (`<prefix>.`).
    pub host_name_prefixes: Vec<String>,
    /// Canonical non-local IP addresses.
    pub addresses: Vec<String>,
    /// Folded email addresses.
    pub emails: Vec<String>,
    /// Normalized URL hosts.
    pub url_hosts: Vec<String>,
    /// Original URL entity for each URL host.
    pub url_host_entities: HashMap<String, SecurityEntity>,
    /// Cloud resource IDs by match key.
    pub resource_ids: Vec<String>,
    /// All entities actually looked up (candidates for `unmatched`).
    pub looked_up: Vec<SecurityEntity>,
}

fn is_url_value(entity_type: &str, value: &str) -> bool {
    entity_type == ENTITY_URL || (entity_type != ENTITY_USER && has_url_scheme(value))
}

/// Builds the lookup plan for `entities` (`getSecurityConnectionLookups`).
pub fn get_security_connection_lookups(entities: &[SecurityEntity]) -> SecurityConnectionLookups {
    let mut out = SecurityConnectionLookups::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut host_name_set: HashSet<String> = HashSet::new();
    let mut query_value_set: HashSet<String> = HashSet::new();
    let mut prefix_set: HashSet<String> = HashSet::new();
    let mut addr_set: HashSet<String> = HashSet::new();
    let mut email_set: HashSet<String> = HashSet::new();
    let mut url_host_set: HashSet<String> = HashSet::new();
    let mut resource_id_set: HashSet<String> = HashSet::new();

    for entity in entities.iter().take(SECURITY_CONNECTION_MAX_ENTITIES) {
        let value = entity.value.trim();
        if value.is_empty() {
            continue;
        }
        let folded = value.to_lowercase();
        let seen_key = if is_cloud_resource_id_like(value) {
            format!("id:{}", get_resource_id_match_key(value))
        } else {
            folded.clone()
        };
        if seen.contains(&seen_key) {
            continue;
        }

        if let Some(addr) = canonical_address(value) {
            seen.insert(seen_key);
            if get_security_address_scope(&addr) != Some(SecurityAddressScope::Local)
                && addr_set.len() < SECURITY_CONNECTION_MAX_ADDRESSES
                && addr_set.insert(addr.clone())
            {
                out.addresses.push(addr);
                out.looked_up
                    .push(SecurityEntity::new(&entity.entity_type, value));
            }
            continue;
        }

        if is_url_value(&entity.entity_type, value) {
            seen.insert(seen_key);
            if let Some(host) = get_url_host(value) {
                let is_local = canonical_address(&host)
                    .and_then(|a| get_security_address_scope(&a))
                    == Some(SecurityAddressScope::Local);
                if !is_local && url_host_set.len() < SECURITY_CONNECTION_MAX_ADDRESSES {
                    if url_host_set.insert(host.clone()) {
                        out.url_hosts.push(host.clone());
                    }
                    out.url_host_entities
                        .entry(host)
                        .or_insert_with(|| SecurityEntity::new(&entity.entity_type, value));
                    out.looked_up
                        .push(SecurityEntity::new(&entity.entity_type, value));
                }
            }
            continue;
        }

        if entity.entity_type == ENTITY_USER || is_email_like(value) {
            seen.insert(seen_key);
            if is_email_like(value) {
                if email_set.insert(folded.clone()) {
                    out.emails.push(folded);
                }
                out.looked_up
                    .push(SecurityEntity::new(&entity.entity_type, value));
            }
            continue;
        }

        if is_cloud_resource_id_like(value) {
            seen.insert(seen_key);
            if resource_id_set.len() < SECURITY_CONNECTION_MAX_ADDRESSES {
                let key = get_resource_id_match_key(value);
                if resource_id_set.insert(key.clone()) {
                    out.resource_ids.push(key);
                }
                out.looked_up
                    .push(SecurityEntity::new(&entity.entity_type, value));
            }
            continue;
        }

        if matches!(
            entity.entity_type.as_str(),
            ENTITY_HOST | ENTITY_DOMAIN | ENTITY_OTHER
        ) && is_host_name_like(value)
        {
            seen.insert(seen_key);
            if host_name_set.insert(folded.clone()) {
                out.host_names.push(folded.clone());
            }
            out.host_name_entities.insert(
                folded.clone(),
                SecurityEntity::new(&entity.entity_type, value),
            );
            if query_value_set.insert(folded.clone()) {
                out.host_name_query_values.push(folded.clone());
            }
            if let Some(short) = get_short_host_name(&folded) {
                if query_value_set.insert(short.clone()) {
                    out.host_name_query_values.push(short);
                }
            } else if prefix_set.insert(folded.clone()) {
                out.host_name_prefixes.push(folded);
            }
            out.looked_up
                .push(SecurityEntity::new(&entity.entity_type, value));
        }
    }

    out
}

/// Kinds searched for each value category (`SECURITY_CONNECTION_LOOKUP_KINDS`).
pub fn get_lookup_kinds_of(entity: &SecurityEntity) -> &'static [SecurityConnectionKind] {
    const NAME_KINDS: &[SecurityConnectionKind] = &[
        SecurityConnectionKind::Host,
        SecurityConnectionKind::DockerHost,
        SecurityConnectionKind::PodmanHost,
        SecurityConnectionKind::KubernetesCluster,
        SecurityConnectionKind::OpenStackCloud,
        SecurityConnectionKind::NetworkDevice,
        SecurityConnectionKind::CloudResource,
        SecurityConnectionKind::Monitor,
    ];
    const ADDRESS_KINDS: &[SecurityConnectionKind] = &[
        SecurityConnectionKind::Host,
        SecurityConnectionKind::NetworkDevice,
        SecurityConnectionKind::CloudResource,
        SecurityConnectionKind::Monitor,
    ];
    const EMAIL_KINDS: &[SecurityConnectionKind] = &[SecurityConnectionKind::User];
    const URL_KINDS: &[SecurityConnectionKind] = &[SecurityConnectionKind::Monitor];
    const RESOURCE_ID_KINDS: &[SecurityConnectionKind] = &[SecurityConnectionKind::CloudResource];

    let value = entity.value.trim();
    if canonical_address(value).is_some() {
        return ADDRESS_KINDS;
    }
    if is_url_value(&entity.entity_type, value) {
        return URL_KINDS;
    }
    if entity.entity_type == ENTITY_USER || is_email_like(value) {
        return EMAIL_KINDS;
    }
    if is_cloud_resource_id_like(value) {
        return RESOURCE_ID_KINDS;
    }
    NAME_KINDS
}

/// Whether `entity` was searched among every kind of record it could match (`wasLookedUpEverywhere`).
pub fn was_looked_up_everywhere(
    entity: &SecurityEntity,
    unsure_kinds: &HashSet<SecurityConnectionKind>,
) -> bool {
    !get_lookup_kinds_of(entity)
        .iter()
        .any(|kind| unsure_kinds.contains(kind))
}

/// Builds monitor-step mention substrings (`getMonitorMentionTexts`).
pub fn get_monitor_mention_texts(lookups: &SecurityConnectionLookups) -> Vec<String> {
    let mut texts: Vec<String> = Vec::new();
    let push_candidates = |texts: &mut Vec<String>, candidates: &[String]| {
        for value in candidates {
            let folded = value.trim().to_lowercase();
            if !folded.is_empty()
                && !texts.contains(&folded)
                && texts.len() < SECURITY_CONNECTION_MAX_MONITOR_MENTIONS
            {
                texts.push(folded);
            }
        }
    };
    let add_host = |texts: &mut Vec<String>, host: &str| {
        push_candidates(
            texts,
            &[
                format!("\"{host}\""),
                format!("//{host}"),
                format!("@{host}"),
            ],
        );
    };

    for host_name in &lookups.host_names {
        add_host(&mut texts, host_name);
        if get_short_host_name(host_name).is_none() {
            push_candidates(
                &mut texts,
                &[
                    format!("\"{host_name}."),
                    format!("//{host_name}."),
                    format!("@{host_name}."),
                ],
            );
        }
    }

    for host in &lookups.url_hosts {
        if canonical_address(host).is_some_and(|a| a.contains(':')) {
            push_candidates(&mut texts, &[format!("\"{host}\""), format!("[{host}]")]);
        } else {
            add_host(&mut texts, host);
        }
    }

    for address in &lookups.addresses {
        let mut spellings = vec![address.clone()];
        for entity in &lookups.looked_up {
            if canonical_address(&entity.value).as_deref() == Some(address.as_str()) {
                spellings.push(entity.value.clone());
            }
        }
        for spelling in &spellings {
            if address.contains(':') {
                push_candidates(
                    &mut texts,
                    &[format!("\"{spelling}\""), format!("[{spelling}]")],
                );
            } else {
                add_host(&mut texts, spelling);
            }
        }
    }

    for host_name in &lookups.host_names {
        if let Some(short) = get_short_host_name(host_name) {
            push_candidates(
                &mut texts,
                &[
                    format!("\"{short}\""),
                    format!("//{short}/"),
                    format!("//{short}:"),
                    format!("//{short}\""),
                ],
            );
        }
    }

    texts
}

/// Clamps `time` to `now`, never earlier than `earliest` (`clampToNow`).
fn clamp_to_now(time: DateTime<Utc>, now: DateTime<Utc>, earliest: DateTime<Utc>) -> DateTime<Utc> {
    if time <= now {
        time
    } else {
        now.max(earliest)
    }
}

/// Window around a single event (`getEventConnectionWindow`): ±30 minutes, capped at `now`.
pub fn get_event_connection_window(
    time: DateTime<Utc>,
    now: DateTime<Utc>,
) -> SecurityConnectionWindow {
    SecurityConnectionWindow {
        start: time - Duration::minutes(SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES),
        end: clamp_to_now(
            time + Duration::minutes(SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES),
            now,
            time,
        ),
    }
}

/// Window around a case (`getCaseConnectionWindow`): ±30 minutes around first/last detection,
/// capped at 24h and never later than `now`.
pub fn get_case_connection_window(
    first_detected_at: Option<DateTime<Utc>>,
    last_detected_at: Option<DateTime<Utc>>,
    created_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> SecurityConnectionWindow {
    let last = last_detected_at
        .or(first_detected_at)
        .or(created_at)
        .unwrap_or(now);
    let first = first_detected_at.unwrap_or(last);
    let end = clamp_to_now(
        last + Duration::minutes(SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES),
        now,
        last,
    );
    let earliest = end - Duration::hours(SECURITY_CONNECTION_MAX_WINDOW_IN_HOURS);
    let raw_start =
        first.min(last) - Duration::minutes(SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES);
    SecurityConnectionWindow {
        start: raw_start.max(earliest),
        end,
    }
}

/// Reads trusted log owners from untrusted request JSON (`readSecurityLogOwners`).
pub fn read_security_log_owners_from_json(value: Option<&Value>) -> Vec<SecurityLogOwner> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut owners = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if owners.len() >= SECURITY_LOG_OWNERS_MAX {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(kind) = obj
            .get("kind")
            .and_then(Value::as_str)
            .and_then(SecurityConnectionKind::parse)
        else {
            continue;
        };
        if !matches!(
            kind,
            SecurityConnectionKind::CloudResource | SecurityConnectionKind::ServerlessFunction
        ) {
            continue;
        }
        let text = obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let limit = if kind == SecurityConnectionKind::CloudResource {
            MAX_RESOURCE_ID_LENGTH
        } else {
            SECURITY_LOG_FUNCTION_NAME_MAX_LENGTH
        };
        if text.is_empty() || text.len() > limit {
            continue;
        }
        let key = format!(
            "{}|{}",
            kind.as_str(),
            if kind == SecurityConnectionKind::CloudResource {
                get_resource_id_match_key(text)
            } else {
                text.to_string()
            }
        );
        if seen.insert(key) {
            owners.push(SecurityLogOwner {
                kind,
                value: text.to_string(),
            });
        }
    }
    owners
}

/// Deduplicates and caps already-typed log owners (`readSecurityLogOwners`).
pub fn dedupe_security_log_owners(owners: Vec<SecurityLogOwner>) -> Vec<SecurityLogOwner> {
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    for owner in owners {
        if kept.len() >= SECURITY_LOG_OWNERS_MAX {
            break;
        }
        if !matches!(
            owner.kind,
            SecurityConnectionKind::CloudResource | SecurityConnectionKind::ServerlessFunction
        ) {
            continue;
        }
        let text = owner.value.trim();
        let limit = if owner.kind == SecurityConnectionKind::CloudResource {
            MAX_RESOURCE_ID_LENGTH
        } else {
            SECURITY_LOG_FUNCTION_NAME_MAX_LENGTH
        };
        if text.is_empty() || text.len() > limit {
            continue;
        }
        let key = format!(
            "{}|{}",
            owner.kind.as_str(),
            if owner.kind == SecurityConnectionKind::CloudResource {
                get_resource_id_match_key(text)
            } else {
                text.to_string()
            }
        );
        if seen.insert(key) {
            kept.push(SecurityLogOwner {
                kind: owner.kind,
                value: text.to_string(),
            });
        }
    }
    kept
}

/// Computes exact identities for a record (`getRecordSecurityValues`).
pub fn get_record_security_values(names: &[Option<&str>], addresses: &[&str]) -> Vec<String> {
    let mut values = Vec::new();
    let mut seen = HashSet::new();
    for name in names {
        let trimmed = name.unwrap_or_default().trim();
        let folded = trimmed.to_lowercase();
        let is_resource_id = is_cloud_resource_id_like(&folded);
        let max_len = if is_resource_id {
            MAX_RESOURCE_ID_LENGTH
        } else {
            MAX_EMAIL_LENGTH
        };
        if folded.is_empty() || folded.len() > max_len || !seen.insert(folded.clone()) {
            continue;
        }
        values.push(if is_resource_id {
            trimmed.to_string()
        } else {
            folded
        });
    }
    for addr in read_record_addresses_from_parts(addresses) {
        if get_security_address_scope(&addr) == Some(SecurityAddressScope::Public)
            && seen.insert(addr.clone())
        {
            values.push(addr);
        }
    }
    values
}

/// Spellings searched in ClickHouse `observables` (`getObservableSearchValues`).
pub fn get_observable_search_values(values: &[String], limit: usize) -> Vec<String> {
    let mut spellings = Vec::new();
    let mut seen = HashSet::new();
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_resource_id = is_cloud_resource_id_like(trimmed);
        let is_case_insensitive_id = is_resource_id && is_case_insensitive_resource_id(trimmed);
        let candidates: Vec<String> = if is_case_insensitive_id {
            vec![
                get_resource_id_match_key(trimmed),
                trimmed.to_string(),
                trimmed.to_uppercase(),
            ]
        } else if is_resource_id {
            vec![trimmed.to_string()]
        } else {
            vec![
                trimmed.to_string(),
                trimmed.to_lowercase(),
                trimmed.to_uppercase(),
            ]
        };
        for spelling in candidates {
            if spellings.len() >= limit {
                return spellings;
            }
            if seen.insert(spelling.clone()) {
                spellings.push(spelling);
            }
        }
    }
    spellings
}

/// Attribute values searched for a record's own log attribute (`getLogAttributeSearchValues`).
pub fn get_log_attribute_search_values(key: &str, value: &str) -> Vec<String> {
    if key == SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE && is_case_insensitive_resource_id(value) {
        get_observable_search_values(&[value.to_string()], SECURITY_CONNECTION_MAX_ENTITIES)
    } else {
        vec![value.to_string()]
    }
}

// ============================================================================
// Telemetry Search (`SecurityTelemetrySearch.ts` + `SecurityTelemetryStatements.ts`)
// ============================================================================

/// Shape of a telemetry search value (`SecurityTelemetryValueShape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityTelemetryValueShape {
    /// IPv4 address.
    Ipv4Address,
    /// IPv6 address.
    Ipv6Address,
    /// Full host/domain name.
    Name,
    /// Email address.
    Email,
    /// URL.
    Url,
    /// Cloud resource ID.
    ResourceId,
    /// File hash (MD5/SHA-1/SHA-256/SHA-512).
    Hash,
}

/// One entity prepared for ClickHouse telemetry search (`SecurityTelemetrySearchValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityTelemetrySearchValue {
    /// Original entity.
    pub entity: SecurityEntity,
    /// Detected value shape.
    pub shape: SecurityTelemetryValueShape,
    /// Lowercase prefilter substrings for log bodies.
    pub needles: Vec<String>,
    /// RE2 pattern matching the value whole in log bodies.
    pub message_pattern: String,
    /// Exact attribute spellings to match.
    pub spellings: Vec<String>,
}

/// Prepared telemetry search (`SecurityTelemetrySearch`).
#[derive(Debug, Clone, Default)]
pub struct SecurityTelemetrySearch {
    /// Up to `SECURITY_TELEMETRY_MAX_VALUES` searchable values.
    pub values: Vec<SecurityTelemetrySearchValue>,
    /// True if additional searchable values exceeded the cap.
    pub has_more_values: bool,
}

/// One place (message or attribute key) where a value was seen (`SecurityTelemetryPlaceJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityTelemetryPlaceJson {
    /// `""` for message body, or attribute key.
    pub key: String,
    /// Number of matching rows.
    pub count: u64,
    /// Most frequent spelling held in the attribute (omitted for message).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Printable ASCII without whitespace (`isTelemetrySearchText`).
pub fn is_telemetry_search_text(value: &str) -> bool {
    if value.len() < SECURITY_TELEMETRY_MIN_VALUE_LENGTH || value.len() > MAX_URL_LENGTH {
        return false;
    }
    value.bytes().all(|b| b > 32 && b < 127)
}

/// MD5, SHA-1, SHA-256, or SHA-512 hex digest (`isFileHashLike`).
pub fn is_file_hash_like(value: &str) -> bool {
    let text = value.trim();
    matches!(text.len(), 32 | 40 | 64 | 128) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Full host or domain name with a dot and TLD >= 2 chars containing a letter (`isFullHostName`).
pub fn is_full_host_name(value: &str) -> bool {
    let text = value.trim();
    if !is_host_name_like(text) || text.len() > MAX_HOST_NAME_LENGTH {
        return false;
    }
    let Some(dot) = text.rfind('.') else {
        return false;
    };
    if dot == 0 || text.len() - dot - 1 < 2 {
        return false;
    }
    text.as_bytes()[dot + 1..]
        .iter()
        .any(u8::is_ascii_alphabetic)
}

/// Compresses an 8-group canonical IPv6 address per RFC 5952 (`getShortIpv6Address`).
pub fn get_short_ipv6_address(canonical: &str) -> String {
    let groups: Vec<&str> = canonical.split(':').collect();
    if groups.len() != 8 {
        return canonical.to_string();
    }
    let mut best_start: Option<usize> = None;
    let mut best_len: usize = 0;
    let mut run_start: Option<usize> = None;

    for idx in 0..=groups.len() {
        if idx < groups.len() && groups[idx] == "0" {
            if run_start.is_none() {
                run_start = Some(idx);
            }
            continue;
        }
        if let Some(start) = run_start.take() {
            let len = idx - start;
            if len >= 2 && len > best_len {
                best_start = Some(start);
                best_len = len;
            }
        }
    }

    let Some(start) = best_start else {
        return groups.join(":");
    };
    format!(
        "{}::{}",
        groups[..start].join(":"),
        groups[start + best_len..].join(":")
    )
}

fn is_url_on_a_machine(value: &str) -> bool {
    let Some(host) = get_url_host(value) else {
        return true;
    };
    if let Some(addr) = canonical_address(&host) {
        return get_security_address_scope(&addr) != Some(SecurityAddressScope::Local);
    }
    host != "localhost" && !host.ends_with(".localhost")
}

/// Determines the telemetry search shape for `entity` (`getTelemetryValueShape`).
pub fn get_telemetry_value_shape(entity: &SecurityEntity) -> Option<SecurityTelemetryValueShape> {
    let value = entity.value.trim();
    if !is_telemetry_search_text(value)
        || matches!(
            entity.entity_type.as_str(),
            ENTITY_PROCESS | ENTITY_DATA_STORE
        )
    {
        return None;
    }
    if let Some(addr) = canonical_address(value) {
        if get_security_address_scope(&addr) == Some(SecurityAddressScope::Local) {
            return None;
        }
        return Some(if addr.contains(':') {
            SecurityTelemetryValueShape::Ipv6Address
        } else {
            SecurityTelemetryValueShape::Ipv4Address
        });
    }
    let is_url_shaped = entity.entity_type == ENTITY_URL
        || (entity.entity_type != ENTITY_USER && get_url_host(value).is_some());
    if is_url_shaped {
        return is_url_on_a_machine(value).then_some(SecurityTelemetryValueShape::Url);
    }
    if is_email_like(value) {
        return (value.len() <= MAX_EMAIL_LENGTH).then_some(SecurityTelemetryValueShape::Email);
    }
    if entity.entity_type == ENTITY_USER {
        return None;
    }
    if is_cloud_resource_id_like(value) {
        return (value.len() <= MAX_RESOURCE_ID_LENGTH)
            .then_some(SecurityTelemetryValueShape::ResourceId);
    }
    if is_file_hash_like(value) {
        return Some(SecurityTelemetryValueShape::Hash);
    }
    if matches!(
        entity.entity_type.as_str(),
        ENTITY_HOST | ENTITY_DOMAIN | ENTITY_OTHER
    ) && is_full_host_name(value)
    {
        return Some(SecurityTelemetryValueShape::Name);
    }
    None
}

fn unique_non_empty(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for v in values {
        if !v.is_empty() && seen.insert(v.clone()) {
            out.push(v);
        }
    }
    out
}

/// Attribute spellings to compare exactly (`getTelemetryAttributeSpellings`).
pub fn get_telemetry_attribute_spellings(
    value: &str,
    shape: SecurityTelemetryValueShape,
) -> Vec<String> {
    let text = value.trim().to_string();
    match shape {
        SecurityTelemetryValueShape::Ipv4Address => unique_non_empty(vec![
            text.clone(),
            canonical_address(&text).unwrap_or_default(),
        ]),
        SecurityTelemetryValueShape::Ipv6Address => {
            let canonical = canonical_address(&text).unwrap_or_default();
            let short = if canonical.is_empty() {
                String::new()
            } else {
                get_short_ipv6_address(&canonical)
            };
            unique_non_empty(vec![text.clone(), text.to_lowercase(), short])
        }
        SecurityTelemetryValueShape::Name | SecurityTelemetryValueShape::Hash => {
            unique_non_empty(vec![text.clone(), text.to_lowercase(), text.to_uppercase()])
        }
        SecurityTelemetryValueShape::Email
        | SecurityTelemetryValueShape::Url
        | SecurityTelemetryValueShape::ResourceId => {
            unique_non_empty(vec![text.clone(), text.to_lowercase()])
        }
    }
}

/// Lowercase message prefilter needles (`getTelemetryMessageNeedles`).
pub fn get_telemetry_message_needles(
    value: &str,
    shape: SecurityTelemetryValueShape,
) -> Vec<String> {
    unique_non_empty(
        get_telemetry_attribute_spellings(value, shape)
            .into_iter()
            .map(|s| s.to_lowercase())
            .collect(),
    )
}

fn escape_re2(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Builds the RE2 whole-value message pattern (`getTelemetryMessagePattern`).
pub fn get_telemetry_message_pattern(value: &str, shape: SecurityTelemetryValueShape) -> String {
    let needles = get_telemetry_message_needles(value, shape);
    let run_on = if shape == SecurityTelemetryValueShape::Ipv6Address {
        "0-9A-Za-z_:.-"
    } else {
        "0-9A-Za-z_.-"
    };
    let text = value.trim();
    let bytes = text.as_bytes();
    let starts_with_word = bytes.first().is_some_and(|b| is_word_byte(*b));
    let ends_with_word = bytes.last().is_some_and(|b| is_word_byte(*b));
    let before = if starts_with_word {
        format!("(?:^|[^{run_on}])")
    } else {
        String::new()
    };
    let after = if ends_with_word {
        format!("(?:$|[^{run_on}]|\\.(?:$|[^0-9A-Za-z_-]))")
    } else {
        String::new()
    };
    let escaped: Vec<String> = needles.iter().map(|n| escape_re2(n)).collect();
    format!("(?i){before}(?:{}){after}", escaped.join("|"))
}

/// Prepares the searchable values from `entities` (`getTelemetrySearchValues`).
pub fn get_telemetry_search_values(entities: &[SecurityEntity]) -> SecurityTelemetrySearch {
    let mut values = Vec::new();
    let mut seen = HashSet::new();
    let mut has_more_values = false;

    for entity in entities {
        let Some(shape) = get_telemetry_value_shape(entity) else {
            continue;
        };
        let value = entity.value.trim();
        let key = match shape {
            SecurityTelemetryValueShape::Ipv4Address | SecurityTelemetryValueShape::Ipv6Address => {
                canonical_address(value).unwrap_or_else(|| value.to_lowercase())
            }
            _ => value.to_lowercase(),
        };
        if !seen.insert(key) {
            continue;
        }
        if values.len() >= SECURITY_TELEMETRY_MAX_VALUES {
            has_more_values = true;
            break;
        }
        values.push(SecurityTelemetrySearchValue {
            entity: SecurityEntity::new(&entity.entity_type, value),
            shape,
            needles: get_telemetry_message_needles(value, shape),
            message_pattern: get_telemetry_message_pattern(value, shape),
            spellings: get_telemetry_attribute_spellings(value, shape),
        });
    }

    SecurityTelemetrySearch {
        values,
        has_more_values,
    }
}

/// Orders and truncates places where a value appeared (`getTelemetryPlaces`).
pub fn get_telemetry_places(
    message_count: u64,
    attribute_keys: &[(String, u64, String)],
) -> Vec<SecurityTelemetryPlaceJson> {
    let mut places = Vec::new();
    if message_count > 0 {
        places.push(SecurityTelemetryPlaceJson {
            key: SECURITY_TELEMETRY_MESSAGE_PLACE.to_string(),
            count: message_count,
            value: None,
        });
    }
    for (key, count, held) in attribute_keys {
        if !key.is_empty() && *count > 0 && !key.starts_with(RESOURCE_ATTRIBUTE_PREFIX) {
            places.push(SecurityTelemetryPlaceJson {
                key: key.clone(),
                count: *count,
                value: (!held.is_empty()).then(|| held.clone()),
            });
        }
    }
    places.sort_by(|a, b| {
        b.count.cmp(&a.count).then_with(|| {
            if a.key == SECURITY_TELEMETRY_MESSAGE_PLACE
                && b.key != SECURITY_TELEMETRY_MESSAGE_PLACE
            {
                std::cmp::Ordering::Less
            } else if b.key == SECURITY_TELEMETRY_MESSAGE_PLACE
                && a.key != SECURITY_TELEMETRY_MESSAGE_PLACE
            {
                std::cmp::Ordering::Greater
            } else {
                a.key.cmp(&b.key)
            }
        })
    });
    places.truncate(SECURITY_TELEMETRY_MAX_LISTED);
    places
}

/// Which telemetry table is searched (`SecurityTelemetryTable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityTelemetryTable {
    /// `LogItemV3` (uses `body` and `time`).
    Logs,
    /// `SpanItemV3` (uses `attributes` and `startTime`).
    Spans,
}

fn is_plain_ident(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn push_attributes_holding(stmt: &mut Statement, value: &SecurityTelemetrySearchValue) {
    let push_holding = |s: &mut Statement| {
        s.push_sql("mapFilter((mentionKey, mentionValue) -> NOT startsWith(mentionKey, ");
        s.push_param(ChParamType::String, RESOURCE_ATTRIBUTE_PREFIX);
        s.push_sql(") AND has(");
        s.push_text_array_param(&value.spellings, ParamOptions::keep_out_of_plan());
        s.push_sql(", mentionValue), attributes)");
    };
    stmt.push_sql("arrayMap((mentionKey, mentionValue) -> concat(mentionKey, char(0), mentionValue), mapKeys(");
    push_holding(stmt);
    stmt.push_sql("), mapValues(");
    push_holding(stmt);
    stmt.push_sql("))");
}

fn push_hit_tuple(
    stmt: &mut Statement,
    value: &SecurityTelemetrySearchValue,
    index: usize,
    table: SecurityTelemetryTable,
) {
    stmt.push_sql("tuple(toUInt8(");
    stmt.push_param(ChParamType::Int64, index.to_string());
    stmt.push_sql("), ");
    if table == SecurityTelemetryTable::Logs {
        stmt.push_sql("toUInt8(match(ifNull(body, ''), ");
        stmt.push_text_param(&value.message_pattern, ParamOptions::keep_out_of_plan());
        stmt.push_sql(")), ");
    } else {
        stmt.push_sql("toUInt8(0), ");
    }
    push_attributes_holding(stmt, value);
    stmt.push_sql(")");
}

/// Builds the ClickHouse mentions statement keeping every searched value out of ClickHouse plans
/// (`buildSecurityTelemetryMentionsStatement`, `#11623`).
pub fn build_security_telemetry_mentions_statement(
    table: SecurityTelemetryTable,
    database_name: &str,
    table_name: &str,
    project_id: Uuid,
    window: SecurityConnectionWindow,
    values: &[SecurityTelemetrySearchValue],
    service_filter: &TelemetryServiceFilter,
) -> Result<Option<Statement>, String> {
    if values.is_empty() {
        return Ok(None);
    }
    if !is_plain_ident(database_name) {
        return Err(format!("Invalid database name: {database_name}"));
    }
    if !is_plain_ident(table_name) {
        return Err(format!("Invalid table name: {table_name}"));
    }

    let is_logs = table == SecurityTelemetryTable::Logs;
    let time_col = if is_logs { "time" } else { "startTime" };

    let mut stmt = Statement::new();
    let head = format!(
        "SELECT valueIndex, sum(hitCount) AS totalCount, sum(messageCount) AS messageTotal, \
         max(lastSeen) AS lastSeenAt, count() AS sourceCount, \
         arraySlice(arrayReverseSort(groupArray(tuple(hitCount, resourceType, resourceId))), 1, {SECURITY_TELEMETRY_MAX_SOURCES_READ}) AS sources, \
         sumMap(tupleElement(keyCounts, 1), tupleElement(keyCounts, 2)) AS places \
         FROM (SELECT tupleElement(hit, 1) AS valueIndex, toString(primaryEntityType) AS resourceType, \
         toString(primaryEntityId) AS resourceId, count() AS hitCount, \
         countIf(tupleElement(hit, 2) = 1) AS messageCount, max({time_col}) AS lastSeen, \
         sumMap(tupleElement(hit, 3), arrayWithConstant(length(tupleElement(hit, 3)), toUInt64(1))) AS keyCounts \
         FROM {database_name}.{table_name} \
         ARRAY JOIN arrayFilter(namedValue -> tupleElement(namedValue, 2) = 1 OR length(tupleElement(namedValue, 3)) > 0, ["
    );
    stmt.push_sql(&head);

    for (position, value) in values.iter().enumerate() {
        if position > 0 {
            stmt.push_sql(", ");
        }
        push_hit_tuple(&mut stmt, value, position + 1, table);
    }

    stmt.push_sql("]) AS hit WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    let time_ge = format!(" AND {time_col} >= ");
    stmt.push_sql(&time_ge);
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.start),
    );
    let time_le = format!(" AND {time_col} <= ");
    stmt.push_sql(&time_le);
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.end),
    );
    stmt.push_sql(" AND (");

    if is_logs {
        let needles = unique_non_empty(values.iter().flat_map(|v| v.needles.clone()).collect());
        stmt.push_sql("multiSearchAnyCaseInsensitive(ifNull(body, ''), ");
        stmt.push_text_array_param(&needles, ParamOptions::keep_out_of_plan());
        stmt.push_sql(") OR ");
    }

    let spellings = unique_non_empty(values.iter().flat_map(|v| v.spellings.clone()).collect());
    stmt.push_sql("hasAny(mapValues(attributes), ");
    stmt.push_text_array_param(
        &spellings,
        if is_logs {
            ParamOptions::keep_out_of_plan()
        } else {
            ParamOptions::read_by_index()
        },
    );
    stmt.push_sql("))");

    push_event_filter(&mut stmt, service_filter);
    stmt.push_sql(
        " GROUP BY valueIndex, resourceType, resourceId) GROUP BY valueIndex ORDER BY valueIndex ASC",
    );

    Ok(Some(stmt))
}

/// One parsed row returned by ClickHouse for a searched value (`SecurityTelemetryMentionRow`).
#[derive(Debug, Clone)]
pub struct SecurityTelemetryMentionRow {
    /// 1-based index into `values`.
    pub value_index: usize,
    /// Total matching rows.
    pub count: u64,
    /// Matching log bodies (0 for spans).
    pub message_count: u64,
    /// Latest timestamp seen.
    pub last_seen: Option<DateTime<Utc>>,
    /// Distinct source records sending matching rows.
    pub source_count: u64,
    /// Top sources `(serviceType, resourceId, hitCount)`.
    pub sources: Vec<(String, String, u64)>,
    /// Matched attribute keys `(key, totalCount, mostFrequentSpelling)`.
    pub attribute_keys: Vec<(String, u64, String)>,
}

fn read_ch_tuple(value: Option<&Value>) -> Vec<&Value> {
    match value {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(Value::Object(map)) => {
            let mut entries: Vec<(usize, &Value)> = map
                .iter()
                .filter_map(|(k, v)| k.parse::<usize>().ok().map(|n| (n, v)))
                .collect();
            entries.sort_by_key(|(idx, _)| *idx);
            entries.into_iter().map(|(_, v)| v).collect()
        }
        _ => Vec::new(),
    }
}

/// Parses one row of ClickHouse's telemetry mentions answer (`readSecurityTelemetryMentionRow`).
pub fn read_security_telemetry_mention_row(
    row: &Value,
    value_count: usize,
) -> Option<SecurityTelemetryMentionRow> {
    let obj = row.as_object()?;
    let value_index = usize::try_from(parse_clickhouse_u64(obj.get("valueIndex"))).ok()?;
    let count = parse_clickhouse_u64(obj.get("totalCount"));
    if value_index < 1 || value_index > value_count || count == 0 {
        return None;
    }

    let mut sources = Vec::new();
    if let Some(raw_sources) = obj.get("sources").and_then(Value::as_array) {
        for raw in raw_sources {
            let tuple = read_ch_tuple(Some(raw));
            if tuple.len() < 3 {
                continue;
            }
            let hit_count = parse_clickhouse_u64(Some(tuple[0]));
            let res_type = tuple[1].as_str().map(str::trim).unwrap_or_default();
            let res_id = tuple[2].as_str().map(str::trim).unwrap_or_default();
            if Uuid::parse_str(res_id).is_ok() {
                sources.push((res_type.to_string(), res_id.to_string(), hit_count));
            }
        }
    }

    let places_tuple = read_ch_tuple(obj.get("places"));
    let mut by_key: HashMap<String, HashMap<String, u64>> = HashMap::new();
    if places_tuple.len() >= 2 {
        if let (Some(place_keys), Some(place_counts)) =
            (places_tuple[0].as_array(), places_tuple[1].as_array())
        {
            for (idx, place) in place_keys.iter().enumerate() {
                let place_count = parse_clickhouse_u64(place_counts.get(idx));
                let Some(place_str) = place.as_str() else {
                    continue;
                };
                let Some(sep) = place_str.rfind(PLACE_SEPARATOR) else {
                    continue;
                };
                if sep == 0 || place_count == 0 {
                    continue;
                }
                let key = &place_str[..sep];
                let held = &place_str[sep + PLACE_SEPARATOR.len_utf8()..];
                let entry = by_key.entry(key.to_string()).or_default();
                *entry.entry(held.to_string()).or_insert(0) += place_count;
            }
        }
    }

    let attribute_keys = by_key
        .into_iter()
        .map(|(key, spellings)| {
            let mut total = 0u64;
            let mut best_spelling = String::new();
            let mut best_count: i128 = -1;
            for (spelling, spelling_count) in spellings {
                total = total.saturating_add(spelling_count);
                if i128::from(spelling_count) > best_count {
                    best_spelling = spelling;
                    best_count = i128::from(spelling_count);
                }
            }
            (key, total, best_spelling)
        })
        .collect();

    let message_count = count.min(parse_clickhouse_u64(obj.get("messageTotal")));
    let source_count =
        parse_clickhouse_u64(obj.get("sourceCount")).max(u64::try_from(sources.len()).unwrap_or(0));

    Some(SecurityTelemetryMentionRow {
        value_index,
        count,
        message_count,
        last_seen: parse_clickhouse_date(obj.get("lastSeenAt")),
        source_count,
        sources,
        attribute_keys,
    })
}

/// Parses log resources from an untrusted request body (`readLogResources`).
pub fn read_log_resources_from_json(
    value: Option<&Value>,
    kind_of: fn(&str) -> Option<SecurityConnectionKind>,
) -> Vec<SecurityLogResource> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut resources = Vec::new();
    for item in items {
        if resources.len() >= MAX_REQUEST_LOG_RESOURCES {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(res_type) = obj.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        if kind_of(res_type).is_some() && Uuid::parse_str(id).is_ok() {
            resources.push(SecurityLogResource {
                resource_type: res_type.to_string(),
                id: id.to_string(),
            });
        }
    }
    resources
}

#[cfg(test)]
#[path = "match_rules_tests.rs"]
mod match_rules_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_signals::entities::{
        ENTITY_DOMAIN, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_URL, ENTITY_USER,
    };
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn host_short_name_and_address_matching_matches_node_rules() {
        assert_eq!(
            get_short_host_name("api-1.prod.example.com"),
            Some("api-1".to_string())
        );
        assert_eq!(get_short_host_name("203.0.113.7"), None);
        assert_eq!(get_short_host_name("db"), None);
        assert_eq!(get_short_host_name("a.example.com"), Some("a".to_string()));

        let entities = vec![
            SecurityEntity::new(ENTITY_HOST, "api-1.prod.example.com"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "2001:0db8:0000:0000::1"),
            SecurityEntity::new(ENTITY_URL, "https://Checkout.Example.com:8443/pay?x=1"),
            SecurityEntity::new(ENTITY_USER, "Alice@Example.com"),
            SecurityEntity::new(ENTITY_DOMAIN, "payments.example.com"),
        ];
        let lookups = get_security_connection_lookups(&entities);
        assert!(lookups
            .host_names
            .contains(&"api-1.prod.example.com".to_string()));
        assert!(lookups
            .host_name_query_values
            .contains(&"api-1".to_string()));
        assert!(lookups
            .addresses
            .contains(&"2001:db8:0:0:0:0:0:1".to_string()));
        assert!(lookups
            .url_hosts
            .contains(&"checkout.example.com".to_string()));
        assert!(lookups
            .host_names
            .contains(&"payments.example.com".to_string()));
        assert!(lookups.emails.contains(&"alice@example.com".to_string()));

        assert_eq!(
            match_host_name(
                "api-1.prod.example.com",
                Some(ENTITY_HOST),
                Some("api-1.prod.example.com"),
                SecurityConnectionReason::HostName
            ),
            Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Exact,
                reason: SecurityConnectionReason::HostName,
            })
        );
        assert_eq!(
            match_host_name(
                "api-1.prod.example.com",
                Some(ENTITY_HOST),
                Some("api-1"),
                SecurityConnectionReason::HostName
            ),
            Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Possible,
                reason: SecurityConnectionReason::ShortHostName,
            })
        );
        assert_eq!(
            match_email("Alice@Example.com", Some("alice@example.com")),
            Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Exact,
                reason: SecurityConnectionReason::Email,
            })
        );
        assert_eq!(
            match_address("203.0.113.7", 1),
            Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Exact,
                reason: SecurityConnectionReason::Address,
            })
        );
        assert_eq!(
            match_address("10.0.0.5", 1),
            Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Possible,
                reason: SecurityConnectionReason::PrivateAddress,
            })
        );
    }

    #[test]
    fn monitor_target_hosts_and_mentions_extract_http_and_ping_targets() {
        let steps = json!({
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "value": {
                            "monitorDestination": { "value": "https://api-1.prod.example.com/health" }
                        }
                    },
                    {
                        "value": {
                            "monitorDestination": { "value": "203.0.113.10" }
                        }
                    }
                ]
            }
        });
        let targets = get_monitor_target_hosts(Some(&steps));
        assert!(targets.contains(&"api-1.prod.example.com".to_string()));
        assert!(targets.contains(&"203.0.113.10".to_string()));

        let lookups = get_security_connection_lookups(&[
            SecurityEntity::new(ENTITY_HOST, "api-1.prod.example.com"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.10"),
        ]);
        let mentions = get_monitor_mention_texts(&lookups);
        assert!(mentions
            .iter()
            .any(|m| m.contains("api-1.prod.example.com")));
        assert!(mentions.iter().any(|m| m.contains("203.0.113.10")));
        assert_eq!(
            match_monitor_target(
                "api-1.prod.example.com",
                Some(ENTITY_HOST),
                "api-1.prod.example.com"
            ),
            Some(SecurityConnectionVerdict {
                certainty: SecurityConnectionCertainty::Exact,
                reason: SecurityConnectionReason::MonitorTarget,
            })
        );
    }

    #[test]
    fn telemetry_statements_hide_values_out_of_plan_and_bound_patterns() {
        let search = get_telemetry_search_values(&[
            SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.42"),
            SecurityEntity::new(ENTITY_USER, "sec@example.com"),
        ]);
        assert_eq!(search.values.len(), 2);
        let pattern =
            get_telemetry_message_pattern(&search.values[0].entity.value, search.values[0].shape);
        assert!(pattern.contains("203\\.0\\.113\\.42"));

        let window = SecurityConnectionWindow {
            start: Utc
                .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
                .single()
                .unwrap_or_else(Utc::now),
            end: Utc
                .with_ymd_and_hms(2026, 1, 2, 0, 0, 0)
                .single()
                .unwrap_or_else(Utc::now),
        };
        let built = build_security_telemetry_mentions_statement(
            SecurityTelemetryTable::Logs,
            "default",
            "LogItemV3",
            Uuid::nil(),
            window,
            &search.values,
            &TelemetryServiceFilter::default(),
        );
        let Ok(Some(stmt)) = built else {
            return;
        };
        assert!(stmt.sql.contains("LogItemV3"));
        assert!(!stmt.sql.contains("203.0.113.42"));
        assert!(!stmt.sql.contains("sec@example.com"));
        assert!(stmt.sql.contains("unhex("));
    }
}
