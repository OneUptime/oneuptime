//! Resource Security card and locked Security Events page scope (Node's
//! `Server/Utils/SecurityEvent/Connections/ResourceSecurity.ts`).

use super::match_rules::{
    get_log_attribute_search_values, get_monitor_target_hosts, get_observable_search_values,
    get_record_security_values, is_case_insensitive_resource_id, read_cloud_endpoint_hosts,
    read_record_addresses_from_str, record_reports_address, NETWORK_DEVICE_ID_ATTRIBUTE,
    RESOURCE_SECURITY_MAX_CASES, RESOURCE_SECURITY_WINDOW_IN_DAYS,
    SECURITY_CONNECTION_MAX_ENTITIES, SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE,
    SECURITY_LOG_DOCKER_HOST_ATTRIBUTE, SECURITY_LOG_FUNCTION_ATTRIBUTE,
    SECURITY_LOG_PODMAN_HOST_ATTRIBUTE, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE,
    SECURITY_TELEMETRY_READ_TIMEOUT_SECS,
};
use super::records::{candidate_ids_by_text_contains, MAX_ADDRESS_HOLDERS_READ};
use super::{
    address_in_project, get_serverless_function_cloud_resource_id, is_refused_db_error,
    name_in_project, parse_clickhouse_date, parse_clickhouse_u64,
    read_withheld_profiles_in_project, SecurityConnectionKind,
};
use crate::security_arrivals::iso;
use crate::security_case_values::CaseValues;
use crate::security_data_hooks::common::{date_of, id_of, object, select, table};
use crate::security_entity_risk::score::entity_risk_key;
use crate::security_event_scope::push_event_filter;
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_OTHER, ENTITY_USER,
};
use crate::telemetry_reads::service_filter_of;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use ou_security::log_parsers::helpers::is_cloud_resource_id_like;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// Maximum attribute values searched in a single scope (`SECURITY_EVENT_SCOPE_MAX_ATTRIBUTE_VALUES`).
const MAX_SCOPE_ATTRIBUTE_VALUES: usize = 50;
/// Maximum open naming case IDs scanned in PG before RBAC re-read.
const MAX_NAMING_CASES_READ: i64 = 10_000;

/// Inventory entity types treated as machines (`INVENTORY_MACHINE_TYPES`).
const INVENTORY_MACHINE_TYPES: &[&str] = &[
    "host",
    "k8s.node",
    "k8s.cluster",
    "docker.host",
    "podman.host",
    "network.device",
    "vmware.host",
    "vmware.vm",
    "proxmox.node",
    "proxmox.guest",
    "appliance",
];

/// Identifying attributes read from an `InventoryItem` machine (`INVENTORY_NAME_ATTRIBUTES`).
const INVENTORY_NAME_ATTRIBUTES: &[&str] = &["host.name", "k8s.node.name", "k8s.cluster.name"];

/// Scope passed to a resource's Security Events explorer (`SecurityEventScope`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityEventScopeJson {
    /// Observable spellings to match.
    pub observables: Vec<String>,
    /// Optional attribute key for events read from the record's own logs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribute_key: Option<String>,
    /// Optional attribute values for events read from the record's own logs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribute_values: Option<Vec<String>>,
}

/// Response payload for `POST /api/security-case/resource-security-scope`
/// (`ResourceSecurityScopeJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSecurityScopeJson {
    /// Record kind.
    pub kind: SecurityConnectionKind,
    /// Record UUID.
    pub id: String,
    /// Record display name.
    pub name: String,
    /// Record's exact searched identities.
    pub values: Vec<String>,
    /// True when searched by its logs alone.
    pub is_searched_by_logs: bool,
    /// Locked Security Events scope.
    pub scope: SecurityEventScopeJson,
}

/// One open security case naming a resource (`ResourceSecurityCaseJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSecurityCaseJson {
    /// Case UUID.
    pub id: String,
    /// Case number with prefix (e.g. `CASE-12`).
    pub number: String,
    /// Case title.
    pub title: String,
    /// Priority display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_name: Option<String>,
    /// Priority hex color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_color: Option<String>,
    /// Status display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_name: Option<String>,
    /// Status hex color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_color: Option<String>,
    /// Latest detection ISO timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_detected_at: Option<String>,
}

/// Open cases section on `ResourceSecurityJson`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSecurityOpenCasesJson {
    /// Total matching open cases readable by the caller.
    pub count: u64,
    /// Up to `RESOURCE_SECURITY_MAX_CASES` latest open cases.
    pub items: Vec<ResourceSecurityCaseJson>,
}

/// Highest entity risk section on `ResourceSecurityJson`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSecurityRiskJson {
    /// Risk score.
    pub score: i64,
    /// Entity value with the highest risk score.
    pub entity_value: String,
    /// Entity type.
    pub entity_type: String,
}

/// Response payload for `POST /api/security-case/resource-security` (`ResourceSecurityJson`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSecurityJson {
    /// Record kind.
    pub kind: SecurityConnectionKind,
    /// Record UUID.
    pub id: String,
    /// Record display name.
    pub name: String,
    /// Whether the project has any security event in the 7-day window.
    pub is_in_use: bool,
    /// Window length in days (`7`).
    pub window_days: i64,
    /// Exact identities searched for.
    pub values: Vec<String>,
    /// Searched by logs alone.
    pub is_searched_by_logs: bool,
    /// Whether events read from the record's own logs are included.
    pub is_read_from_own_logs: bool,
    /// Primary entity the record's Security Events page opens on.
    pub entity: Option<SecurityEntity>,
    /// Total security events in the window.
    pub event_count: u64,
    /// Finding events (`classUid IN (2004, 2005)`) in the window.
    pub finding_count: u64,
    /// Highest `severityId` seen (0 when `event_count == 0`).
    pub max_severity_id: u64,
    /// Latest event timestamp (ISO 8601), or `null`.
    pub last_seen: Option<String>,
    /// Open cases naming this record, or `null` when unreadable/failed/no values.
    pub open_cases: Option<ResourceSecurityOpenCasesJson>,
    /// Highest entity risk score among its identities, or `null`.
    pub risk: Option<ResourceSecurityRiskJson>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResourceAddressOwnership {
    HostsAndDevices,
    CloudResources,
    Checked,
}

struct ResourceIdentity {
    name: String,
    names: Vec<String>,
    addresses: Vec<String>,
    address_ownership: ResourceAddressOwnership,
    entity: Option<SecurityEntity>,
    is_searched_by_logs: bool,
    is_searched_by_logs_without_values: bool,
    log_attribute: Option<(String, String)>,
}

fn col_str(row: &PgRow, key: &str) -> String {
    row.get(key)
        .and_then(|v| {
            v.as_str()
                .or_else(|| v.get("value").and_then(Value::as_str))
        })
        .unwrap_or_default()
        .to_string()
}

fn read_attr_text(attrs: Option<&Value>, key: &str) -> Option<String> {
    attrs
        .and_then(Value::as_object)
        .and_then(|o| o.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Builds a record's locked [`SecurityEventScopeJson`] (`getResourceSecurityEventScope`).
pub fn get_resource_security_event_scope(
    id: Uuid,
    values: &[String],
    is_searched_by_logs: bool,
    log_attribute: Option<&(String, String)>,
) -> SecurityEventScopeJson {
    let observables = if is_searched_by_logs {
        Vec::new()
    } else {
        get_observable_search_values(values, SECURITY_CONNECTION_MAX_ENTITIES)
    };
    let (attribute_key, attribute_values) = if let Some((key, value)) = log_attribute {
        (
            Some(key.clone()),
            Some(get_log_attribute_search_values(key, value)),
        )
    } else if is_searched_by_logs {
        (
            Some(SECURITY_LOG_RESOURCE_ID_ATTRIBUTE.to_string()),
            Some(vec![id.to_string()]),
        )
    } else {
        (None, None)
    };
    SecurityEventScopeJson {
        observables,
        attribute_key,
        attribute_values,
    }
}

/// Reads the Security card summary for one OneUptime record (`ResourceSecurity.read`).
///
/// # Errors
///
/// Propagates `DbError` / analytics errors when the record read or ClickHouse read fails or is
/// refused.
#[allow(clippy::too_many_arguments)]
pub async fn read_resource_security(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    kind: SecurityConnectionKind,
    id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<ResourceSecurityJson>, DbError> {
    let Some(identity) = read_identity(pool, service, project_id, kind, id, props).await? else {
        return Ok(None);
    };
    let start_time = now - Duration::days(RESOURCE_SECURITY_WINDOW_IN_DAYS);
    let mut result = ResourceSecurityJson {
        kind,
        id: id.to_string(),
        name: identity.name.clone(),
        is_in_use: false,
        window_days: RESOURCE_SECURITY_WINDOW_IN_DAYS,
        values: Vec::new(),
        is_searched_by_logs: identity.is_searched_by_logs,
        is_read_from_own_logs: identity.is_searched_by_logs || identity.log_attribute.is_some(),
        entity: identity.entity.clone(),
        event_count: 0,
        finding_count: 0,
        max_severity_id: 0,
        last_seen: None,
        open_cases: None,
        risk: None,
    };

    let ch = clickhouse.ok_or_else(|| {
        DbError::ServiceUnavailable("Security event storage is not reachable.".to_string())
    })?;
    result.is_in_use = has_events_since(ch, project_id, start_time)
        .await
        .map_err(DbError::Database)?;
    if !result.is_in_use {
        return Ok(Some(result));
    }

    let (values, is_searched_by_logs) = read_values(pool, service, project_id, id, &identity).await;
    result.values = values.clone();
    result.is_searched_by_logs = is_searched_by_logs;
    result.is_read_from_own_logs = is_searched_by_logs || identity.log_attribute.is_some();

    let service_filter = service_filter_of(Some(pool), props, "SecurityEventItemV1", None)
        .await
        .map_err(|err| match err.exception_code() {
            ou_wire::ExceptionCode::NotAuthorizedException => {
                DbError::NotAuthorized(err.to_string())
            }
            ou_wire::ExceptionCode::PaymentRequiredException => {
                DbError::PaymentRequired(err.to_string())
            }
            _ => DbError::Database(err.to_string()),
        })?;

    let observable_spellings =
        get_observable_search_values(&values, SECURITY_CONNECTION_MAX_ENTITIES);
    let log_res_id = is_searched_by_logs.then_some(id);
    let attr_filter = identity
        .log_attribute
        .as_ref()
        .map(|(key, val)| (key.as_str(), get_log_attribute_search_values(key, val)));
    let summary = count_events_naming(
        ch,
        project_id,
        &observable_spellings,
        log_res_id,
        attr_filter.as_ref().map(|(k, v)| (*k, v.as_slice())),
        start_time,
        now,
        &service_filter,
    )
    .await
    .map_err(DbError::Database)?;

    result.event_count = summary.event_count;
    result.finding_count = summary.finding_count;
    result.max_severity_id = summary.max_severity_id;
    result.last_seen = summary.last_seen.map(iso);

    if !values.is_empty() {
        let (open_cases, risk) = tokio::join!(
            read_open_cases(pool, service, project_id, &values, props),
            read_risk(service, project_id, &values, props),
        );
        result.open_cases = open_cases;
        result.risk = risk;
    }

    Ok(Some(result))
}

/// Reads the locked scope for a record's own Security Events page (`ResourceSecurity.readScope`).
///
/// # Errors
///
/// Propagates `DbError` if reading the record fails or is refused.
pub async fn read_resource_security_scope(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    kind: SecurityConnectionKind,
    id: Uuid,
    props: &InteractionProps,
) -> Result<Option<ResourceSecurityScopeJson>, DbError> {
    let Some(identity) = read_identity(pool, service, project_id, kind, id, props).await? else {
        return Ok(None);
    };
    let (values, is_searched_by_logs) = read_values(pool, service, project_id, id, &identity).await;
    let scope = get_resource_security_event_scope(
        id,
        &values,
        is_searched_by_logs,
        identity.log_attribute.as_ref(),
    );
    Ok(Some(ResourceSecurityScopeJson {
        kind,
        id: id.to_string(),
        name: identity.name,
        values,
        is_searched_by_logs,
        scope,
    }))
}

async fn read_values(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    id: Uuid,
    identity: &ResourceIdentity,
) -> (Vec<String>, bool) {
    let own_values = if identity.is_searched_by_logs {
        Vec::new()
    } else {
        let name_refs: Vec<Option<&str>> = identity
            .names
            .iter()
            .map(|n| (!n.is_empty()).then_some(n.as_str()))
            .collect();
        let addr_refs: Vec<&str> = identity.addresses.iter().map(String::as_str).collect();
        let raw_values = get_record_security_values(&name_refs, &addr_refs);
        keep_own_addresses(
            pool,
            service,
            project_id,
            id,
            raw_values,
            identity.address_ownership,
        )
        .await
    };
    let is_searched_by_logs = identity.is_searched_by_logs
        || (identity.is_searched_by_logs_without_values && own_values.is_empty());
    (
        if is_searched_by_logs {
            Vec::new()
        } else {
            own_values
        },
        is_searched_by_logs,
    )
}

async fn find_one_by_id(
    service: &PgService,
    table_name: &str,
    project_id: Uuid,
    id: Uuid,
    columns: &[&str],
    props: &InteractionProps,
) -> Result<Option<PgRow>, DbError> {
    let tbl = table(table_name)?;
    let found = service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("_id", json!(id.to_string())),
            ]),
            Some(&select(columns)),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

async fn read_identity(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    kind: SecurityConnectionKind,
    id: Uuid,
    props: &InteractionProps,
) -> Result<Option<ResourceIdentity>, DbError> {
    match kind {
        SecurityConnectionKind::Host
        | SecurityConnectionKind::DockerHost
        | SecurityConnectionKind::PodmanHost
        | SecurityConnectionKind::KubernetesCluster
        | SecurityConnectionKind::OpenStackCloud => {
            read_host_or_cluster_identity(service, project_id, kind, id, props).await
        }
        SecurityConnectionKind::NetworkDevice
        | SecurityConnectionKind::CloudResource
        | SecurityConnectionKind::ServerlessFunction => {
            read_network_or_cloud_identity(service, project_id, kind, id, props).await
        }
        SecurityConnectionKind::Monitor
        | SecurityConnectionKind::Service
        | SecurityConnectionKind::InventoryItem => {
            read_monitor_or_inventory_identity(service, project_id, kind, id, props).await
        }
        SecurityConnectionKind::User => {
            read_user_identity(pool, service, project_id, id, props).await
        }
    }
}

async fn read_host_or_cluster_identity(
    service: &PgService,
    project_id: Uuid,
    kind: SecurityConnectionKind,
    id: Uuid,
    props: &InteractionProps,
) -> Result<Option<ResourceIdentity>, DbError> {
    match kind {
        SecurityConnectionKind::Host => {
            let Some(row) = find_one_by_id(
                service,
                "Host",
                project_id,
                id,
                &["_id", "name", "hostIdentifier", "hostIpAddresses"],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let name = col_str(&row, "name");
            let ident = col_str(&row, "hostIdentifier");
            let main = if !ident.is_empty() {
                ident.clone()
            } else {
                name.clone()
            };
            let display = if !name.is_empty() {
                name.clone()
            } else {
                ident.clone()
            };
            let addrs = read_record_addresses_from_str(Some(&col_str(&row, "hostIpAddresses")));
            Ok(Some(ResourceIdentity {
                name: display,
                names: vec![ident, name],
                addresses: addrs,
                address_ownership: ResourceAddressOwnership::HostsAndDevices,
                entity: (!main.is_empty()).then(|| SecurityEntity::new(ENTITY_HOST, &main)),
                is_searched_by_logs: false,
                is_searched_by_logs_without_values: false,
                log_attribute: None,
            }))
        }
        SecurityConnectionKind::DockerHost | SecurityConnectionKind::PodmanHost => {
            let tbl_name = if kind == SecurityConnectionKind::DockerHost {
                "DockerHost"
            } else {
                "PodmanHost"
            };
            let Some(row) = find_one_by_id(
                service,
                tbl_name,
                project_id,
                id,
                &["_id", "name", "hostIdentifier"],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let name = col_str(&row, "name");
            let ident = col_str(&row, "hostIdentifier");
            let ident_trimmed = ident.trim().to_string();
            let main = if !ident.is_empty() {
                ident.clone()
            } else {
                name.clone()
            };
            let display = if !name.is_empty() {
                name.clone()
            } else {
                ident.clone()
            };
            let log_attr = (!ident_trimmed.is_empty()).then(|| {
                (
                    if kind == SecurityConnectionKind::DockerHost {
                        SECURITY_LOG_DOCKER_HOST_ATTRIBUTE.to_string()
                    } else {
                        SECURITY_LOG_PODMAN_HOST_ATTRIBUTE.to_string()
                    },
                    ident_trimmed,
                )
            });
            Ok(Some(ResourceIdentity {
                name: display,
                names: vec![ident, name],
                addresses: Vec::new(),
                address_ownership: ResourceAddressOwnership::HostsAndDevices,
                entity: (!main.is_empty()).then(|| SecurityEntity::new(ENTITY_HOST, &main)),
                is_searched_by_logs: false,
                is_searched_by_logs_without_values: false,
                log_attribute: log_attr,
            }))
        }
        SecurityConnectionKind::KubernetesCluster => {
            let Some(row) = find_one_by_id(
                service,
                "KubernetesCluster",
                project_id,
                id,
                &["_id", "name", "clusterIdentifier"],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let name = col_str(&row, "name");
            let ident = col_str(&row, "clusterIdentifier");
            let display = if !name.is_empty() {
                name
            } else {
                ident.clone()
            };
            Ok(Some(ResourceIdentity {
                name: display,
                names: vec![ident.clone()],
                addresses: Vec::new(),
                address_ownership: ResourceAddressOwnership::HostsAndDevices,
                entity: (!ident.is_empty()).then(|| SecurityEntity::new(ENTITY_HOST, &ident)),
                is_searched_by_logs: false,
                is_searched_by_logs_without_values: false,
                log_attribute: None,
            }))
        }
        SecurityConnectionKind::OpenStackCloud => {
            let Some(row) = find_one_by_id(
                service,
                "OpenStackCloud",
                project_id,
                id,
                &["_id", "name"],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let name = col_str(&row, "name");
            Ok(Some(ResourceIdentity {
                name: name.clone(),
                names: vec![name.clone()],
                addresses: Vec::new(),
                address_ownership: ResourceAddressOwnership::HostsAndDevices,
                entity: (!name.is_empty()).then(|| SecurityEntity::new(ENTITY_HOST, &name)),
                is_searched_by_logs: false,
                is_searched_by_logs_without_values: false,
                log_attribute: Some((
                    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE.to_string(),
                    id.to_string(),
                )),
            }))
        }
        _ => Ok(None),
    }
}

async fn read_network_or_cloud_identity(
    service: &PgService,
    project_id: Uuid,
    kind: SecurityConnectionKind,
    id: Uuid,
    props: &InteractionProps,
) -> Result<Option<ResourceIdentity>, DbError> {
    match kind {
        SecurityConnectionKind::NetworkDevice => {
            let Some(row) = find_one_by_id(
                service,
                "NetworkDevice",
                project_id,
                id,
                &["_id", "name", "hostname", "dnsName", "otherAddresses"],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let name = col_str(&row, "name");
            let hostname = col_str(&row, "hostname");
            let dns_name = col_str(&row, "dnsName");
            let other = col_str(&row, "otherAddresses");
            let hostname_addrs = read_record_addresses_from_str(Some(&hostname));
            let hostname_is_addr = !hostname_addrs.is_empty();
            let mut names = vec![name.clone(), dns_name];
            if !hostname_is_addr {
                names.push(hostname.clone());
            }
            let mut addresses = Vec::new();
            if hostname_is_addr {
                addresses.push(hostname.clone());
            }
            addresses.extend(read_record_addresses_from_str(Some(&other)));
            let display = if !name.is_empty() {
                name.clone()
            } else {
                hostname
            };
            Ok(Some(ResourceIdentity {
                name: display,
                names,
                addresses,
                address_ownership: ResourceAddressOwnership::HostsAndDevices,
                entity: (!name.is_empty()).then(|| SecurityEntity::new(ENTITY_HOST, &name)),
                is_searched_by_logs: false,
                is_searched_by_logs_without_values: false,
                log_attribute: Some((NETWORK_DEVICE_ID_ATTRIBUTE.to_string(), id.to_string())),
            }))
        }
        SecurityConnectionKind::CloudResource => {
            let Some(row) = find_one_by_id(
                service,
                "CloudResource",
                project_id,
                id,
                &["_id", "name", "providerResourceId", "cloudEndpoints"],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let name = col_str(&row, "name");
            let provider_id = col_str(&row, "providerResourceId").trim().to_string();
            let (ep_names, ep_addrs) = read_cloud_endpoint_hosts(row.get("cloudEndpoints"));
            let own_id = if is_cloud_resource_id_like(&provider_id) {
                provider_id.clone()
            } else {
                String::new()
            };
            let public_addr = ep_addrs
                .iter()
                .find(|a| get_security_address_scope(a) == Some(SecurityAddressScope::Public))
                .cloned();
            let entity = if let Some(first_name) = ep_names.first() {
                Some(SecurityEntity::new(ENTITY_HOST, first_name))
            } else if let Some(addr) = public_addr {
                Some(SecurityEntity::new(ENTITY_IP_ADDRESS, &addr))
            } else if !own_id.is_empty() {
                Some(SecurityEntity::new(ENTITY_OTHER, &own_id))
            } else {
                None
            };
            let mut names = vec![own_id];
            names.extend(ep_names);
            let display = if !name.is_empty() {
                name
            } else {
                provider_id.clone()
            };
            let (log_attribute, is_searched_by_logs_without_values) = if !provider_id.is_empty() {
                (
                    Some((
                        SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE.to_string(),
                        provider_id,
                    )),
                    false,
                )
            } else {
                (None, true)
            };
            Ok(Some(ResourceIdentity {
                name: display,
                names,
                addresses: ep_addrs,
                address_ownership: ResourceAddressOwnership::CloudResources,
                entity,
                is_searched_by_logs: false,
                is_searched_by_logs_without_values,
                log_attribute,
            }))
        }
        SecurityConnectionKind::ServerlessFunction => {
            let Some(row) = find_one_by_id(
                service,
                "ServerlessFunction",
                project_id,
                id,
                &[
                    "_id",
                    "name",
                    "functionIdentifier",
                    "cloudProvider",
                    "cloudPlatform",
                    "cloudRegion",
                    "cloudAccountId",
                ],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let name = col_str(&row, "name");
            let fn_ident = col_str(&row, "functionIdentifier").trim().to_string();
            let cloud_id = get_serverless_function_cloud_resource_id(
                Some(&fn_ident),
                Some(&col_str(&row, "cloudProvider")),
                Some(&col_str(&row, "cloudPlatform")),
                Some(&col_str(&row, "cloudRegion")),
                Some(&col_str(&row, "cloudAccountId")),
            );
            let display = if !name.is_empty() {
                name
            } else {
                fn_ident.clone()
            };
            let entity = cloud_id
                .as_deref()
                .map(|cid| SecurityEntity::new(ENTITY_OTHER, cid));
            let names = cloud_id.into_iter().collect();
            let (log_attribute, is_searched_by_logs_without_values) = if !fn_ident.is_empty() {
                (
                    Some((SECURITY_LOG_FUNCTION_ATTRIBUTE.to_string(), fn_ident)),
                    false,
                )
            } else {
                (None, true)
            };
            Ok(Some(ResourceIdentity {
                name: display,
                names,
                addresses: Vec::new(),
                address_ownership: ResourceAddressOwnership::HostsAndDevices,
                entity,
                is_searched_by_logs: false,
                is_searched_by_logs_without_values,
                log_attribute,
            }))
        }
        _ => Ok(None),
    }
}

async fn read_monitor_or_inventory_identity(
    service: &PgService,
    project_id: Uuid,
    kind: SecurityConnectionKind,
    id: Uuid,
    props: &InteractionProps,
) -> Result<Option<ResourceIdentity>, DbError> {
    match kind {
        SecurityConnectionKind::Monitor => {
            let Some(row) = find_one_by_id(
                service,
                "Monitor",
                project_id,
                id,
                &["_id", "name", "monitorSteps"],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let targets = get_monitor_target_hosts(row.get("monitorSteps"));
            let mut addresses = Vec::new();
            let mut names = Vec::new();
            for t in &targets {
                if canonical_address(t).is_some() {
                    addresses.push(t.clone());
                } else {
                    names.push(t.clone());
                }
            }
            let public_addr = addresses
                .iter()
                .find(|a| get_security_address_scope(a) == Some(SecurityAddressScope::Public))
                .cloned();
            let entity = if let Some(first_name) = names.first() {
                Some(SecurityEntity::new(ENTITY_HOST, first_name))
            } else {
                public_addr
                    .as_deref()
                    .map(|addr| SecurityEntity::new(ENTITY_IP_ADDRESS, addr))
            };
            let mon_name = col_str(&row, "name");
            let display = if !mon_name.is_empty() {
                mon_name
            } else {
                targets.first().cloned().unwrap_or_default()
            };
            Ok(Some(ResourceIdentity {
                name: display,
                names,
                addresses,
                address_ownership: ResourceAddressOwnership::Checked,
                entity,
                is_searched_by_logs: false,
                is_searched_by_logs_without_values: false,
                log_attribute: None,
            }))
        }
        SecurityConnectionKind::Service => {
            let Some(row) =
                find_one_by_id(service, "Service", project_id, id, &["_id", "name"], props).await?
            else {
                return Ok(None);
            };
            Ok(Some(ResourceIdentity {
                name: col_str(&row, "name"),
                names: Vec::new(),
                addresses: Vec::new(),
                address_ownership: ResourceAddressOwnership::HostsAndDevices,
                entity: None,
                is_searched_by_logs: true,
                is_searched_by_logs_without_values: false,
                log_attribute: None,
            }))
        }
        SecurityConnectionKind::InventoryItem => {
            let Some(row) = find_one_by_id(
                service,
                "InventoryItem",
                project_id,
                id,
                &[
                    "_id",
                    "entityType",
                    "displayName",
                    "identifyingAttributes",
                    "descriptiveAttributes",
                ],
                props,
            )
            .await?
            else {
                return Ok(None);
            };
            let entity_type = col_str(&row, "entityType");
            if !INVENTORY_MACHINE_TYPES.contains(&entity_type.as_str()) {
                return Ok(None);
            }
            let display_name = col_str(&row, "displayName");
            let mut names = Vec::new();
            if !display_name.trim().is_empty() {
                names.push(display_name.trim().to_string());
            }
            for key in INVENTORY_NAME_ATTRIBUTES {
                if let Some(val) = read_attr_text(row.get("identifyingAttributes"), key) {
                    names.push(val);
                }
            }
            if let Some(val) = read_attr_text(row.get("descriptiveAttributes"), "host.name") {
                names.push(val);
            }
            let main = names.first().cloned().unwrap_or_default();
            let display = if !display_name.is_empty() {
                display_name
            } else {
                main.clone()
            };
            let addresses = read_attr_text(row.get("descriptiveAttributes"), "host.ip")
                .map(|raw| read_record_addresses_from_str(Some(&raw)))
                .unwrap_or_default();
            Ok(Some(ResourceIdentity {
                name: display,
                names,
                addresses,
                address_ownership: ResourceAddressOwnership::HostsAndDevices,
                entity: (!main.is_empty()).then(|| SecurityEntity::new(ENTITY_HOST, &main)),
                is_searched_by_logs: false,
                is_searched_by_logs_without_values: false,
                log_attribute: None,
            }))
        }
        _ => Ok(None),
    }
}

async fn read_user_identity(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    id: Uuid,
    props: &InteractionProps,
) -> Result<Option<ResourceIdentity>, DbError> {
    // Check membership with caller's permissions first.
    let tm_tbl = table("TeamMember")?;
    let member = service
        .find_by(
            tm_tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("userId", json!(id.to_string())),
            ]),
            Some(&select(&["userId"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await?
        .rows
        .into_iter()
        .next();
    if member.is_none() {
        return Ok(None);
    }

    let user: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let Some((account_name, account_email)) = user else {
        return Ok(None);
    };
    let withheld = read_withheld_profiles_in_project(pool, project_id, &[id])
        .await
        .map_err(DbError::Database)?;
    let email = address_in_project(id, account_email.as_deref(), &withheld);
    if email.is_empty() {
        return Ok(None);
    }
    let display = name_in_project(id, account_name.as_deref(), &email, &withheld);
    Ok(Some(ResourceIdentity {
        name: if display.is_empty() {
            email.clone()
        } else {
            display
        },
        names: vec![email.clone()],
        addresses: Vec::new(),
        address_ownership: ResourceAddressOwnership::HostsAndDevices,
        entity: Some(SecurityEntity::new(ENTITY_USER, &email)),
        is_searched_by_logs: false,
        is_searched_by_logs_without_values: false,
        log_attribute: None,
    }))
}

async fn keep_own_addresses(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    id: Uuid,
    values: Vec<String>,
    ownership: ResourceAddressOwnership,
) -> Vec<String> {
    let mut kept = Vec::new();
    let root = InteractionProps::root();
    let id_str = id.to_string();

    for value in values {
        if get_security_address_scope(&value) != Some(SecurityAddressScope::Public)
            || ownership == ResourceAddressOwnership::Checked
        {
            kept.push(value);
            continue;
        }

        if ownership == ResourceAddressOwnership::CloudResources {
            let res = async {
                let ids = candidate_ids_by_text_contains(
                    pool,
                    "CloudResource",
                    "cloudEndpoints",
                    project_id,
                    std::slice::from_ref(&value),
                    "",
                    MAX_ADDRESS_HOLDERS_READ,
                )
                .await?;
                if ids.is_empty() {
                    return Ok::<bool, DbError>(true);
                }
                let tbl = table("CloudResource")?;
                let id_strings: Vec<String> = ids.iter().map(Uuid::to_string).collect();
                let found = service
                    .find_by(
                        tbl,
                        object([
                            ("projectId", json!(project_id.to_string())),
                            ("_id", json!({ "_type": "Includes", "value": id_strings })),
                        ]),
                        Some(&select(&["_id", "cloudEndpoints"])),
                        None,
                        0,
                        MAX_ADDRESS_HOLDERS_READ,
                        &root,
                        false,
                    )
                    .await?;
                let has_other = found.rows.iter().any(|row| {
                    id_of(row, "_id").as_deref() != Some(id_str.as_str())
                        && read_cloud_endpoint_hosts(row.get("cloudEndpoints"))
                            .1
                            .contains(&value)
                });
                Ok(!has_other)
            }
            .await;
            match res {
                Ok(true) => kept.push(value),
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(%error, "Security connections: cloud resources on address could not be read");
                }
            }
            continue;
        }

        let res = async {
            let host_ids = candidate_ids_by_text_contains(
                pool,
                "Host",
                "hostIpAddresses",
                project_id,
                std::slice::from_ref(&value),
                "",
                MAX_ADDRESS_HOLDERS_READ,
            )
            .await?;
            let device_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "NetworkDevice"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND LOWER("hostname") = LOWER($2)
                   LIMIT $3"#,
            )
            .bind(project_id)
            .bind(&value)
            .bind(i64::from(MAX_ADDRESS_HOLDERS_READ))
            .fetch_all(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            let mut holders: HashSet<String> = HashSet::new();
            if !host_ids.is_empty() {
                let tbl = table("Host")?;
                let id_strings: Vec<String> = host_ids.iter().map(Uuid::to_string).collect();
                let hosts = service
                    .find_by(
                        tbl,
                        object([
                            ("projectId", json!(project_id.to_string())),
                            ("_id", json!({ "_type": "Includes", "value": id_strings })),
                        ]),
                        Some(&select(&["_id", "hostIpAddresses"])),
                        None,
                        0,
                        MAX_ADDRESS_HOLDERS_READ,
                        &root,
                        false,
                    )
                    .await?;
                for host in hosts.rows {
                    if record_reports_address(Some(&col_str(&host, "hostIpAddresses")), &value) {
                        if let Some(hid) = id_of(&host, "_id") {
                            holders.insert(hid);
                        }
                    }
                }
            }
            for did in device_ids {
                holders.insert(did.to_string());
            }
            holders.remove(&id_str);
            Ok::<bool, DbError>(holders.is_empty())
        }
        .await;
        match res {
            Ok(true) => kept.push(value),
            Ok(false) => {}
            Err(error) => {
                tracing::error!(%error, "Security connections: holders of address could not be read");
            }
        }
    }

    kept
}

struct NamingSummary {
    event_count: u64,
    finding_count: u64,
    max_severity_id: u64,
    last_seen: Option<DateTime<Utc>>,
}

async fn has_events_since(
    ch: &ClickHouseClient,
    project_id: Uuid,
    start_time: DateTime<Utc>,
) -> Result<bool, String> {
    let mut stmt = Statement::new();
    stmt.push_sql("SELECT 1 AS found FROM ")
        .push_sql(ch.database())
        .push_sql(".SecurityEventItemV1 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(start_time),
        )
        .push_sql(" LIMIT 1");
    let settings = QuerySettings {
        max_execution_time_secs: Some(SECURITY_TELEMETRY_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| format!("Could not check security events in window: {e}"))?;
    Ok(!rows.is_empty())
}

#[allow(clippy::too_many_arguments)]
async fn count_events_naming(
    ch: &ClickHouseClient,
    project_id: Uuid,
    values: &[String],
    log_resource_id: Option<Uuid>,
    attribute: Option<(&str, &[String])>,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
) -> Result<NamingSummary, String> {
    let mut seen = HashSet::new();
    let dedup_values: Vec<String> = values
        .iter()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && seen.insert(v.clone()))
        .take(50)
        .collect();

    let dedup_attr = attribute.and_then(|(key, vals)| {
        let mut attr_seen = HashSet::new();
        let cleaned: Vec<String> = vals
            .iter()
            .filter(|v| !v.is_empty() && attr_seen.insert((*v).clone()))
            .take(MAX_SCOPE_ATTRIBUTE_VALUES)
            .cloned()
            .collect();
        (!key.is_empty() && !cleaned.is_empty()).then_some((key, cleaned))
    });

    if dedup_values.is_empty() && log_resource_id.is_none() && dedup_attr.is_none() {
        return Ok(NamingSummary {
            event_count: 0,
            finding_count: 0,
            max_severity_id: 0,
            last_seen: None,
        });
    }

    let mut stmt = Statement::new();
    stmt.push_sql(
        "SELECT count() AS eventCount, countIf(classUid IN (2004, 2005)) AS findingCount, \
         max(severityId) AS maxSeverityId, toString(max(time)) AS lastSeen FROM ",
    )
    .push_sql(ch.database())
    .push_sql(".SecurityEventItemV1 WHERE projectId = ")
    .push_param(ChParamType::String, project_id.to_string())
    .push_sql(" AND time >= ")
    .push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(start_time),
    )
    .push_sql(" AND time <= ")
    .push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(end_time),
    )
    .push_sql(" AND (");

    let mut wrote_any = false;
    if !dedup_values.is_empty() {
        // The resource's names and addresses: no record ClickHouse keeps of the query may hold
        // them.
        stmt.push_sql("hasAny(observables, ")
            .push_text_array_param(&dedup_values, ParamOptions::read_by_index())
            .push_sql(")");
        wrote_any = true;
    }
    if let Some(log_id) = log_resource_id {
        if wrote_any {
            stmt.push_sql(" OR ");
        }
        stmt.push_sql("(has(attributeKeys, ")
            .push_param(ChParamType::String, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE)
            .push_sql(") AND attributes[")
            .push_param(ChParamType::String, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE)
            .push_sql("] = ")
            .push_param(ChParamType::String, log_id.to_string())
            .push_sql(")");
        wrote_any = true;
    }
    if let Some((attr_key, attr_vals)) = dedup_attr {
        if wrote_any {
            stmt.push_sql(" OR ");
        }
        if attr_vals.len() == 1 {
            stmt.push_sql("(has(attributeKeys, ")
                .push_param(ChParamType::String, attr_key)
                .push_sql(") AND attributes[")
                .push_param(ChParamType::String, attr_key)
                .push_sql("] = ")
                .push_text_param(&attr_vals[0], ParamOptions::keep_out_of_plan())
                .push_sql(")");
        } else {
            stmt.push_sql("(has(attributeKeys, ")
                .push_param(ChParamType::String, attr_key)
                .push_sql(") AND has(")
                .push_text_array_param(&attr_vals, ParamOptions::keep_out_of_plan())
                .push_sql(", attributes[")
                .push_param(ChParamType::String, attr_key)
                .push_sql("]))");
        }
    }
    stmt.push_sql(")");
    push_event_filter(&mut stmt, service_filter);

    let settings = QuerySettings {
        max_execution_time_secs: Some(SECURITY_TELEMETRY_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| format!("Could not count security events naming resource: {e}"))?;
    let row = rows.into_iter().next().unwrap_or(Value::Null);
    let event_count = parse_clickhouse_u64(row.get("eventCount"));
    Ok(NamingSummary {
        event_count,
        finding_count: parse_clickhouse_u64(row.get("findingCount")),
        max_severity_id: if event_count > 0 {
            parse_clickhouse_u64(row.get("maxSeverityId"))
        } else {
            0
        },
        last_seen: if event_count > 0 {
            parse_clickhouse_date(row.get("lastSeen"))
        } else {
            None
        },
    })
}

async fn read_open_cases(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    values: &[String],
    props: &InteractionProps,
) -> Option<ResourceSecurityOpenCasesJson> {
    let open_status_ids = match CaseValues::read(pool, project_id).await {
        Ok(v) => v.open_status_ids(),
        Err(error) => {
            tracing::error!(%error, "Security connections: open case statuses could not be read");
            return None;
        }
    };
    if open_status_ids.is_empty() {
        return Some(ResourceSecurityOpenCasesJson {
            count: 0,
            items: Vec::new(),
        });
    }

    let exact_texts: Vec<String> = values
        .iter()
        .filter(|v| is_cloud_resource_id_like(v) && !is_case_insensitive_resource_id(v))
        .cloned()
        .collect();
    let folded_texts: Vec<String> = values
        .iter()
        .filter(|v| !exact_texts.contains(*v))
        .map(|v| v.trim().to_lowercase())
        .collect();

    let case_ids: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT sc."_id" FROM "SecurityCase" sc
           WHERE sc."projectId" = $1
             AND sc."deletedAt" IS NULL
             AND sc."securityCaseStatusId" = ANY($2::uuid[])
             AND EXISTS (
                 SELECT 1 FROM jsonb_array_elements(
                     CASE WHEN jsonb_typeof(sc."entities") = 'array'
                          THEN sc."entities" ELSE '[]'::jsonb END
                 ) AS item(el)
                 WHERE jsonb_typeof(item.el) = 'object'
                   AND (
                       LOWER(item.el ->> 'value') = ANY($3::text[])
                       OR (item.el ->> 'value') = ANY($4::text[])
                   )
             )
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(&open_status_ids)
    .bind(&folded_texts)
    .bind(&exact_texts)
    .bind(MAX_NAMING_CASES_READ)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(error) => {
            tracing::error!(%error, "Security connections: open case ids could not be read");
            return None;
        }
    };

    let tbl = table("SecurityCase").ok()?;
    let id_strings: Vec<String> = case_ids.iter().map(Uuid::to_string).collect();
    let query = || {
        object([
            ("projectId", json!(project_id.to_string())),
            ("_id", json!({ "_type": "Includes", "value": id_strings })),
        ])
    };
    let mut sel = select(&[
        "_id",
        "caseNumberWithPrefix",
        "title",
        "lastDetectedAt",
        "entities",
    ]);
    sel.insert(
        "securityCasePriority".to_string(),
        json!({ "name": true, "color": true }),
    );
    sel.insert(
        "securityCaseStatus".to_string(),
        json!({ "name": true, "color": true }),
    );
    let sort = object([("lastDetectedAt", json!("DESC"))]);

    let (cases_res, count_res) = tokio::join!(
        service.find_by(
            tbl,
            query(),
            Some(&sel),
            Some(&sort),
            0,
            RESOURCE_SECURITY_MAX_CASES,
            props,
            false,
        ),
        service.count_by(tbl, query(), None, props, false),
    );

    let cases = match cases_res {
        Ok(found) => found.rows,
        Err(error) => {
            if !is_refused_db_error(&error) {
                tracing::error!(%error, "Security connections: open cases naming resource could not be read");
            }
            return None;
        }
    };
    let count = match count_res {
        Ok(res) => res.count,
        Err(error) => {
            if !is_refused_db_error(&error) {
                tracing::error!(%error, "Security connections: open case count could not be read");
            }
            return None;
        }
    };

    Some(ResourceSecurityOpenCasesJson {
        count,
        items: cases.iter().map(to_resource_security_case_json).collect(),
    })
}

fn to_resource_security_case_json(row: &PgRow) -> ResourceSecurityCaseJson {
    let nested_str = |rel: &str, field: &str| -> Option<String> {
        let val = row.get(rel)?.get(field)?;
        val.as_str()
            .or_else(|| val.get("value").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    ResourceSecurityCaseJson {
        id: id_of(row, "_id").unwrap_or_default(),
        number: col_str(row, "caseNumberWithPrefix"),
        title: col_str(row, "title"),
        priority_name: nested_str("securityCasePriority", "name"),
        priority_color: nested_str("securityCasePriority", "color"),
        status_name: nested_str("securityCaseStatus", "name"),
        status_color: nested_str("securityCaseStatus", "color"),
        last_detected_at: row.get("lastDetectedAt").and_then(date_of).map(iso),
    }
}

async fn read_risk(
    service: &PgService,
    project_id: Uuid,
    values: &[String],
    props: &InteractionProps,
) -> Option<ResourceSecurityRiskJson> {
    let tbl = table("SecurityEntityRisk").ok()?;
    let keys: Vec<String> = values
        .iter()
        .map(|v| entity_risk_key(v))
        .filter(|k| !k.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if keys.is_empty() {
        return None;
    }
    let sort = object([("riskScore", json!("DESC"))]);
    let rows = match service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("entityKey", json!({ "_type": "Includes", "value": keys })),
            ]),
            Some(&select(&["entityValue", "entityType", "riskScore"])),
            Some(&sort),
            0,
            1,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            if !is_refused_db_error(&error) {
                tracing::error!(%error, "Security connections: risk of record could not be read");
            }
            return None;
        }
    };
    let row = rows.into_iter().next()?;
    let score = row
        .get("riskScore")
        .and_then(|v| {
            v.as_i64().or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| f.trunc() as i64)
            })
        })
        .unwrap_or(0);
    if score <= 0 {
        return None;
    }
    let entity_type = col_str(&row, "entityType");
    Some(ResourceSecurityRiskJson {
        score,
        entity_value: col_str(&row, "entityValue"),
        entity_type: if entity_type.is_empty() {
            ENTITY_OTHER.to_string()
        } else {
            entity_type
        },
    })
}

/// Helper to read an optional JSON map column cleanly.
pub fn object_of(row: &PgRow, key: &str) -> Map<String, Value> {
    row.get(key)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "resource_security_tests.rs"]
mod resource_security_tests;
