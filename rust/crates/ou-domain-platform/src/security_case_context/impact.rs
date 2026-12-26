//! What a security case puts at risk (`POST /api/security-case-context/impact`).
//!
//! 1:1 port of Node's `Utils/SecurityCase/SecurityCaseEdgeFacts.ts`,
//! `Utils/SecurityCase/SecurityCaseImpactFacts.ts`, and
//! `Server/Utils/SecurityCase/Context/SecurityCaseImpact.ts`.

use super::data_at_risk::{read_data_at_risk, SecurityCaseDataAtRiskJson};
use super::{
    col_str, get_request_outcome_rank, id_of, id_of_val, int_of_val, iso, object,
    read_security_case_context_scope, select, table, text_of_val, SecurityCaseContextScope,
    SourceTracker, CONTEXT_READ_TIMEOUT_SECS, HTTP_ACTIVITY_CLASS_UID,
};
use crate::security_case_connections::connections::{
    connections_for_case, has_recent_changes, monitor_relation, SecurityConnectedResourceJson,
    SecurityConnectionChangeJson, SecurityConnectionRecordListJson,
};
use crate::security_case_connections::match_rules::{
    read_record_addresses_from_parts, read_record_addresses_from_str,
};
use crate::security_case_connections::{
    parse_clickhouse_date, parse_clickhouse_u64, read_cloud_change_title_facts,
    read_cloud_health_title_facts, CloudChangeTitleFacts, CloudHealthTitleFacts,
    SecurityConnectionCertainty, SecurityConnectionKind,
};
use crate::security_event_scope::push_event_filter;
use crate::security_signals::entities::{SecurityEntity, ENTITY_IP_ADDRESS};
use crate::state::PlatformStore;
use crate::telemetry_reads::service_filter_of;
use crate::topology::{store_for_reader, TopologyEntityRequest, TopologyEntityTarget};
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use ou_telemetry::otlp_codec::TABLE_CHANGE_EVENT_V1;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// ClickHouse table name for network flows (`AnalyticsTableName.NetworkFlow`).
const TABLE_NETWORK_FLOW_V1: &str = "NetworkFlowV1";

/// Maximum peers listed per section for one record (`SECURITY_CASE_IMPACT_MAX_PEERS`).
pub const SECURITY_CASE_IMPACT_MAX_PEERS: usize = 8;
/// Maximum flow peers returned (`SECURITY_CASE_IMPACT_MAX_FLOW_PEERS`).
pub const SECURITY_CASE_IMPACT_MAX_FLOW_PEERS: usize = 10;
/// Maximum case addresses queried for flows/edge (`SECURITY_CASE_IMPACT_MAX_FLOW_ADDRESSES`).
pub const SECURITY_CASE_IMPACT_MAX_FLOW_ADDRESSES: usize = 10;
/// Maximum status pages returned (`SECURITY_CASE_IMPACT_MAX_STATUS_PAGES`).
pub const SECURITY_CASE_IMPACT_MAX_STATUS_PAGES: usize = 10;
/// Maximum owners per kind listed per record (`SECURITY_CASE_IMPACT_MAX_OWNERS`).
pub const SECURITY_CASE_IMPACT_MAX_OWNERS: usize = 10;
/// Maximum internet exposure evidence entries (`SECURITY_CASE_IMPACT_MAX_EVIDENCE`).
pub const SECURITY_CASE_IMPACT_MAX_EVIDENCE: usize = 5;
/// Service map lookback window in days (`SECURITY_CASE_IMPACT_DEPENDENCY_WINDOW_IN_DAYS`).
pub const SECURITY_CASE_IMPACT_DEPENDENCY_WINDOW_IN_DAYS: i64 = 7;

/// Change lookback before case window (`IMPACT_CHANGE_LOOKBACK_IN_DAYS`).
const IMPACT_CHANGE_LOOKBACK_IN_DAYS: i64 = 7;
/// Maximum change rows read per query (`IMPACT_MAX_CHANGES_READ`).
const IMPACT_MAX_CHANGES_READ: u32 = 200;
/// Maximum cloud resources queried for attribute-keyed changes (`IMPACT_MAX_CLOUD_RESOURCES_READ`).
const IMPACT_MAX_CLOUD_RESOURCES_READ: usize = 20;
/// Maximum monitors read for status pages (`IMPACT_MAX_MONITORS_READ`).
const IMPACT_MAX_MONITORS_READ: u32 = 100;
/// Maximum reached requests read (`IMPACT_MAX_REACHED_REQUESTS`).
const IMPACT_MAX_REACHED_REQUESTS: usize = 50;
/// Maximum grouped edge activity rows read (`IMPACT_MAX_EDGE_ROWS`).
const IMPACT_MAX_EDGE_ROWS: usize = 500;
/// Maximum edge products listed per address (`MAX_EDGES_PER_ADDRESS`).
const MAX_EDGES_PER_ADDRESS: usize = 5;

const EDGE_ACTION_ATTRIBUTE: &str = "oneuptime.edge.action";
const EDGE_SAMPLE_INTERVAL_ATTRIBUTE: &str = "oneuptime.edge.sample_interval";
const VERSION_FIELD_KEYS: &[&str] = &["service.version", "version", "release", "app.version"];

/// Sources tracked in an impact response (`SecurityCaseImpactSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SecurityCaseImpactSource {
    /// Connected records lookup.
    Records,
    /// Service map / topology dependencies.
    Dependencies,
    /// Monitors.
    Monitors,
    /// Status pages showing those monitors.
    StatusPages,
    /// Owner teams and users.
    Owners,
    /// Change events.
    Changes,
    /// Network flow peers.
    NetworkFlows,
    /// Security events (reached requests & edge activity).
    Events,
    /// Data Security stores and identities.
    DataStores,
}

impl SecurityCaseImpactSource {
    /// Wire string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Records => "Records",
            Self::Dependencies => "Dependencies",
            Self::Monitors => "Monitors",
            Self::StatusPages => "StatusPages",
            Self::Owners => "Owners",
            Self::Changes => "Changes",
            Self::NetworkFlows => "NetworkFlows",
            Self::Events => "Events",
            Self::DataStores => "DataStores",
        }
    }
}

/// Service map peer (`SecurityCaseImpactPeerJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseImpactPeerJson {
    /// Peer entity key.
    pub key: String,
    /// Peer display name.
    pub name: String,
    /// Peer entity type.
    pub r#type: String,
    /// Call count in window, if known.
    pub call_count: Option<i64>,
    /// Error count in window, if known.
    pub error_count: Option<i64>,
}

/// One named owner (`{ id, name }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCaseImpactOwnerEntry {
    /// Team or user UUID.
    pub id: String,
    /// Display name.
    pub name: String,
}

/// Owners of a connected record (`SecurityCaseImpactOwnersJson`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCaseImpactOwnersJson {
    /// Owning teams.
    pub teams: Vec<SecurityCaseImpactOwnerEntry>,
    /// Owning users.
    pub users: Vec<SecurityCaseImpactOwnerEntry>,
}

/// Last change on a connected record (`SecurityCaseImpactRecordJson.lastChange`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseImpactLastChangeJson {
    /// Change event ID.
    pub id: String,
    /// ISO timestamp.
    pub time: String,
    /// Change title.
    pub title: String,
    /// Change event type.
    pub event_type: String,
    /// Optional cloud change title facts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_change: Option<CloudChangeTitleFacts>,
    /// Optional cloud health title facts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_health: Option<CloudHealthTitleFacts>,
    /// Optional version attribute.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// True if change occurred at or before the case's first detection.
    pub is_before_first_detection: bool,
}

/// One connected record with impact details (`SecurityCaseImpactRecordJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseImpactRecordJson {
    /// Record kind.
    pub kind: SecurityConnectionKind,
    /// Record UUID.
    pub id: String,
    /// Record display name.
    pub name: String,
    /// Match certainty.
    pub certainty: SecurityConnectionCertainty,
    /// Linked inventory item UUID if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inventory_item_id: Option<String>,
    /// Downstream service map dependencies.
    pub calls: Option<Vec<SecurityCaseImpactPeerJson>>,
    /// Upstream service map callers.
    pub called_by: Option<Vec<SecurityCaseImpactPeerJson>>,
    /// Infrastructure this record runs on.
    pub runs_on: Option<Vec<SecurityCaseImpactPeerJson>>,
    /// Monitors watching this record.
    pub monitors: Option<SecurityConnectionRecordListJson>,
    /// Teams and users owning this record.
    pub owners: Option<SecurityCaseImpactOwnersJson>,
    /// Most telling change around first detection.
    pub last_change: Option<SecurityCaseImpactLastChangeJson>,
}

/// Status page impacted via monitors (`SecurityCaseImpactStatusPageJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseImpactStatusPageJson {
    /// Status page UUID.
    pub id: String,
    /// Status page name.
    pub name: String,
    /// Monitor UUIDs listed on this status page.
    pub monitor_ids: Vec<String>,
}

/// Network flow peer (`SecurityCaseFlowPeerJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseFlowPeerJson {
    /// Address from the case.
    pub case_address: String,
    /// Peer address.
    pub peer_address: String,
    /// `"out"` or `"in"`.
    pub direction: String,
    /// Total bytes exchanged.
    pub bytes: u64,
    /// Total packets exchanged.
    pub packets: u64,
    /// Latest flow timestamp.
    pub last_seen: Option<String>,
}

/// Internet exposure verdict (`SecurityCaseInternetExposure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityCaseInternetExposure {
    /// Evidence shows internet reachability.
    Yes,
    /// No evidence either way.
    Unknown,
}

/// Kind of internet exposure evidence (`SecurityCaseExposureEvidenceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityCaseExposureEvidenceKind {
    /// Request from a public address reached the app.
    PublicRequestReachedApp,
    /// Record reports a public address of its own.
    PublicAddress,
}

/// One piece of internet exposure evidence (`SecurityCaseExposureEvidenceJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseExposureEvidenceJson {
    /// Evidence kind.
    pub kind: SecurityCaseExposureEvidenceKind,
    /// Public address.
    pub address: String,
    /// Record name for `PublicAddress`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_name: Option<String>,
    /// Timestamp for `PublicRequestReachedApp`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// Request outcome for `PublicRequestReachedApp`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_outcome: Option<String>,
}

/// Internet exposure summary block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCaseInternetJson {
    /// `"Yes"` or `"Unknown"`.
    pub exposure: SecurityCaseInternetExposure,
    /// Evidence items (up to 5).
    pub evidence: Vec<SecurityCaseExposureEvidenceJson>,
}

/// Edge product action tallies for one address (`SecurityCaseEdgeActivityJson`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseEdgeActivityJson {
    /// Edge product name (`vendorName` or `"Edge"`).
    pub edge: String,
    /// Blocked requests.
    pub blocked: u64,
    /// Challenged requests.
    pub challenged: u64,
    /// Requests that passed a challenge.
    pub passed_challenge: u64,
    /// Logged-only requests.
    pub logged: u64,
    /// Allowed/skipped requests.
    pub let_through: u64,
    /// Other edge actions.
    pub other: u64,
    /// Whether any event had `sample_interval > 1`.
    pub is_estimate: bool,
}

/// App-side request outcomes for one address.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseEdgeAppJson {
    /// Rejected (4xx).
    pub rejected: u64,
    /// Reached app (2xx/3xx).
    pub reached_app: u64,
    /// Errored (5xx).
    pub errored: u64,
    /// Reached database.
    pub reached_database: u64,
}

/// Edge + app activity for one case address (`SecurityCaseEdgeAddressJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCaseEdgeAddressJson {
    /// Client address.
    pub address: String,
    /// Per-edge tallies (up to 5).
    pub edges: Vec<SecurityCaseEdgeActivityJson>,
    /// App-side outcomes.
    pub app: SecurityCaseEdgeAppJson,
}

/// Edge activity section (`SecurityCaseEdgeJson`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCaseEdgeJson {
    /// Case addresses acted on by at least one edge.
    pub addresses: Vec<SecurityCaseEdgeAddressJson>,
}

/// Full response of `POST /api/security-case-context/impact` (`SecurityCaseImpactJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseImpactJson {
    /// Case window start ISO.
    pub window_start: String,
    /// Case window end ISO.
    pub window_end: String,
    /// Earliest detection ISO, if any.
    pub first_detected_at: Option<String>,
    /// Connected records with impact details.
    pub records: Vec<SecurityCaseImpactRecordJson>,
    /// Whether more connected records exist than listed.
    pub has_more_records: bool,
    /// Status pages watching connected records, or `None` when unreadable/failed.
    pub status_pages: Option<Vec<SecurityCaseImpactStatusPageJson>>,
    /// Network flow peers for case addresses, or `None` when unreadable/failed.
    pub flow_peers: Option<Vec<SecurityCaseFlowPeerJson>>,
    /// Internet exposure verdict & evidence.
    pub internet: SecurityCaseInternetJson,
    /// Data stores & identities at risk, or `None` when unreadable/failed.
    pub data_at_risk: Option<SecurityCaseDataAtRiskJson>,
    /// Edge activity vs app outcomes, or `None` when unreadable/failed.
    pub edge: Option<SecurityCaseEdgeJson>,
    /// Sources caller cannot read.
    pub unreadable_sources: Vec<SecurityCaseImpactSource>,
    /// Sources that failed to read.
    pub failed_sources: Vec<SecurityCaseImpactSource>,
}

#[derive(Debug, Clone)]
struct ChangeWithVersion {
    base: SecurityConnectionChangeJson,
    version: Option<String>,
}

#[derive(Debug, Clone)]
struct DependencyFacts {
    calls: Vec<SecurityCaseImpactPeerJson>,
    called_by: Vec<SecurityCaseImpactPeerJson>,
    runs_on: Vec<SecurityCaseImpactPeerJson>,
}

/// One request from a case address whose trace reached the app (`ReachedRequest`).
#[derive(Debug, Clone)]
pub struct ReachedRequest {
    /// Principal IP address.
    pub address: String,
    /// Earliest time seen.
    pub time: DateTime<Utc>,
    /// Request outcome.
    pub request_outcome: String,
}

/// One address a record reports for itself (`RecordAddress`).
#[derive(Debug, Clone)]
pub struct RecordAddress {
    /// Record display name.
    pub record_name: String,
    /// Reported address.
    pub address: String,
}

struct OwnerTableSpec {
    column: &'static str,
    teams_table: &'static str,
    users_table: &'static str,
}

const fn owner_table_spec(kind: SecurityConnectionKind) -> Option<OwnerTableSpec> {
    match kind {
        SecurityConnectionKind::Service => Some(OwnerTableSpec {
            column: "serviceId",
            teams_table: "ServiceOwnerTeam",
            users_table: "ServiceOwnerUser",
        }),
        SecurityConnectionKind::Host => Some(OwnerTableSpec {
            column: "hostId",
            teams_table: "HostOwnerTeam",
            users_table: "HostOwnerUser",
        }),
        SecurityConnectionKind::KubernetesCluster => Some(OwnerTableSpec {
            column: "kubernetesClusterId",
            teams_table: "KubernetesClusterOwnerTeam",
            users_table: "KubernetesClusterOwnerUser",
        }),
        SecurityConnectionKind::OpenStackCloud => Some(OwnerTableSpec {
            column: "openStackCloudId",
            teams_table: "OpenStackCloudOwnerTeam",
            users_table: "OpenStackCloudOwnerUser",
        }),
        SecurityConnectionKind::DockerHost => Some(OwnerTableSpec {
            column: "dockerHostId",
            teams_table: "DockerHostOwnerTeam",
            users_table: "DockerHostOwnerUser",
        }),
        SecurityConnectionKind::PodmanHost => Some(OwnerTableSpec {
            column: "podmanHostId",
            teams_table: "PodmanHostOwnerTeam",
            users_table: "PodmanHostOwnerUser",
        }),
        SecurityConnectionKind::NetworkDevice => Some(OwnerTableSpec {
            column: "networkDeviceId",
            teams_table: "NetworkDeviceOwnerTeam",
            users_table: "NetworkDeviceOwnerUser",
        }),
        SecurityConnectionKind::CloudResource => Some(OwnerTableSpec {
            column: "cloudResourceId",
            teams_table: "CloudResourceOwnerTeam",
            users_table: "CloudResourceOwnerUser",
        }),
        SecurityConnectionKind::ServerlessFunction => Some(OwnerTableSpec {
            column: "serverlessFunctionId",
            teams_table: "ServerlessFunctionOwnerTeam",
            users_table: "ServerlessFunctionOwnerUser",
        }),
        SecurityConnectionKind::Monitor => Some(OwnerTableSpec {
            column: "monitorId",
            teams_table: "MonitorOwnerTeam",
            users_table: "MonitorOwnerUser",
        }),
        SecurityConnectionKind::InventoryItem | SecurityConnectionKind::User => None,
    }
}

fn record_key(kind: SecurityConnectionKind, id: &str) -> String {
    format!("{}:{id}", kind.as_str())
}

fn pick_last_change(
    changes: &[ChangeWithVersion],
    first_detected_at: Option<DateTime<Utc>>,
) -> Option<SecurityCaseImpactLastChangeJson> {
    let mut before: Option<(&ChangeWithVersion, DateTime<Utc>)> = None;
    let mut after: Option<(&ChangeWithVersion, DateTime<Utc>)> = None;

    for change in changes {
        let Ok(dt) = DateTime::parse_from_rfc3339(&change.base.time).map(|d| d.with_timezone(&Utc))
        else {
            continue;
        };
        let is_before = match first_detected_at {
            Some(first) => dt <= first,
            None => true,
        };
        if is_before {
            if before.as_ref().is_none_or(|(_, prev)| dt > *prev) {
                before = Some((change, dt));
            }
        } else if after.as_ref().is_none_or(|(_, prev)| dt < *prev) {
            after = Some((change, dt));
        }
    }

    let (chosen, is_before) = match (before, after) {
        (Some((c, _)), _) => (c, true),
        (None, Some((c, _))) => (c, false),
        (None, None) => return None,
    };

    Some(SecurityCaseImpactLastChangeJson {
        id: chosen.base.id.clone(),
        time: chosen.base.time.clone(),
        title: chosen.base.title.clone(),
        event_type: chosen.base.event_type.clone(),
        cloud_change: chosen.base.cloud_change.clone(),
        cloud_health: chosen.base.cloud_health.clone(),
        version: chosen.version.clone(),
        is_before_first_detection: is_before,
    })
}

/// Converts topology section rows into sorted impact peers (`toImpactPeers`).
pub fn to_impact_peers(rows: &[Value], max: usize) -> Vec<SecurityCaseImpactPeerJson> {
    struct Row<'a> {
        other_known: bool,
        call_count: Option<i64>,
        error_count: Option<i64>,
        other_key: &'a str,
        other_name: &'a str,
        other_type: &'a str,
    }
    let mut parsed: Vec<Row<'_>> = rows
        .iter()
        .filter_map(|v| {
            let obj = v.as_object()?;
            let other_key = obj.get("otherKey").and_then(Value::as_str)?;
            Some(Row {
                other_known: obj
                    .get("otherKnown")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                call_count: int_of_val(obj.get("callCount")),
                error_count: int_of_val(obj.get("errorCount")),
                other_key,
                other_name: obj
                    .get("otherName")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(other_key),
                other_type: obj.get("otherType").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();

    parsed.sort_by(|a, b| {
        b.other_known
            .cmp(&a.other_known)
            .then_with(|| b.call_count.unwrap_or(0).cmp(&a.call_count.unwrap_or(0)))
            .then_with(|| a.other_name.cmp(b.other_name))
    });

    parsed
        .into_iter()
        .take(max)
        .map(|r| SecurityCaseImpactPeerJson {
            key: r.other_key.to_string(),
            name: r.other_name.to_string(),
            r#type: r.other_type.to_string(),
            call_count: r.call_count,
            error_count: r.error_count,
        })
        .collect()
}

/// Builds internet exposure verdict and evidence (`buildInternetExposure`).
pub fn build_internet_exposure(
    requests: &[ReachedRequest],
    record_addresses: &[RecordAddress],
    max: usize,
) -> SecurityCaseInternetJson {
    let reached_rank =
        get_request_outcome_rank(Some(SecurityEventRequestOutcome::ReachedApp.as_str()));
    let mut filtered: Vec<&ReachedRequest> = requests
        .iter()
        .filter(|r| {
            get_request_outcome_rank(Some(&r.request_outcome)) >= reached_rank
                && get_security_address_scope(&r.address) == Some(SecurityAddressScope::Public)
        })
        .collect();
    filtered.sort_by(|a, b| {
        get_request_outcome_rank(Some(&b.request_outcome))
            .cmp(&get_request_outcome_rank(Some(&a.request_outcome)))
            .then_with(|| a.time.cmp(&b.time))
    });

    let mut evidence: Vec<SecurityCaseExposureEvidenceJson> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for req in filtered {
        if evidence.len() >= max {
            break;
        }
        let Some(addr) = canonical_address(&req.address) else {
            continue;
        };
        if !seen.insert(addr.clone()) {
            continue;
        }
        evidence.push(SecurityCaseExposureEvidenceJson {
            kind: SecurityCaseExposureEvidenceKind::PublicRequestReachedApp,
            address: addr,
            record_name: None,
            time: Some(iso(req.time)),
            request_outcome: Some(req.request_outcome.clone()),
        });
    }

    for rec in record_addresses {
        if evidence.len() >= max {
            break;
        }
        let Some(addr) = canonical_address(&rec.address) else {
            continue;
        };
        if get_security_address_scope(&addr) != Some(SecurityAddressScope::Public)
            || !seen.insert(addr.clone())
        {
            continue;
        }
        evidence.push(SecurityCaseExposureEvidenceJson {
            kind: SecurityCaseExposureEvidenceKind::PublicAddress,
            address: addr,
            record_name: Some(rec.record_name.clone()),
            time: None,
            request_outcome: None,
        });
    }

    let exposure = if !evidence.is_empty() {
        SecurityCaseInternetExposure::Yes
    } else {
        SecurityCaseInternetExposure::Unknown
    };
    SecurityCaseInternetJson { exposure, evidence }
}

/// Folds grouped ClickHouse edge+app rows into `SecurityCaseEdgeJson` (`foldEdgeActivityRows`).
pub fn fold_edge_activity_rows(rows: &[Value], addresses: &[String]) -> SecurityCaseEdgeJson {
    let mut by_address: HashMap<String, SecurityCaseEdgeAddressJson> = HashMap::new();
    let mut seen_order: Vec<String> = Vec::new();

    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let address = obj
            .get("principalIp")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if address.is_empty() {
            continue;
        }
        if !by_address.contains_key(address) {
            seen_order.push(address.to_string());
        }
        let entry =
            by_address
                .entry(address.to_string())
                .or_insert_with(|| SecurityCaseEdgeAddressJson {
                    address: address.to_string(),
                    edges: Vec::new(),
                    app: SecurityCaseEdgeAppJson::default(),
                });

        let action = obj
            .get("edgeAction")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let requests = parse_clickhouse_u64(obj.get("requests"));

        if !action.is_empty() {
            let edge_name = obj
                .get("vendorName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Edge");
            let idx = if let Some(pos) = entry.edges.iter().position(|e| e.edge == edge_name) {
                pos
            } else {
                if entry.edges.len() >= MAX_EDGES_PER_ADDRESS {
                    continue;
                }
                entry.edges.push(SecurityCaseEdgeActivityJson {
                    edge: edge_name.to_string(),
                    ..SecurityCaseEdgeActivityJson::default()
                });
                entry.edges.len() - 1
            };
            let act = &mut entry.edges[idx];
            match action {
                "blocked" => act.blocked = act.blocked.saturating_add(requests),
                "challenged" => act.challenged = act.challenged.saturating_add(requests),
                "passed-challenge" => {
                    act.passed_challenge = act.passed_challenge.saturating_add(requests);
                }
                "logged" => act.logged = act.logged.saturating_add(requests),
                "let-through" => act.let_through = act.let_through.saturating_add(requests),
                _ => act.other = act.other.saturating_add(requests),
            }
            if parse_clickhouse_u64(obj.get("maxSampleInterval")) > 1 {
                act.is_estimate = true;
            }
            continue;
        }

        let outcome = obj
            .get("requestOutcome")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        match SecurityEventRequestOutcome::parse(outcome) {
            Some(SecurityEventRequestOutcome::Rejected) => {
                entry.app.rejected = entry.app.rejected.saturating_add(requests);
            }
            Some(SecurityEventRequestOutcome::ReachedApp) => {
                entry.app.reached_app = entry.app.reached_app.saturating_add(requests);
            }
            Some(SecurityEventRequestOutcome::Errored) => {
                entry.app.errored = entry.app.errored.saturating_add(requests);
            }
            Some(SecurityEventRequestOutcome::ReachedDatabase) => {
                entry.app.reached_database = entry.app.reached_database.saturating_add(requests);
            }
            None => {}
        }
    }

    let mut ordered: Vec<String> = Vec::new();
    for addr in addresses {
        if !ordered.contains(addr) {
            ordered.push(addr.clone());
        }
    }
    for addr in seen_order {
        if !ordered.contains(&addr) {
            ordered.push(addr);
        }
    }

    let mut out = Vec::new();
    for addr in ordered {
        if let Some(entry) = by_address.remove(&addr) {
            if !entry.edges.is_empty() {
                out.push(entry);
            }
        }
    }
    SecurityCaseEdgeJson { addresses: out }
}

fn get_case_addresses(entities: &[SecurityEntity]) -> Vec<String> {
    let mut addresses = Vec::new();
    for entity in entities {
        if entity.entity_type != ENTITY_IP_ADDRESS {
            continue;
        }
        if let Some(addr) = canonical_address(&entity.value) {
            if !addresses.contains(&addr) {
                addresses.push(addr);
            }
        }
    }
    addresses
}

fn group_ids_by_kind(
    resources: &[SecurityConnectedResourceJson],
) -> HashMap<SecurityConnectionKind, Vec<String>> {
    let mut by_kind: HashMap<SecurityConnectionKind, Vec<String>> = HashMap::new();
    for r in resources {
        let list = by_kind.entry(r.kind).or_default();
        if !list.contains(&r.id) {
            list.push(r.id.clone());
        }
    }
    by_kind
}

/// Builds `SecurityCaseImpactJson` for a case as the caller (`SecurityCaseImpact.build`).
///
/// # Errors
///
/// Propagates `DbError` if reading the case itself fails or is refused.
#[allow(clippy::too_many_arguments)]
pub async fn build_case_impact(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    store: &dyn PlatformStore,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<SecurityCaseImpactJson>, DbError> {
    let Some(scope) =
        read_security_case_context_scope(service, project_id, security_case_id, props, now).await?
    else {
        return Ok(None);
    };

    let mut tracker = SourceTracker::<SecurityCaseImpactSource>::new("Security case impact");

    let connections = tracker
        .record_db(
            SecurityCaseImpactSource::Records,
            connections_for_case(
                pool,
                service,
                clickhouse,
                project_id,
                security_case_id,
                props,
                now,
            )
            .await,
        )
        .flatten();

    if let Some(conn) = &connections {
        if !conn.unreadable_kinds.is_empty() {
            tracker.mark_unreadable(SecurityCaseImpactSource::Records);
        }
        if !conn.failed_kinds.is_empty() {
            tracker.mark_failed(SecurityCaseImpactSource::Records);
        }
    }

    let resources: Vec<SecurityConnectedResourceJson> = connections
        .as_ref()
        .map(|c| c.resources.clone())
        .unwrap_or_default();
    let addresses: Vec<String> = get_case_addresses(&scope.entities)
        .into_iter()
        .take(SECURITY_CASE_IMPACT_MAX_FLOW_ADDRESSES)
        .collect();

    let (
        deps_res,
        owners_res,
        changes_res,
        pages_res,
        flows_res,
        reached_res,
        record_addrs,
        data_res,
        edge_res,
    ) = tokio::join!(
        read_dependencies(service, store, project_id, &resources, props, now),
        read_owners(service, project_id, &resources, props),
        read_changes(pool, clickhouse, project_id, &resources, &scope, props),
        read_status_pages(service, project_id, &resources, props),
        async {
            if addresses.is_empty() {
                Ok(Vec::new())
            } else {
                read_flow_peers(pool, clickhouse, project_id, &addresses, &scope, props).await
            }
        },
        async {
            if addresses.is_empty() {
                Ok(Vec::new())
            } else {
                read_reached_requests(pool, clickhouse, project_id, &addresses, &scope, props).await
            }
        },
        read_record_addresses(service, project_id, &resources, props),
        read_data_at_risk(service, project_id, &scope.entities, props),
        async {
            if addresses.is_empty() {
                Ok(SecurityCaseEdgeJson::default())
            } else {
                read_edge_activity(pool, clickhouse, project_id, &addresses, &scope, props).await
            }
        },
    );

    let dependencies = tracker.record_db(SecurityCaseImpactSource::Dependencies, deps_res);
    let owners = tracker.record_db(SecurityCaseImpactSource::Owners, owners_res);
    let changes = tracker.record_analytics(SecurityCaseImpactSource::Changes, changes_res);
    let status_pages = tracker.record_db(SecurityCaseImpactSource::StatusPages, pages_res);
    let flow_peers = tracker.record_analytics(SecurityCaseImpactSource::NetworkFlows, flows_res);
    let reached = tracker.record_analytics(SecurityCaseImpactSource::Events, reached_res);
    let data_at_risk = tracker.record_db(SecurityCaseImpactSource::DataStores, data_res);
    let edge = tracker.record_analytics(SecurityCaseImpactSource::Events, edge_res);

    let records = resources
        .iter()
        .map(|resource| {
            let key = record_key(resource.kind, &resource.id);
            let facts = dependencies.as_ref().and_then(|m| m.get(&key));
            let has_owners = owner_table_spec(resource.kind).is_some();

            SecurityCaseImpactRecordJson {
                kind: resource.kind,
                id: resource.id.clone(),
                name: resource.name.clone(),
                certainty: resource.certainty,
                inventory_item_id: resource.inventory_item_id.clone(),
                calls: facts.map(|f| f.calls.clone()),
                called_by: facts.map(|f| f.called_by.clone()),
                runs_on: facts.map(|f| f.runs_on.clone()),
                monitors: resource.monitors.clone(),
                owners: if has_owners {
                    owners
                        .as_ref()
                        .map(|m| m.get(&key).cloned().unwrap_or_default())
                } else {
                    None
                },
                last_change: changes.as_ref().and_then(|m| {
                    pick_last_change(
                        m.get(&key).map_or(&[], Vec::as_slice),
                        scope.first_detected_at,
                    )
                }),
            }
        })
        .collect();

    let internet = build_internet_exposure(
        reached.as_deref().unwrap_or(&[]),
        &record_addrs,
        SECURITY_CASE_IMPACT_MAX_EVIDENCE,
    );

    Ok(Some(SecurityCaseImpactJson {
        window_start: iso(scope.window.start),
        window_end: iso(scope.window.end),
        first_detected_at: scope.first_detected_at.map(iso),
        records,
        has_more_records: connections.as_ref().is_some_and(|c| c.has_more_resources),
        status_pages,
        flow_peers,
        internet,
        data_at_risk,
        edge,
        unreadable_sources: tracker.unreadable_sorted(SecurityCaseImpactSource::as_str),
        failed_sources: tracker.failed_sorted(SecurityCaseImpactSource::as_str),
    }))
}

async fn read_dependencies(
    service: &PgService,
    store: &dyn PlatformStore,
    project_id: Uuid,
    resources: &[SecurityConnectedResourceJson],
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<HashMap<String, DependencyFacts>, DbError> {
    let mut facts = HashMap::new();
    let with_items: Vec<&SecurityConnectedResourceJson> = resources
        .iter()
        .filter(|r| {
            r.inventory_item_id
                .as_deref()
                .is_some_and(|s| !s.is_empty())
        })
        .collect();
    if with_items.is_empty() {
        return Ok(facts);
    }

    // Verify caller can read both InventoryItem and InventoryItemRelationship (preserving RBAC refusal).
    let rel_tbl = table("InventoryItemRelationship")?;
    let _ = service
        .find_by(
            rel_tbl,
            object([("projectId", json!(project_id.to_string()))]),
            Some(&select(&["_id"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;

    let item_tbl = table("InventoryItem")?;
    let item_ids: Vec<String> = with_items
        .iter()
        .filter_map(|r| r.inventory_item_id.clone())
        .collect();
    let limit = u32::try_from(item_ids.len()).unwrap_or(1);
    let items = service
        .find_by(
            item_tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("_id", json!({ "_type": "Includes", "value": item_ids })),
            ]),
            Some(&select(&["_id", "entityKey", "entityType"])),
            None,
            0,
            limit,
            props,
            false,
        )
        .await?
        .rows;

    let mut items_by_id: HashMap<String, (String, Option<String>)> = HashMap::new();
    for row in items {
        let Some(id) = id_of(&row, "_id") else {
            continue;
        };
        let key = col_str(&row, "entityKey");
        if key.is_empty() {
            continue;
        }
        let etype = col_str(&row, "entityType");
        items_by_id.insert(id, (key, (!etype.is_empty()).then_some(etype)));
    }

    // Their neighbours are items too, and named where the caller reads them.
    let theirs = store_for_reader(store, service, props)?;
    let store = theirs.as_deref().unwrap_or(store);

    let raw_start = now - Duration::days(SECURITY_CASE_IMPACT_DEPENDENCY_WINDOW_IN_DAYS);
    let range_start = raw_start
        .with_second(0)
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(raw_start);
    let project_str = project_id.to_string();

    for resource in with_items {
        let Some(inv_id) = resource.inventory_item_id.as_deref() else {
            continue;
        };
        let Some((entity_key, entity_type)) = items_by_id.get(inv_id) else {
            continue;
        };
        let req = TopologyEntityRequest {
            range_start,
            target: TopologyEntityTarget {
                entity_key: entity_key.clone(),
                entity_type: entity_type.clone(),
            },
        };
        let resp = store
            .topology_entity(&project_str, &req, now)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        if resp.get("entity").is_none_or(Value::is_null) {
            continue;
        }
        let section_rows = |name: &str| -> &[Value] {
            resp.get("sections")
                .and_then(|s| s.get(name))
                .and_then(|sec| sec.get("rows"))
                .and_then(Value::as_array)
                .map_or(&[], Vec::as_slice)
        };
        facts.insert(
            record_key(resource.kind, &resource.id),
            DependencyFacts {
                calls: to_impact_peers(section_rows("calls"), SECURITY_CASE_IMPACT_MAX_PEERS),
                called_by: to_impact_peers(
                    section_rows("calledBy"),
                    SECURITY_CASE_IMPACT_MAX_PEERS,
                ),
                runs_on: to_impact_peers(section_rows("runsOn"), SECURITY_CASE_IMPACT_MAX_PEERS),
            },
        );
    }

    Ok(facts)
}

async fn read_owners(
    service: &PgService,
    project_id: Uuid,
    resources: &[SecurityConnectedResourceJson],
    props: &InteractionProps,
) -> Result<HashMap<String, SecurityCaseImpactOwnersJson>, DbError> {
    let mut owners: HashMap<String, SecurityCaseImpactOwnersJson> = HashMap::new();
    let mut by_kind: HashMap<SecurityConnectionKind, Vec<String>> = HashMap::new();
    for r in resources {
        if owner_table_spec(r.kind).is_some() {
            by_kind.entry(r.kind).or_default().push(r.id.clone());
        }
    }

    for (kind, ids) in by_kind {
        let Some(spec) = owner_table_spec(kind) else {
            continue;
        };
        let teams_tbl = table(spec.teams_table)?;
        let users_tbl = table(spec.users_table)?;
        let limit = u32::try_from(ids.len() * SECURITY_CASE_IMPACT_MAX_OWNERS).unwrap_or(100);

        let q_teams = object([
            ("projectId", json!(project_id.to_string())),
            (spec.column, json!({ "_type": "Includes", "value": ids })),
        ]);
        let q_users = q_teams.clone();
        let mut sel_teams = select(&[spec.column]);
        sel_teams.insert("team".to_string(), json!({ "_id": true, "name": true }));
        let mut sel_users = select(&[spec.column]);
        sel_users.insert(
            "user".to_string(),
            json!({ "_id": true, "name": true, "email": true }),
        );

        let (team_res, user_res) = tokio::join!(
            service.find_by(
                teams_tbl,
                q_teams,
                Some(&sel_teams),
                None,
                0,
                limit,
                props,
                false
            ),
            service.find_by(
                users_tbl,
                q_users,
                Some(&sel_users),
                None,
                0,
                limit,
                props,
                false
            ),
        );
        let team_rows = team_res?.rows;
        let user_rows = user_res?.rows;

        for row in team_rows {
            let Some(rec_id) = id_of(&row, spec.column) else {
                continue;
            };
            let team = row.get("team");
            let Some(team_id) = id_of_val(team) else {
                continue;
            };
            let list = owners.entry(record_key(kind, &rec_id)).or_default();
            if list.teams.len() < SECURITY_CASE_IMPACT_MAX_OWNERS
                && !list.teams.iter().any(|t| t.id == team_id)
            {
                list.teams.push(SecurityCaseImpactOwnerEntry {
                    id: team_id,
                    name: text_of_val(team.and_then(|t| t.get("name"))).unwrap_or_default(),
                });
            }
        }

        for row in user_rows {
            let Some(rec_id) = id_of(&row, spec.column) else {
                continue;
            };
            let user = row.get("user");
            let Some(user_id) = id_of_val(user) else {
                continue;
            };
            let list = owners.entry(record_key(kind, &rec_id)).or_default();
            if list.users.len() < SECURITY_CASE_IMPACT_MAX_OWNERS
                && !list.users.iter().any(|u| u.id == user_id)
            {
                let name = text_of_val(user.and_then(|u| u.get("name")))
                    .filter(|s| !s.is_empty())
                    .or_else(|| text_of_val(user.and_then(|u| u.get("email"))))
                    .unwrap_or_default();
                list.users
                    .push(SecurityCaseImpactOwnerEntry { id: user_id, name });
            }
        }
    }

    Ok(owners)
}

fn read_change_version(attrs: &Map<String, Value>) -> Option<String> {
    for key in VERSION_FIELD_KEYS {
        if let Some(val) = attrs
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_string());
        }
    }
    None
}

async fn read_changes(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    resources: &[SecurityConnectedResourceJson],
    scope: &SecurityCaseContextScope,
    props: &InteractionProps,
) -> Result<HashMap<String, Vec<ChangeWithVersion>>, AnalyticsApiError> {
    let mut key_of_id: HashMap<String, String> = HashMap::new();
    for r in resources {
        if has_recent_changes(r.kind) {
            key_of_id.insert(r.id.clone(), record_key(r.kind, &r.id));
        }
    }
    if key_of_id.is_empty() {
        return Ok(HashMap::new());
    }
    let ch = clickhouse.ok_or_else(|| {
        AnalyticsApiError::Internal("ClickHouse is not reachable from this server.".to_string())
    })?;
    let filter = service_filter_of(Some(pool), props, TABLE_CHANGE_EVENT_V1, None).await?;
    let start = scope.window.start - Duration::days(IMPACT_CHANGE_LOOKBACK_IN_DAYS);
    let end = scope.window.end;

    let settings = QuerySettings {
        max_execution_time_secs: Some(CONTEXT_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    let primary_ids: Vec<String> = key_of_id.keys().cloned().collect();
    let mut primary_stmt = Statement::from_sql(format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM {}.{TABLE_CHANGE_EVENT_V1} WHERE projectId = ",
        ch.database()
    ));
    primary_stmt
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start))
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end))
        .push_sql(" AND primaryEntityId IN (")
        .push_text_in_list(&primary_ids, false)
        .push_sql(")");
    push_event_filter(&mut primary_stmt, &filter);
    primary_stmt.push_sql(&format!(
        " ORDER BY time DESC LIMIT {IMPACT_MAX_CHANGES_READ}"
    ));

    let cloud_ids: Vec<String> = resources
        .iter()
        .filter(|r| {
            r.kind == SecurityConnectionKind::CloudResource && key_of_id.contains_key(&r.id)
        })
        .map(|r| r.id.clone())
        .take(IMPACT_MAX_CLOUD_RESOURCES_READ)
        .collect();

    let mut all_rows = ch
        .query_readonly_statement_json_values(&primary_stmt, &settings)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("ChangeEventV1 read failed: {e}")))?;

    for cid in cloud_ids {
        let mut stmt = Statement::from_sql(format!(
            "SELECT _id, time, eventType, title, primaryEntityId, attributes \
             FROM {}.{TABLE_CHANGE_EVENT_V1} WHERE projectId = ",
            ch.database()
        ));
        stmt.push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start))
            .push_sql(" AND time <= ")
            .push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end))
            .push_sql(" AND attributes['oneuptime.resource.id'] = ")
            .push_param(ChParamType::String, cid);
        push_event_filter(&mut stmt, &filter);
        stmt.push_sql(&format!(
            " ORDER BY time DESC LIMIT {IMPACT_MAX_CHANGES_READ}"
        ));
        let rows = ch
            .query_readonly_statement_json_values(&stmt, &settings)
            .await
            .map_err(|e| AnalyticsApiError::Internal(format!("ChangeEventV1 read failed: {e}")))?;
        all_rows.extend(rows);
    }

    // Deduplicate by `_id`, sort latest first.
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut dated: Vec<(DateTime<Utc>, Value)> = Vec::new();
    for row in all_rows {
        let id = row
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !id.is_empty() && !seen_ids.insert(id) {
            continue;
        }
        if let Some(dt) = parse_clickhouse_date(row.get("time")) {
            dated.push((dt, row));
        }
    }
    dated.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut changes: HashMap<String, Vec<ChangeWithVersion>> = HashMap::new();
    for (dt, row) in dated {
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
        let k8s_id = attrs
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
        for id in [primary_id, k8s_id, resource_id].into_iter().flatten() {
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
        let version = read_change_version(&attrs);

        for key in matched_keys {
            changes.entry(key).or_default().push(ChangeWithVersion {
                base: SecurityConnectionChangeJson {
                    id: id.clone(),
                    time: iso(dt),
                    title: title.clone(),
                    event_type: event_type.clone(),
                    cloud_change: cloud_change.clone(),
                    cloud_health: cloud_health.clone(),
                },
                version: version.clone(),
            });
        }
    }

    Ok(changes)
}

async fn read_status_pages(
    service: &PgService,
    project_id: Uuid,
    resources: &[SecurityConnectedResourceJson],
    props: &InteractionProps,
) -> Result<Vec<SecurityCaseImpactStatusPageJson>, DbError> {
    let mut monitor_ids: HashSet<String> = HashSet::new();
    let monitor_tbl = table("Monitor")?;

    for (kind, ids) in group_ids_by_kind(resources) {
        if kind == SecurityConnectionKind::Monitor {
            for id in ids {
                monitor_ids.insert(id);
            }
            continue;
        }
        let Some(relation) = monitor_relation(kind) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let rows = service
            .find_by(
                monitor_tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    (
                        relation.column,
                        json!({ "_type": "Includes", "value": ids }),
                    ),
                ]),
                Some(&select(&["_id"])),
                None,
                0,
                IMPACT_MAX_MONITORS_READ,
                props,
                false,
            )
            .await?
            .rows;
        for row in rows {
            if let Some(id) = id_of(&row, "_id") {
                monitor_ids.insert(id);
            }
        }
    }

    if monitor_ids.is_empty() {
        return Ok(Vec::new());
    }

    let spr_tbl = table("StatusPageResource")?;
    let mut sel = select(&["_id", "monitorId", "statusPageId"]);
    sel.insert(
        "statusPage".to_string(),
        json!({ "_id": true, "name": true }),
    );
    let mids: Vec<String> = monitor_ids.into_iter().collect();
    let rows = service
        .find_by(
            spr_tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("monitorId", json!({ "_type": "Includes", "value": mids })),
            ]),
            Some(&sel),
            None,
            0,
            IMPACT_MAX_MONITORS_READ,
            props,
            false,
        )
        .await?
        .rows;

    let mut pages: HashMap<String, SecurityCaseImpactStatusPageJson> = HashMap::new();
    for row in rows {
        let Some(page_id) = id_of(&row, "statusPageId") else {
            continue;
        };
        let mon_id = id_of(&row, "monitorId").unwrap_or_default();
        let entry =
            pages
                .entry(page_id.clone())
                .or_insert_with(|| SecurityCaseImpactStatusPageJson {
                    id: page_id,
                    name: text_of_val(row.get("statusPage").and_then(|p| p.get("name")))
                        .unwrap_or_default(),
                    monitor_ids: Vec::new(),
                });
        if !mon_id.is_empty() && !entry.monitor_ids.contains(&mon_id) {
            entry.monitor_ids.push(mon_id);
        }
    }

    let mut out: Vec<SecurityCaseImpactStatusPageJson> = pages.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.truncate(SECURITY_CASE_IMPACT_MAX_STATUS_PAGES);
    Ok(out)
}

async fn read_flow_peers(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    addresses: &[String],
    scope: &SecurityCaseContextScope,
    props: &InteractionProps,
) -> Result<Vec<SecurityCaseFlowPeerJson>, AnalyticsApiError> {
    let ch = clickhouse.ok_or_else(|| {
        AnalyticsApiError::Internal("ClickHouse is not reachable from this server.".to_string())
    })?;
    let devices = service_filter_of(Some(pool), props, TABLE_NETWORK_FLOW_V1, None).await?;

    let mut stmt = Statement::from_sql("SELECT if(has(");
    stmt.push_text_array_param(addresses, ParamOptions::keep_out_of_plan())
        .push_sql(", srcIp), srcIp, dstIp) AS caseAddress, if(has(")
        .push_text_array_param(addresses, ParamOptions::keep_out_of_plan())
        .push_sql(", srcIp), dstIp, srcIp) AS peerAddress, if(has(")
        .push_text_array_param(addresses, ParamOptions::keep_out_of_plan())
        .push_sql(&format!(
            ", srcIp), 'out', 'in') AS direction, sum(octets) AS bytes, sum(packets) AS packets, max(flowStartAt) AS lastSeen FROM {}.{TABLE_NETWORK_FLOW_V1} WHERE projectId = ",
            ch.database()
        ))
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND flowStartAt >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.start),
        )
        .push_sql(" AND flowStartAt < ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.end),
        )
        .push_sql(" AND (srcIp IN ")
        .push_hex_set_param(addresses)
        .push_sql(" OR dstIp IN ")
        .push_hex_set_param(addresses)
        .push_sql(")");
    devices.append_to_statement(&mut stmt, "networkDeviceId");
    stmt.push_sql(&format!(
        " GROUP BY caseAddress, peerAddress, direction ORDER BY bytes DESC LIMIT {SECURITY_CASE_IMPACT_MAX_FLOW_PEERS}"
    ));

    let settings = QuerySettings {
        max_execution_time_secs: Some(CONTEXT_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("NetworkFlowV1 read failed: {e}")))?;

    Ok(rows
        .iter()
        .filter_map(|row| {
            let case_address = row.get("caseAddress").and_then(Value::as_str)?.to_string();
            let peer_address = row.get("peerAddress").and_then(Value::as_str)?.to_string();
            if case_address.is_empty() || peer_address.is_empty() {
                return None;
            }
            let direction = if row.get("direction").and_then(Value::as_str) == Some("in") {
                "in".to_string()
            } else {
                "out".to_string()
            };
            Some(SecurityCaseFlowPeerJson {
                case_address,
                peer_address,
                direction,
                bytes: parse_clickhouse_u64(row.get("bytes")),
                packets: parse_clickhouse_u64(row.get("packets")),
                last_seen: parse_clickhouse_date(row.get("lastSeen")).map(iso),
            })
        })
        .collect())
}

async fn read_reached_requests(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    addresses: &[String],
    scope: &SecurityCaseContextScope,
    props: &InteractionProps,
) -> Result<Vec<ReachedRequest>, AnalyticsApiError> {
    let ch = clickhouse.ok_or_else(|| {
        AnalyticsApiError::Internal("ClickHouse is not reachable from this server.".to_string())
    })?;
    let filter = service_filter_of(Some(pool), props, "SecurityEventItemV1", None).await?;
    let outcomes = vec![
        SecurityEventRequestOutcome::ReachedApp.as_str().to_string(),
        SecurityEventRequestOutcome::Errored.as_str().to_string(),
        SecurityEventRequestOutcome::ReachedDatabase
            .as_str()
            .to_string(),
    ];

    let mut stmt = Statement::from_sql(format!(
        "SELECT principalIp, requestOutcome, min(time) AS firstSeen \
         FROM {}.SecurityEventItemV1 WHERE projectId = ",
        ch.database()
    ));
    stmt.push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.end),
        )
        .push_sql(" AND principalIp IN ")
        .push_hex_set_param(addresses)
        .push_sql(" AND requestOutcome IN (")
        .push_text_in_list(&outcomes, false)
        .push_sql(")");
    push_event_filter(&mut stmt, &filter);
    stmt.push_sql(&format!(
        " GROUP BY principalIp, requestOutcome ORDER BY firstSeen ASC LIMIT {IMPACT_MAX_REACHED_REQUESTS}"
    ));

    let settings = QuerySettings {
        max_execution_time_secs: Some(CONTEXT_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("Reached requests read failed: {e}")))?;

    Ok(rows
        .iter()
        .filter_map(|row| {
            let time = parse_clickhouse_date(row.get("firstSeen"))?;
            let address = row.get("principalIp").and_then(Value::as_str)?.to_string();
            if address.is_empty() {
                return None;
            }
            Some(ReachedRequest {
                address,
                time,
                request_outcome: row
                    .get("requestOutcome")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect())
}

async fn read_edge_activity(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    addresses: &[String],
    scope: &SecurityCaseContextScope,
    props: &InteractionProps,
) -> Result<SecurityCaseEdgeJson, AnalyticsApiError> {
    let ch = clickhouse.ok_or_else(|| {
        AnalyticsApiError::Internal("ClickHouse is not reachable from this server.".to_string())
    })?;
    let filter = service_filter_of(Some(pool), props, "SecurityEventItemV1", None).await?;

    let mut stmt = Statement::from_sql("SELECT principalIp, vendorName, attributes[");
    stmt.push_param(ChParamType::String, EDGE_ACTION_ATTRIBUTE)
        .push_sql(
            "] AS edgeAction, requestOutcome, sum(greatest(toUInt64(1), toUInt64OrZero(attributes[",
        )
        .push_param(ChParamType::String, EDGE_SAMPLE_INTERVAL_ATTRIBUTE)
        .push_sql("]))) AS requests, max(toUInt64OrZero(attributes[")
        .push_param(ChParamType::String, EDGE_SAMPLE_INTERVAL_ATTRIBUTE)
        .push_sql(&format!(
            "])) AS maxSampleInterval FROM {}.SecurityEventItemV1 WHERE projectId = ",
            ch.database()
        ))
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.end),
        )
        .push_sql(" AND principalIp IN ")
        .push_hex_set_param(addresses)
        .push_sql(&format!(" AND classUid = {HTTP_ACTIVITY_CLASS_UID}"));
    push_event_filter(&mut stmt, &filter);
    stmt.push_sql(&format!(
        " GROUP BY principalIp, vendorName, edgeAction, requestOutcome ORDER BY principalIp ASC LIMIT {IMPACT_MAX_EDGE_ROWS}"
    ));

    let settings = QuerySettings {
        max_execution_time_secs: Some(CONTEXT_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("Edge activity read failed: {e}")))?;

    Ok(fold_edge_activity_rows(&rows, addresses))
}

async fn read_record_addresses(
    service: &PgService,
    project_id: Uuid,
    resources: &[SecurityConnectedResourceJson],
    props: &InteractionProps,
) -> Vec<RecordAddress> {
    let mut out = Vec::new();
    let mut host_ids = Vec::new();
    let mut device_ids = Vec::new();
    for r in resources {
        if r.kind == SecurityConnectionKind::Host {
            host_ids.push(r.id.clone());
        } else if r.kind == SecurityConnectionKind::NetworkDevice {
            device_ids.push(r.id.clone());
        }
    }

    if !host_ids.is_empty() {
        if let Ok(tbl) = table("Host") {
            let limit = u32::try_from(host_ids.len()).unwrap_or(1);
            if let Ok(found) = service
                .find_by(
                    tbl,
                    object([
                        ("projectId", json!(project_id.to_string())),
                        ("_id", json!({ "_type": "Includes", "value": host_ids })),
                    ]),
                    Some(&select(&["_id", "name", "hostIpAddresses"])),
                    None,
                    0,
                    limit,
                    props,
                    false,
                )
                .await
            {
                for row in found.rows {
                    let name = col_str(&row, "name");
                    for addr in
                        read_record_addresses_from_str(Some(&col_str(&row, "hostIpAddresses")))
                    {
                        out.push(RecordAddress {
                            record_name: name.clone(),
                            address: addr,
                        });
                    }
                }
            }
        }
    }

    if !device_ids.is_empty() {
        if let Ok(tbl) = table("NetworkDevice") {
            let limit = u32::try_from(device_ids.len()).unwrap_or(1);
            if let Ok(found) = service
                .find_by(
                    tbl,
                    object([
                        ("projectId", json!(project_id.to_string())),
                        ("_id", json!({ "_type": "Includes", "value": device_ids })),
                    ]),
                    Some(&select(&["_id", "name", "hostname", "otherAddresses"])),
                    None,
                    0,
                    limit,
                    props,
                    false,
                )
                .await
            {
                for row in found.rows {
                    let name = col_str(&row, "name");
                    let hostname = col_str(&row, "hostname");
                    let other = col_str(&row, "otherAddresses");
                    let mut parts: Vec<&str> = vec![hostname.as_str()];
                    parts.extend(other.split(','));
                    for addr in read_record_addresses_from_parts(&parts) {
                        out.push(RecordAddress {
                            record_name: name.clone(),
                            address: addr,
                        });
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn fold_edge_activity_and_internet_exposure_match_node() {
        let rows = vec![
            json!({
                "principalIp": "35.205.11.131",
                "vendorName": "Cloudflare",
                "edgeAction": "challenged",
                "requestOutcome": "",
                "requests": "400",
                "maxSampleInterval": "10"
            }),
            json!({
                "principalIp": "35.205.11.131",
                "vendorName": "Cloudflare",
                "edgeAction": "passed-challenge",
                "requestOutcome": "",
                "requests": "12",
                "maxSampleInterval": "1"
            }),
            json!({
                "principalIp": "35.205.11.131",
                "vendorName": "",
                "edgeAction": "",
                "requestOutcome": "Reached Database",
                "requests": "3",
                "maxSampleInterval": "0"
            }),
            json!({
                "principalIp": "198.51.100.5",
                "vendorName": "",
                "edgeAction": "",
                "requestOutcome": "Reached App",
                "requests": "7",
                "maxSampleInterval": "0"
            }),
        ];
        let folded = fold_edge_activity_rows(
            &rows,
            &["35.205.11.131".to_string(), "198.51.100.5".to_string()],
        );
        // Only addresses acted on by an edge are listed.
        assert_eq!(folded.addresses.len(), 1);
        let entry = &folded.addresses[0];
        assert_eq!(entry.address, "35.205.11.131");
        assert_eq!(entry.edges[0].edge, "Cloudflare");
        assert_eq!(entry.edges[0].challenged, 400);
        assert_eq!(entry.edges[0].passed_challenge, 12);
        assert!(entry.edges[0].is_estimate);
        assert_eq!(entry.app.reached_database, 3);

        let t = Utc
            .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let internet = build_internet_exposure(
            &[
                ReachedRequest {
                    address: "10.0.0.1".to_string(),
                    time: t,
                    request_outcome: "Reached Database".to_string(),
                },
                ReachedRequest {
                    address: "35.205.11.131".to_string(),
                    time: t,
                    request_outcome: "Reached Database".to_string(),
                },
            ],
            &[RecordAddress {
                record_name: "web-1".to_string(),
                address: "203.0.113.9".to_string(),
            }],
            5,
        );
        assert_eq!(internet.exposure, SecurityCaseInternetExposure::Yes);
        assert_eq!(internet.evidence.len(), 2);
        assert_eq!(
            internet.evidence[0].kind,
            SecurityCaseExposureEvidenceKind::PublicRequestReachedApp
        );
        assert_eq!(
            internet.evidence[1].kind,
            SecurityCaseExposureEvidenceKind::PublicAddress
        );
    }
}

#[cfg(test)]
#[path = "impact_tests.rs"]
mod impact_tests;
