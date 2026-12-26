//! Connected Signals orchestration and per-record facts (Node's
//! `Server/Utils/SecurityEvent/Connections/SecurityConnections.ts`).

use super::match_rules::{
    dedupe_security_log_owners, get_case_connection_window, get_event_connection_window,
    SECURITY_CONNECTION_MAX_LISTED, SECURITY_CONNECTION_MAX_RESOURCES,
    SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE, SECURITY_LOG_FUNCTION_ATTRIBUTE,
    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
    SECURITY_TELEMETRY_READ_TIMEOUT_SECS,
};
use super::records::{
    resolve_connected_records, resolve_linkable_records, SecurityConnectedRecord,
    SecurityConnectionMatch, SecurityConnectionStatusJson,
};
use super::{
    is_refused_analytics_error, is_refused_db_error, key_for_inventory_entity,
    key_for_openstack_cloud, parse_clickhouse_date, read_cloud_change_title_facts,
    read_cloud_health_title_facts, CloudChangeTitleFacts, CloudHealthTitleFacts,
    SecurityConnectionCertainty, SecurityConnectionKind, SecurityConnectionReason,
    SecurityConnectionWindow, SecurityLogOwner, SecurityLogResource,
};
use crate::security_arrivals::iso;
use crate::security_data_hooks::common::{date_of, id_of, object, select, table};
use crate::security_event_scope::push_event_filter;
use crate::security_signals::entities::{read_security_entities, SecurityEntity};
use crate::telemetry_reads::service_filter_of;
use chrono::{DateTime, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::rollup::{key_for_host, key_for_k8s_cluster, key_for_service};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{
    relation_id, DbError, InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_telemetry::otlp_codec::TABLE_CHANGE_EVENT_V1;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Most incidents, alerts, monitors, schedules, or teams read per kind (`MAX_FACT_ROWS_READ`).
pub const MAX_FACT_ROWS_READ: u32 = 100;
/// Most change events read in the window (`MAX_CHANGES_READ`).
pub const MAX_CHANGES_READ: u32 = 200;
/// Most log resources / log owners read for a case (`MAX_LOG_RESOURCES`).
pub const MAX_LOG_RESOURCES: usize = 20;
/// Maximum observables passed to ClickHouse log-source queries (`OBSERVABLE_ACTIVITY_MAX_VALUES`).
const OBSERVABLE_ACTIVITY_MAX_VALUES: usize = 50;

/// One open incident, alert, monitor, or team listed on a connected resource (`SecurityConnectionRecordJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectionRecordJson {
    /// Record UUID.
    pub id: String,
    /// Title or name.
    pub title: String,
    /// Formatted number (`INC-42`, `#7`), when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// Current state name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_name: Option<String>,
    /// Current state hex color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_color: Option<String>,
}

/// Counted list of related records (`SecurityConnectionRecordListJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectionRecordListJson {
    /// Total matching rows read.
    pub count: usize,
    /// Up to `SECURITY_CONNECTION_MAX_LISTED` items.
    pub items: Vec<SecurityConnectionRecordJson>,
}

/// One change recorded on a connected resource (`SecurityConnectionChangeJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectionChangeJson {
    /// Change event UUID.
    pub id: String,
    /// ISO timestamp.
    pub time: String,
    /// Stored title.
    pub title: String,
    /// Event type (`deployment`, `config-change`, etc.).
    pub event_type: String,
    /// Structured cloud activity title facts, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_change: Option<CloudChangeTitleFacts>,
    /// Structured cloud health title facts, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_health: Option<CloudHealthTitleFacts>,
}

/// One on-call schedule a project member is on (`SecurityConnectionScheduleJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectionScheduleJson {
    /// Schedule UUID.
    pub id: String,
    /// Schedule name.
    pub name: String,
    /// Whether this member is currently on call on this schedule.
    pub is_on_call_now: bool,
}

/// Counted list of on-call schedules for a member (`SecurityConnectionScheduleListJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectionScheduleListJson {
    /// Total schedules the member belongs to.
    pub count: usize,
    /// Up to `SECURITY_CONNECTION_MAX_LISTED` schedules (on call now first, then by name).
    pub items: Vec<SecurityConnectionScheduleJson>,
}

/// Serialized match reason on a connected resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectionMatchJson {
    /// Entity type (`Host`, `IP Address`, `User`, etc.).
    pub entity_type: String,
    /// Entity value as the case/event wrote it.
    pub entity_value: String,
    /// Exact or Possible.
    pub certainty: SecurityConnectionCertainty,
    /// Match reason.
    pub reason: SecurityConnectionReason,
    /// Record value that matched.
    pub matched_value: String,
}

/// One connected OneUptime resource with its operational facts (`SecurityConnectedResourceJson`).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectedResourceJson {
    /// Record kind.
    pub kind: SecurityConnectionKind,
    /// Record UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Best match certainty.
    pub certainty: SecurityConnectionCertainty,
    /// Match explanations.
    pub matches: Vec<SecurityConnectionMatchJson>,
    /// Active unresolved incidents on this record (`null` when unreadable/failed/not applicable).
    pub active_incidents: Option<SecurityConnectionRecordListJson>,
    /// Active unresolved alerts on this record.
    pub active_alerts: Option<SecurityConnectionRecordListJson>,
    /// Monitors watching this record.
    pub monitors: Option<SecurityConnectionRecordListJson>,
    /// Recent changes recorded on this record during the window.
    pub recent_changes: Option<Vec<SecurityConnectionChangeJson>>,
    /// Inventory item UUID when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inventory_item_id: Option<String>,
    /// Monitor's current status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<SecurityConnectionStatusJson>,
    /// Member's on-call schedules (present only for `User`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_call_schedules: Option<Option<SecurityConnectionScheduleListJson>>,
    /// Member's accepted teams (present only for `User`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teams: Option<Option<SecurityConnectionRecordListJson>>,
}

/// Response payload for `POST /api/security-case/connections` (`SecurityConnectionsJson`).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectionsJson {
    /// Window start (ISO 8601).
    pub window_start: String,
    /// Window end (ISO 8601).
    pub window_end: String,
    /// Connected resources (exact first, capped at `SECURITY_CONNECTION_MAX_RESOURCES`).
    pub resources: Vec<SecurityConnectedResourceJson>,
    /// True if more than `SECURITY_CONNECTION_MAX_RESOURCES` matched.
    pub has_more_resources: bool,
    /// Looked-up entities that matched no record.
    pub unmatched: Vec<SecurityEntity>,
    /// Record kinds the caller's role cannot read.
    pub unreadable_kinds: Vec<SecurityConnectionKind>,
    /// Record kinds whose read failed.
    pub failed_kinds: Vec<SecurityConnectionKind>,
}

/// A case's entities and connection window (`readCaseWindow`).
#[derive(Debug, Clone)]
pub struct CaseWindow {
    /// Case entities.
    pub entities: Vec<SecurityEntity>,
    /// Case connection window.
    pub window: SecurityConnectionWindow,
}

/// Full scope for reading a case's connections.
#[derive(Debug, Clone)]
pub struct CaseConnectionScope {
    /// Case entities.
    pub entities: Vec<SecurityEntity>,
    /// Case connection window.
    pub window: SecurityConnectionWindow,
    /// Log resources carried by events naming the case's entities.
    pub log_resources: Vec<SecurityLogResource>,
    /// Cloud resources & functions whose own logs/spans events came from.
    pub log_owners: Vec<SecurityLogOwner>,
}

/// Relation column on Incident/Alert/Monitor pointing to a connection kind (`FactRelation`).
#[derive(Debug, Clone, Copy)]
pub struct FactRelation {
    /// Relation column name on the parent table.
    pub column: &'static str,
    /// True for M2M list relations; false for single-FK columns (`monitorId`).
    pub is_list: bool,
}

/// Relation on `Incident` for `kind` (`incidentRelation`).
pub const fn incident_relation(kind: SecurityConnectionKind) -> Option<FactRelation> {
    match kind {
        SecurityConnectionKind::Monitor => Some(FactRelation {
            column: "monitors",
            is_list: true,
        }),
        SecurityConnectionKind::Host => Some(FactRelation {
            column: "hosts",
            is_list: true,
        }),
        SecurityConnectionKind::DockerHost => Some(FactRelation {
            column: "dockerHosts",
            is_list: true,
        }),
        SecurityConnectionKind::PodmanHost => Some(FactRelation {
            column: "podmanHosts",
            is_list: true,
        }),
        SecurityConnectionKind::KubernetesCluster => Some(FactRelation {
            column: "kubernetesClusters",
            is_list: true,
        }),
        SecurityConnectionKind::OpenStackCloud => Some(FactRelation {
            column: "openStackClouds",
            is_list: true,
        }),
        SecurityConnectionKind::NetworkDevice => Some(FactRelation {
            column: "networkDevices",
            is_list: true,
        }),
        SecurityConnectionKind::CloudResource => Some(FactRelation {
            column: "cloudResources",
            is_list: true,
        }),
        SecurityConnectionKind::Service => Some(FactRelation {
            column: "services",
            is_list: true,
        }),
        _ => None,
    }
}

/// Relation on `Alert` for `kind` (`alertRelation`).
pub const fn alert_relation(kind: SecurityConnectionKind) -> Option<FactRelation> {
    match kind {
        SecurityConnectionKind::Monitor => Some(FactRelation {
            column: "monitorId",
            is_list: false,
        }),
        other => incident_relation(other),
    }
}

/// Relation on `Monitor` for `kind` (`monitorRelation`).
pub const fn monitor_relation(kind: SecurityConnectionKind) -> Option<FactRelation> {
    match kind {
        SecurityConnectionKind::Host => Some(FactRelation {
            column: "hosts",
            is_list: true,
        }),
        SecurityConnectionKind::DockerHost => Some(FactRelation {
            column: "dockerHosts",
            is_list: true,
        }),
        SecurityConnectionKind::PodmanHost => Some(FactRelation {
            column: "podmanHosts",
            is_list: true,
        }),
        SecurityConnectionKind::KubernetesCluster => Some(FactRelation {
            column: "kubernetesClusters",
            is_list: true,
        }),
        SecurityConnectionKind::OpenStackCloud => Some(FactRelation {
            column: "openStackClouds",
            is_list: true,
        }),
        SecurityConnectionKind::CloudResource => Some(FactRelation {
            column: "cloudResources",
            is_list: true,
        }),
        SecurityConnectionKind::Service => Some(FactRelation {
            column: "services",
            is_list: true,
        }),
        _ => None,
    }
}

/// Whether `kind` has recent changes read (`hasRecentChanges`).
pub const fn has_recent_changes(kind: SecurityConnectionKind) -> bool {
    !matches!(
        kind,
        SecurityConnectionKind::User
            | SecurityConnectionKind::NetworkDevice
            | SecurityConnectionKind::Monitor
    )
}

fn record_key(kind: SecurityConnectionKind, id: &str) -> String {
    format!("{}:{id}", kind.as_str())
}

fn text_of_val(value: Option<&Value>) -> Option<String> {
    let value = value?;
    value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Reads a case's entities and window as `props` (`SecurityConnections.readCaseWindow`).
///
/// # Errors
///
/// Propagates `DbError` if the caller's read fails or is refused.
pub async fn read_case_window(
    service: &PgService,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<CaseWindow>, DbError> {
    let tbl = table("SecurityCase")?;
    let found = service
        .find_by(
            tbl,
            object([
                ("_id", json!(security_case_id.to_string())),
                ("projectId", json!(project_id.to_string())),
            ]),
            Some(&select(&[
                "_id",
                "projectId",
                "entities",
                "firstDetectedAt",
                "lastDetectedAt",
                "createdAt",
            ])),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;
    let Some(row) = found.rows.into_iter().next() else {
        return Ok(None);
    };
    let entities = read_security_entities(row.get("entities"));
    let first = row.get("firstDetectedAt").and_then(date_of);
    let last = row.get("lastDetectedAt").and_then(date_of);
    let created = row.get("createdAt").and_then(date_of);
    Ok(Some(CaseWindow {
        entities,
        window: get_case_connection_window(first, last, created, now),
    }))
}

/// Reads a case's entities, window, and log sources (`SecurityConnections.readCaseScope`).
///
/// # Errors
///
/// Propagates `DbError` if reading the case fails or is refused.
pub async fn read_case_scope(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<CaseConnectionScope>, DbError> {
    let Some(case_window) =
        read_case_window(service, project_id, security_case_id, props, now).await?
    else {
        return Ok(None);
    };
    let (log_resources, log_owners) = read_log_sources(
        pool,
        clickhouse,
        project_id,
        &case_window.entities,
        case_window.window,
        props,
    )
    .await;
    Ok(Some(CaseConnectionScope {
        entities: case_window.entities,
        window: case_window.window,
        log_resources,
        log_owners,
    }))
}

/// Resolves Connected Signals for a security case (`SecurityConnections.forCase`).
///
/// # Errors
///
/// Propagates `DbError` if reading the case itself fails or is refused.
pub async fn connections_for_case(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<SecurityConnectionsJson>, DbError> {
    let Some(scope) = read_case_scope(
        pool,
        service,
        clickhouse,
        project_id,
        security_case_id,
        props,
        now,
    )
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(
        build_connections(
            pool,
            service,
            clickhouse,
            project_id,
            &scope.entities,
            &scope.log_resources,
            &scope.log_owners,
            scope.window,
            props,
        )
        .await,
    ))
}

/// Filters resolved records to exact matches of Affected Resources kinds, capped at
/// `SECURITY_CONNECTION_MAX_RESOURCES` (`getLinkableRecords`).
pub fn get_linkable_records(records: Vec<SecurityConnectedRecord>) -> Vec<SecurityConnectedRecord> {
    records
        .into_iter()
        .filter(|record| {
            record.certainty == SecurityConnectionCertainty::Exact
                && record.kind.is_affected_resource()
        })
        .take(SECURITY_CONNECTION_MAX_RESOURCES)
        .collect()
}

fn root_pg_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    )
}

/// Exact linkable OneUptime records a security case names, as OneUptime (root)
/// (`SecurityConnections.readIncidentLinks`).
///
/// # Errors
///
/// Propagates `DbError` if reading the security case row itself fails.
pub async fn read_incident_links(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    security_case_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<SecurityConnectedRecord>, DbError> {
    let service = root_pg_service(pool);
    let props = InteractionProps::root();
    let Some(scope) = read_case_scope(
        pool,
        &service,
        clickhouse,
        project_id,
        security_case_id,
        &props,
        now,
    )
    .await?
    else {
        return Ok(Vec::new());
    };
    let resolved = resolve_linkable_records(
        pool,
        &service,
        project_id,
        &scope.entities,
        &scope.log_resources,
        &scope.log_owners,
        &props,
    )
    .await;
    Ok(get_linkable_records(resolved.records))
}

/// Exact linkable OneUptime records named by `entities` and event log sources in `window`, as
/// OneUptime (root) (`SecurityConnections.readEntityLinks`).
pub async fn read_entity_links(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    entities: &[SecurityEntity],
    window: SecurityConnectionWindow,
) -> Vec<SecurityConnectedRecord> {
    if entities.is_empty() {
        return Vec::new();
    }
    let service = root_pg_service(pool);
    let props = InteractionProps::root();
    let (log_resources, log_owners) =
        read_log_sources(pool, clickhouse, project_id, entities, window, &props).await;
    let resolved = resolve_linkable_records(
        pool,
        &service,
        project_id,
        entities,
        &log_resources,
        &log_owners,
        &props,
    )
    .await;
    get_linkable_records(resolved.records)
}

/// Resolves Connected Signals for explicit entities (`SecurityConnections.forEntities`).
#[allow(clippy::too_many_arguments)]
pub async fn connections_for_entities(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    entities: &[SecurityEntity],
    time: Option<DateTime<Utc>>,
    mut log_resources: Vec<SecurityLogResource>,
    mut log_owners: Vec<SecurityLogOwner>,
    should_read_log_resources: bool,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> SecurityConnectionsJson {
    let anchor = time.filter(|t| *t <= now).unwrap_or(now);
    let window = get_event_connection_window(anchor, now);
    if should_read_log_resources {
        let (found_resources, found_owners) =
            read_log_sources(pool, clickhouse, project_id, entities, window, props).await;
        log_resources.extend(found_resources);
        log_owners.extend(found_owners);
    }
    build_connections(
        pool,
        service,
        clickhouse,
        project_id,
        entities,
        &log_resources,
        &log_owners,
        window,
        props,
    )
    .await
}

/// Core builder shared by `forCase`, `forEntities`, and `SecurityCaseImpact` (`SecurityConnections.build`).
#[allow(clippy::too_many_arguments)]
pub async fn build_connections(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    entities: &[SecurityEntity],
    log_resources: &[SecurityLogResource],
    log_owners: &[SecurityLogOwner],
    window: SecurityConnectionWindow,
    props: &InteractionProps,
) -> SecurityConnectionsJson {
    let resolved = resolve_connected_records(
        pool,
        service,
        project_id,
        entities,
        log_resources,
        log_owners,
        props,
    )
    .await;
    let has_more_resources = resolved.records.len() > SECURITY_CONNECTION_MAX_RESOURCES;
    let listed: Vec<SecurityConnectedRecord> = resolved
        .records
        .into_iter()
        .take(SECURITY_CONNECTION_MAX_RESOURCES)
        .collect();
    let facts = read_facts(
        pool, service, clickhouse, project_id, &listed, window, props,
    )
    .await;

    let resources = listed
        .into_iter()
        .map(|record| {
            let key = record_key(record.kind, &record.id);
            to_connected_resource_json(record, facts.get(&key))
        })
        .collect();

    SecurityConnectionsJson {
        window_start: iso(window.start),
        window_end: iso(window.end),
        resources,
        has_more_resources,
        unmatched: resolved.unmatched,
        unreadable_kinds: resolved.unreadable_kinds,
        failed_kinds: resolved.failed_kinds,
    }
}

struct RecordFacts {
    active_incidents: Option<SecurityConnectionRecordListJson>,
    active_alerts: Option<SecurityConnectionRecordListJson>,
    monitors: Option<SecurityConnectionRecordListJson>,
    recent_changes: Option<Vec<SecurityConnectionChangeJson>>,
    inventory_item_id: Option<String>,
    on_call_schedules: Option<Option<SecurityConnectionScheduleListJson>>,
    teams: Option<Option<SecurityConnectionRecordListJson>>,
}

fn to_connected_resource_json(
    record: SecurityConnectedRecord,
    facts: Option<&RecordFacts>,
) -> SecurityConnectedResourceJson {
    let is_user = record.kind == SecurityConnectionKind::User;
    SecurityConnectedResourceJson {
        kind: record.kind,
        id: record.id,
        name: record.name,
        certainty: record.certainty,
        matches: record
            .matches
            .into_iter()
            .map(|m: SecurityConnectionMatch| SecurityConnectionMatchJson {
                entity_type: m.entity.entity_type,
                entity_value: m.entity.value,
                certainty: m.certainty,
                reason: m.reason,
                matched_value: m.matched_value,
            })
            .collect(),
        active_incidents: facts.and_then(|f| f.active_incidents.clone()),
        active_alerts: facts.and_then(|f| f.active_alerts.clone()),
        monitors: facts.and_then(|f| f.monitors.clone()),
        recent_changes: facts.and_then(|f| f.recent_changes.clone()),
        inventory_item_id: facts.and_then(|f| f.inventory_item_id.clone()),
        status: record.status,
        on_call_schedules: if is_user {
            Some(facts.and_then(|f| f.on_call_schedules.clone().flatten()))
        } else {
            None
        },
        teams: if is_user {
            Some(facts.and_then(|f| f.teams.clone().flatten()))
        } else {
            None
        },
    }
}

async fn read_facts(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    records: &[SecurityConnectedRecord],
    window: SecurityConnectionWindow,
    props: &InteractionProps,
) -> HashMap<String, RecordFacts> {
    let mut facts = HashMap::new();
    if records.is_empty() {
        return facts;
    }

    let mut by_kind: HashMap<SecurityConnectionKind, Vec<String>> = HashMap::new();
    for record in records {
        by_kind
            .entry(record.kind)
            .or_default()
            .push(record.id.clone());
    }
    let member_ids: Vec<String> = by_kind
        .get(&SecurityConnectionKind::User)
        .cloned()
        .unwrap_or_default();

    let (incidents, alerts, monitors, changes, inventory, schedules, teams) = tokio::join!(
        read_active_incidents(pool, service, project_id, &by_kind, props),
        read_active_alerts(pool, service, project_id, &by_kind, props),
        read_monitors(service, project_id, &by_kind, props),
        read_recent_changes(pool, clickhouse, project_id, &by_kind, window, props),
        read_inventory_items(service, project_id, records, props),
        read_member_schedules(service, project_id, &member_ids, props),
        read_member_teams(service, project_id, &member_ids, props),
    );

    for record in records {
        let key = record_key(record.kind, &record.id);
        let empty = || SecurityConnectionRecordListJson {
            count: 0,
            items: Vec::new(),
        };
        let is_member = record.kind == SecurityConnectionKind::User;

        facts.insert(
            key.clone(),
            RecordFacts {
                active_incidents: if incident_relation(record.kind).is_some() {
                    incidents
                        .as_ref()
                        .map(|m| m.get(&key).cloned().unwrap_or_else(empty))
                } else {
                    None
                },
                active_alerts: if alert_relation(record.kind).is_some() {
                    alerts
                        .as_ref()
                        .map(|m| m.get(&key).cloned().unwrap_or_else(empty))
                } else {
                    None
                },
                monitors: if monitor_relation(record.kind).is_some() {
                    monitors
                        .as_ref()
                        .map(|m| m.get(&key).cloned().unwrap_or_else(empty))
                } else {
                    None
                },
                recent_changes: if has_recent_changes(record.kind) {
                    changes
                        .as_ref()
                        .map(|m| m.get(&key).cloned().unwrap_or_default())
                } else {
                    None
                },
                inventory_item_id: inventory.get(&key).cloned(),
                on_call_schedules: if is_member {
                    Some(schedules.as_ref().map(|m| {
                        m.get(&record.id)
                            .cloned()
                            .unwrap_or(SecurityConnectionScheduleListJson {
                                count: 0,
                                items: Vec::new(),
                            })
                    }))
                } else {
                    None
                },
                teams: if is_member {
                    Some(
                        teams
                            .as_ref()
                            .map(|m| m.get(&record.id).cloned().unwrap_or_else(empty)),
                    )
                } else {
                    None
                },
            },
        );
    }

    facts
}

fn add_to_record_list(
    lists: &mut HashMap<String, SecurityConnectionRecordListJson>,
    key: String,
    item: SecurityConnectionRecordJson,
) {
    let list = lists
        .entry(key)
        .or_insert_with(|| SecurityConnectionRecordListJson {
            count: 0,
            items: Vec::new(),
        });
    list.count += 1;
    if list.items.len() < SECURITY_CONNECTION_MAX_LISTED {
        list.items.push(item);
    }
}

pub fn related_ids_from_row(row: &PgRow, relation: FactRelation) -> Vec<String> {
    let Some(val) = row.get(relation.column) else {
        return Vec::new();
    };
    if !relation.is_list {
        return relation_id::read(val).into_iter().collect();
    }
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            item.get("_id")
                .or_else(|| item.get("id"))
                .and_then(relation_id::read)
        })
        .collect()
}

async fn read_unresolved_state_ids(
    pool: &PgPool,
    table_name: &str,
    project_id: Uuid,
) -> Result<Vec<String>, String> {
    let sql = format!(
        r#"SELECT "_id", COALESCE("order", 0)::bigint AS "ord", COALESCE("isResolvedState", FALSE) AS "is_res"
           FROM "{table_name}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC"#
    );
    let rows: Vec<(Uuid, i64, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    let resolved_order = rows
        .iter()
        .find(|(_, _, is_res)| *is_res)
        .map(|(_, ord, _)| *ord);
    Ok(rows
        .into_iter()
        .filter(|(_, ord, is_res)| {
            if *is_res {
                return false;
            }
            resolved_order.is_none_or(|res_ord| *ord < res_ord)
        })
        .map(|(id, _, _)| id.to_string())
        .collect())
}

async fn read_active_incidents(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    by_kind: &HashMap<SecurityConnectionKind, Vec<String>>,
    props: &InteractionProps,
) -> Option<HashMap<String, SecurityConnectionRecordListJson>> {
    let unresolved = match read_unresolved_state_ids(pool, "IncidentState", project_id).await {
        Ok(ids) => ids,
        Err(error) => {
            tracing::error!(%error, "Security connections: incident states could not be read");
            return None;
        }
    };
    if unresolved.is_empty() {
        return Some(HashMap::new());
    }
    let tbl = table("Incident").ok()?;
    let mut lists = HashMap::new();
    let sort = object([("createdAt", json!("DESC"))]);

    for (kind, ids) in by_kind {
        let Some(relation) = incident_relation(*kind) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut query = object([
            ("projectId", json!(project_id.to_string())),
            (
                "currentIncidentStateId",
                json!({ "_type": "Includes", "value": unresolved }),
            ),
        ]);
        query.insert(
            relation.column.to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
        let mut sel = select(&["_id", "title", "incidentNumber", "incidentNumberWithPrefix"]);
        sel.insert(
            "currentIncidentState".to_string(),
            json!({ "name": true, "color": true }),
        );
        sel.insert(
            relation.column.to_string(),
            if relation.is_list {
                json!({ "_id": true })
            } else {
                json!(true)
            },
        );
        let rows = match service
            .find_by(
                tbl,
                query,
                Some(&sel),
                Some(&sort),
                0,
                MAX_FACT_ROWS_READ,
                props,
                false,
            )
            .await
        {
            Ok(found) => found.rows,
            Err(error) => {
                if !is_refused_db_error(&error) {
                    tracing::error!(%error, "Security connections: active incidents could not be read");
                }
                return None;
            }
        };
        for row in rows {
            let number = text_of_val(row.get("incidentNumberWithPrefix")).or_else(|| {
                row.get("incidentNumber")
                    .and_then(|v| v.as_i64().map(|n| format!("#{n}")))
            });
            let state = row.get("currentIncidentState");
            let item = SecurityConnectionRecordJson {
                id: id_of(&row, "_id").unwrap_or_default(),
                title: text_of_val(row.get("title")).unwrap_or_default(),
                number,
                state_name: text_of_val(state.and_then(|s| s.get("name"))),
                state_color: text_of_val(state.and_then(|s| s.get("color"))),
            };
            for rid in related_ids_from_row(&row, relation) {
                if wanted.contains(rid.as_str()) {
                    add_to_record_list(&mut lists, record_key(*kind, &rid), item.clone());
                }
            }
        }
    }
    Some(lists)
}

async fn read_active_alerts(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    by_kind: &HashMap<SecurityConnectionKind, Vec<String>>,
    props: &InteractionProps,
) -> Option<HashMap<String, SecurityConnectionRecordListJson>> {
    let unresolved = match read_unresolved_state_ids(pool, "AlertState", project_id).await {
        Ok(ids) => ids,
        Err(error) => {
            tracing::error!(%error, "Security connections: alert states could not be read");
            return None;
        }
    };
    if unresolved.is_empty() {
        return Some(HashMap::new());
    }
    let tbl = table("Alert").ok()?;
    let mut lists = HashMap::new();
    let sort = object([("createdAt", json!("DESC"))]);

    for (kind, ids) in by_kind {
        let Some(relation) = alert_relation(*kind) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut query = object([
            ("projectId", json!(project_id.to_string())),
            (
                "currentAlertStateId",
                json!({ "_type": "Includes", "value": unresolved }),
            ),
        ]);
        query.insert(
            relation.column.to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
        let mut sel = select(&["_id", "title", "alertNumber", "alertNumberWithPrefix"]);
        sel.insert(
            "currentAlertState".to_string(),
            json!({ "name": true, "color": true }),
        );
        sel.insert(
            relation.column.to_string(),
            if relation.is_list {
                json!({ "_id": true })
            } else {
                json!(true)
            },
        );
        let rows = match service
            .find_by(
                tbl,
                query,
                Some(&sel),
                Some(&sort),
                0,
                MAX_FACT_ROWS_READ,
                props,
                false,
            )
            .await
        {
            Ok(found) => found.rows,
            Err(error) => {
                if !is_refused_db_error(&error) {
                    tracing::error!(%error, "Security connections: active alerts could not be read");
                }
                return None;
            }
        };
        for row in rows {
            let number = text_of_val(row.get("alertNumberWithPrefix")).or_else(|| {
                row.get("alertNumber")
                    .and_then(|v| v.as_i64().map(|n| format!("#{n}")))
            });
            let state = row.get("currentAlertState");
            let item = SecurityConnectionRecordJson {
                id: id_of(&row, "_id").unwrap_or_default(),
                title: text_of_val(row.get("title")).unwrap_or_default(),
                number,
                state_name: text_of_val(state.and_then(|s| s.get("name"))),
                state_color: text_of_val(state.and_then(|s| s.get("color"))),
            };
            for rid in related_ids_from_row(&row, relation) {
                if wanted.contains(rid.as_str()) {
                    add_to_record_list(&mut lists, record_key(*kind, &rid), item.clone());
                }
            }
        }
    }
    Some(lists)
}

async fn read_monitors(
    service: &PgService,
    project_id: Uuid,
    by_kind: &HashMap<SecurityConnectionKind, Vec<String>>,
    props: &InteractionProps,
) -> Option<HashMap<String, SecurityConnectionRecordListJson>> {
    let tbl = table("Monitor").ok()?;
    let mut lists = HashMap::new();
    let sort = object([("name", json!("ASC"))]);

    for (kind, ids) in by_kind {
        let Some(relation) = monitor_relation(*kind) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut query = object([("projectId", json!(project_id.to_string()))]);
        query.insert(
            relation.column.to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
        let mut sel = select(&["_id", "name"]);
        sel.insert(
            "currentMonitorStatus".to_string(),
            json!({ "name": true, "color": true }),
        );
        sel.insert(
            relation.column.to_string(),
            if relation.is_list {
                json!({ "_id": true })
            } else {
                json!(true)
            },
        );
        let rows = match service
            .find_by(
                tbl,
                query,
                Some(&sel),
                Some(&sort),
                0,
                MAX_FACT_ROWS_READ,
                props,
                false,
            )
            .await
        {
            Ok(found) => found.rows,
            Err(error) => {
                if !is_refused_db_error(&error) {
                    tracing::error!(%error, "Security connections: monitors could not be read");
                }
                return None;
            }
        };
        for row in rows {
            let status = row.get("currentMonitorStatus");
            let item = SecurityConnectionRecordJson {
                id: id_of(&row, "_id").unwrap_or_default(),
                title: text_of_val(row.get("name")).unwrap_or_default(),
                number: None,
                state_name: text_of_val(status.and_then(|s| s.get("name"))),
                state_color: text_of_val(status.and_then(|s| s.get("color"))),
            };
            for rid in related_ids_from_row(&row, relation) {
                if wanted.contains(rid.as_str()) {
                    add_to_record_list(&mut lists, record_key(*kind, &rid), item.clone());
                }
            }
        }
    }
    Some(lists)
}

async fn read_member_schedules(
    service: &PgService,
    project_id: Uuid,
    user_ids: &[String],
    props: &InteractionProps,
) -> Option<HashMap<String, SecurityConnectionScheduleListJson>> {
    let mut lists = HashMap::new();
    if user_ids.is_empty() {
        return Some(lists);
    }
    let layer_tbl = table("OnCallDutyPolicyScheduleLayerUser").ok()?;
    let sched_tbl = table("OnCallDutyPolicySchedule").ok()?;

    let layer_select = select(&["userId", "onCallDutyPolicyScheduleId"]);
    let sched_select = select(&["_id", "name", "currentUserIdOnRoster"]);
    let sched_sort = object([("name", json!("ASC"))]);

    let (layer_res, on_call_res) = tokio::join!(
        service.find_by(
            layer_tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("userId", json!({ "_type": "Includes", "value": user_ids })),
            ]),
            Some(&layer_select),
            None,
            0,
            MAX_FACT_ROWS_READ,
            props,
            false,
        ),
        service.find_by(
            sched_tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                (
                    "currentUserIdOnRoster",
                    json!({ "_type": "Includes", "value": user_ids }),
                ),
            ]),
            Some(&sched_select),
            Some(&sched_sort),
            0,
            MAX_FACT_ROWS_READ,
            props,
            false,
        ),
    );

    let layer_users = match layer_res {
        Ok(found) => found.rows,
        Err(error) => {
            if !is_refused_db_error(&error) {
                tracing::error!(%error, "Security connections: member schedule layers could not be read");
            }
            return None;
        }
    };
    let on_call_now = match on_call_res {
        Ok(found) => found.rows,
        Err(error) => {
            if !is_refused_db_error(&error) {
                tracing::error!(%error, "Security connections: member on-call schedules could not be read");
            }
            return None;
        }
    };

    let mut schedule_ids_of: HashMap<String, HashSet<String>> = HashMap::new();
    for row in layer_users {
        if let (Some(uid), Some(sid)) = (
            id_of(&row, "userId"),
            id_of(&row, "onCallDutyPolicyScheduleId"),
        ) {
            schedule_ids_of.entry(uid).or_default().insert(sid);
        }
    }

    let mut names: HashMap<String, String> = HashMap::new();
    let mut on_call_for: HashSet<(String, String)> = HashSet::new();
    for row in on_call_now {
        if let (Some(sid), Some(uid)) = (id_of(&row, "_id"), id_of(&row, "currentUserIdOnRoster")) {
            names.insert(
                sid.clone(),
                text_of_val(row.get("name")).unwrap_or_default(),
            );
            on_call_for.insert((uid.clone(), sid.clone()));
            schedule_ids_of.entry(uid).or_default().insert(sid);
        }
    }

    let unnamed: Vec<String> = schedule_ids_of
        .values()
        .flatten()
        .filter(|sid| !names.contains_key(*sid))
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !unnamed.is_empty() {
        let limit = u32::try_from(unnamed.len()).unwrap_or(MAX_FACT_ROWS_READ);
        match service
            .find_by(
                sched_tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    ("_id", json!({ "_type": "Includes", "value": unnamed })),
                ]),
                Some(&select(&["_id", "name"])),
                None,
                0,
                limit,
                props,
                false,
            )
            .await
        {
            Ok(found) => {
                for row in found.rows {
                    if let Some(sid) = id_of(&row, "_id") {
                        names.insert(sid, text_of_val(row.get("name")).unwrap_or_default());
                    }
                }
            }
            Err(error) => {
                if !is_refused_db_error(&error) {
                    tracing::error!(%error, "Security connections: schedule names could not be read");
                }
                return None;
            }
        }
    }

    for (uid, sids) in schedule_ids_of {
        let mut items: Vec<SecurityConnectionScheduleJson> = sids
            .into_iter()
            .filter_map(|sid| {
                let name = names.get(&sid)?.clone();
                Some(SecurityConnectionScheduleJson {
                    is_on_call_now: on_call_for.contains(&(uid.clone(), sid.clone())),
                    id: sid,
                    name,
                })
            })
            .collect();
        items.sort_by(|a, b| {
            b.is_on_call_now
                .cmp(&a.is_on_call_now)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        let count = items.len();
        items.truncate(SECURITY_CONNECTION_MAX_LISTED);
        lists.insert(uid, SecurityConnectionScheduleListJson { count, items });
    }

    Some(lists)
}

async fn read_member_teams(
    service: &PgService,
    project_id: Uuid,
    user_ids: &[String],
    props: &InteractionProps,
) -> Option<HashMap<String, SecurityConnectionRecordListJson>> {
    let mut lists = HashMap::new();
    if user_ids.is_empty() {
        return Some(lists);
    }
    let tbl = table("TeamMember").ok()?;
    let mut sel = select(&["userId", "teamId"]);
    sel.insert("team".to_string(), json!({ "name": true }));

    let rows = match service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("userId", json!({ "_type": "Includes", "value": user_ids })),
                ("hasAcceptedInvitation", json!(true)),
            ]),
            Some(&sel),
            None,
            0,
            MAX_FACT_ROWS_READ,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            if !is_refused_db_error(&error) {
                tracing::error!(%error, "Security connections: member teams could not be read");
            }
            return None;
        }
    };

    let mut teams_of: HashMap<String, HashMap<String, String>> = HashMap::new();
    for row in rows {
        let Some(uid) = id_of(&row, "userId") else {
            continue;
        };
        let Some(tid) = id_of(&row, "teamId") else {
            continue;
        };
        let name = text_of_val(row.get("team").and_then(|t| t.get("name"))).unwrap_or_default();
        teams_of.entry(uid).or_default().insert(tid, name);
    }

    for (uid, teams) in teams_of {
        let mut items: Vec<SecurityConnectionRecordJson> = teams
            .into_iter()
            .map(|(id, title)| SecurityConnectionRecordJson {
                id,
                title,
                number: None,
                state_name: None,
                state_color: None,
            })
            .collect();
        items.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.title.cmp(&b.title))
        });
        let count = items.len();
        items.truncate(SECURITY_CONNECTION_MAX_LISTED);
        lists.insert(uid, SecurityConnectionRecordListJson { count, items });
    }

    Some(lists)
}

async fn read_recent_changes(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    by_kind: &HashMap<SecurityConnectionKind, Vec<String>>,
    window: SecurityConnectionWindow,
    props: &InteractionProps,
) -> Option<HashMap<String, Vec<SecurityConnectionChangeJson>>> {
    let mut key_of_id: HashMap<String, String> = HashMap::new();
    for (kind, ids) in by_kind {
        if !has_recent_changes(*kind) {
            continue;
        }
        for id in ids {
            key_of_id.insert(id.clone(), record_key(*kind, id));
        }
    }
    if key_of_id.is_empty() {
        return Some(HashMap::new());
    }
    let ch = clickhouse?;
    let filter = match service_filter_of(Some(pool), props, TABLE_CHANGE_EVENT_V1, None).await {
        Ok(filter) => filter,
        Err(error) => {
            if !is_refused_analytics_error(&error) {
                tracing::error!(%error, "Security connections: change event filter could not be read");
            }
            return None;
        }
    };

    let mut stmt = Statement::new();
    let head = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM {}.{TABLE_CHANGE_EVENT_V1} WHERE projectId = ",
        ch.database()
    );
    stmt.push_sql(&head)
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window.end),
        );
    push_event_filter(&mut stmt, &filter);
    let tail = format!(" ORDER BY time DESC LIMIT {MAX_CHANGES_READ}");
    stmt.push_sql(&tail);

    let settings = QuerySettings {
        max_execution_time_secs: Some(SECURITY_TELEMETRY_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    let rows = match ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "Security connections: recent changes could not be read");
            return None;
        }
    };

    let mut changes: HashMap<String, Vec<SecurityConnectionChangeJson>> = HashMap::new();
    for row in rows {
        let Some(time) = parse_clickhouse_date(row.get("time")) else {
            continue;
        };
        let attrs = row
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let primary_id = row
            .get("primaryEntityId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let k8s_cluster_id = attrs
            .get("oneuptime.kubernetes.cluster.id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resource_id = attrs
            .get("oneuptime.resource.id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut matched_keys: Vec<String> = Vec::new();
        for id in [primary_id, k8s_cluster_id, resource_id]
            .into_iter()
            .flatten()
        {
            if let Some(key) = key_of_id.get(id) {
                if !matched_keys.contains(key) {
                    matched_keys.push(key.clone());
                }
            }
        }
        if matched_keys.is_empty() {
            continue;
        }

        let title = row
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let event_type = row
            .get("eventType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("change")
            .to_string();
        let id = row
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let cloud_change = read_cloud_change_title_facts(Some(&title), &attrs);
        let cloud_health = read_cloud_health_title_facts(Some(&title), &attrs);

        for key in matched_keys {
            let list = changes.entry(key).or_default();
            if list.len() < SECURITY_CONNECTION_MAX_LISTED {
                list.push(SecurityConnectionChangeJson {
                    id: id.clone(),
                    time: iso(time),
                    title: title.clone(),
                    event_type: event_type.clone(),
                    cloud_change: cloud_change.clone(),
                    cloud_health: cloud_health.clone(),
                });
            }
        }
    }

    Some(changes)
}

async fn read_inventory_items(
    service: &PgService,
    project_id: Uuid,
    records: &[SecurityConnectedRecord],
    props: &InteractionProps,
) -> HashMap<String, String> {
    let project_str = project_id.to_string();
    let mut record_of_key: HashMap<String, String> = HashMap::new();
    for record in records {
        let entity_key = match record.kind {
            SecurityConnectionKind::Host => record
                .identity
                .as_deref()
                .map(|ident| key_for_host(&project_str, ident)),
            SecurityConnectionKind::KubernetesCluster => record
                .identity
                .as_deref()
                .map(|ident| key_for_k8s_cluster(&project_str, ident)),
            SecurityConnectionKind::OpenStackCloud => record
                .identity
                .as_deref()
                .map(|ident| key_for_openstack_cloud(&project_str, ident)),
            SecurityConnectionKind::Service => record
                .identity
                .as_deref()
                .map(|ident| key_for_service(&project_str, ident, None)),
            SecurityConnectionKind::DockerHost => Some(key_for_inventory_entity(
                &project_str,
                "docker.host",
                &record.id,
            )),
            SecurityConnectionKind::PodmanHost => Some(key_for_inventory_entity(
                &project_str,
                "podman.host",
                &record.id,
            )),
            SecurityConnectionKind::NetworkDevice => Some(key_for_inventory_entity(
                &project_str,
                "network.device",
                &record.id,
            )),
            _ => None,
        };
        if let Some(ek) = entity_key {
            record_of_key.insert(ek, record_key(record.kind, &record.id));
        }
    }

    let mut items = HashMap::new();
    if record_of_key.is_empty() {
        return items;
    }
    let Ok(tbl) = table("InventoryItem") else {
        return items;
    };
    let keys: Vec<String> = record_of_key.keys().cloned().collect();
    let limit = u32::try_from(keys.len()).unwrap_or(MAX_FACT_ROWS_READ);
    match service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_str)),
                ("entityKey", json!({ "_type": "Includes", "value": keys })),
            ]),
            Some(&select(&["_id", "entityKey"])),
            None,
            0,
            limit,
            props,
            false,
        )
        .await
    {
        Ok(found) => {
            for row in found.rows {
                if let (Some(id), Some(ek)) =
                    (id_of(&row, "_id"), text_of_val(row.get("entityKey")))
                {
                    if let Some(rk) = record_of_key.get(&ek) {
                        items.insert(rk.clone(), id);
                    }
                }
            }
        }
        Err(error) => {
            if !is_refused_db_error(&error) {
                tracing::error!(%error, "Security connections: inventory items could not be read");
            }
        }
    }
    items
}

/// Reads log resources and log owners from `SecurityEventItemV1` for events naming `entities`
/// during `window`, scoped to the caller's readable sources (`readLogSources`).
pub async fn read_log_sources(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    entities: &[SecurityEntity],
    window: SecurityConnectionWindow,
    props: &InteractionProps,
) -> (Vec<SecurityLogResource>, Vec<SecurityLogOwner>) {
    if entities.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let Some(ch) = clickhouse else {
        return (Vec::new(), Vec::new());
    };
    let filter = match service_filter_of(Some(pool), props, "SecurityEventItemV1", None).await {
        Ok(filter) => filter,
        Err(error) => {
            if !is_refused_analytics_error(&error) {
                tracing::error!(%error, "Security connections: security event filter could not be read");
            }
            return (Vec::new(), Vec::new());
        }
    };
    let values: Vec<String> = {
        let mut seen = HashSet::new();
        entities
            .iter()
            .map(|e| e.value.trim().to_string())
            .filter(|v| !v.is_empty() && seen.insert(v.clone()))
            .take(OBSERVABLE_ACTIVITY_MAX_VALUES)
            .collect()
    };
    if values.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let (resources, owners) = tokio::join!(
        find_log_resources_naming(ch, project_id, &values, window, MAX_LOG_RESOURCES, &filter),
        find_log_owners_naming(ch, project_id, &values, window, MAX_LOG_RESOURCES, &filter),
    );
    (resources, owners)
}

async fn find_log_resources_naming(
    ch: &ClickHouseClient,
    project_id: Uuid,
    values: &[String],
    window: SecurityConnectionWindow,
    limit: usize,
    filter: &TelemetryServiceFilter,
) -> Vec<SecurityLogResource> {
    let mut stmt = Statement::new();
    stmt.push_sql("SELECT attributes[")
        .push_param(ChParamType::String, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE)
        .push_sql("] AS resourceType, attributes[")
        .push_param(ChParamType::String, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE)
        .push_sql("] AS resourceId, count() AS eventCount FROM ")
        .push_identifier(ch.database())
        .push_sql(".SecurityEventItemV1 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window.end),
        )
        .push_sql(" AND hasAny(observables, ")
        .push_text_array_param(values, ParamOptions::read_by_index())
        .push_sql(") AND has(attributeKeys, ")
        .push_param(ChParamType::String, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE)
        .push_sql(")");
    push_event_filter(&mut stmt, filter);
    stmt.push_sql(
        " GROUP BY resourceType, resourceId ORDER BY eventCount DESC, resourceId ASC LIMIT ",
    )
    .push_param(ChParamType::Int64, limit.clamp(1, 100).to_string());

    let settings = QuerySettings {
        max_execution_time_secs: Some(SECURITY_TELEMETRY_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = match ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "Security connections: log resources behind events could not be read");
            return Vec::new();
        }
    };
    rows.into_iter()
        .filter_map(|row| {
            let res_type = row
                .get("resourceType")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let res_id = row
                .get("resourceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            (!res_type.is_empty() && Uuid::parse_str(res_id).is_ok()).then(|| SecurityLogResource {
                resource_type: res_type.to_string(),
                id: res_id.to_string(),
            })
        })
        .collect()
}

async fn find_log_owners_naming(
    ch: &ClickHouseClient,
    project_id: Uuid,
    values: &[String],
    window: SecurityConnectionWindow,
    limit: usize,
    filter: &TelemetryServiceFilter,
) -> Vec<SecurityLogOwner> {
    let mut stmt = Statement::new();
    stmt.push_sql("SELECT attributes[")
        .push_param(ChParamType::String, SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE)
        .push_sql("] AS cloudResourceId, attributes[")
        .push_param(ChParamType::String, SECURITY_LOG_FUNCTION_ATTRIBUTE)
        .push_sql("] AS functionName, count() AS eventCount FROM ")
        .push_identifier(ch.database())
        .push_sql(".SecurityEventItemV1 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(window.end),
        )
        .push_sql(" AND hasAny(observables, ")
        .push_text_array_param(values, ParamOptions::read_by_index())
        .push_sql(") AND (has(attributeKeys, ")
        .push_param(ChParamType::String, SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE)
        .push_sql(") OR has(attributeKeys, ")
        .push_param(ChParamType::String, SECURITY_LOG_FUNCTION_ATTRIBUTE)
        .push_sql("))");
    push_event_filter(&mut stmt, filter);
    stmt.push_sql(
        " GROUP BY cloudResourceId, functionName ORDER BY eventCount DESC, cloudResourceId ASC, functionName ASC LIMIT ",
    )
    .push_param(ChParamType::Int64, limit.clamp(1, 100).to_string());

    let settings = QuerySettings {
        max_execution_time_secs: Some(SECURITY_TELEMETRY_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = match ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "Security connections: log owners behind events could not be read");
            return Vec::new();
        }
    };
    let mut owners = Vec::new();
    for row in rows {
        let cloud_id = row
            .get("cloudResourceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if !cloud_id.is_empty() {
            owners.push(SecurityLogOwner {
                kind: SecurityConnectionKind::CloudResource,
                value: cloud_id.to_string(),
            });
        }
        let fn_name = row
            .get("functionName")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if !fn_name.is_empty() {
            owners.push(SecurityLogOwner {
                kind: SecurityConnectionKind::ServerlessFunction,
                value: fn_name.to_string(),
            });
        }
    }
    dedupe_security_log_owners(owners)
}

/// Helper reading a JSON map attribute string (reused by `SecurityCaseImpact` / `SecurityCaseStory`).
pub fn change_event_attr<'a>(attrs: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    attrs
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
#[path = "connections_tests.rs"]
mod connections_tests;
